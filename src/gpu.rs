//! GPU compositor. Runs on Metal (Apple Silicon) and DX12/Vulkan (Windows) through wgpu.
//! The same compositor renders the live preview and the export frames.

use crate::decode::Frame;
use crate::model::{Id, Layer};
use eframe::wgpu;
use std::collections::HashMap;
use std::sync::Arc;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;

const SHADER: &str = r#"
struct U {
    row0: vec4<f32>,
    row1: vec4<f32>,
    params: vec4<f32>, // opacity, brightness, contrast, saturation
    fx: vec4<f32>,     // wipe mode, wipe progress, colour gain, unused
    crop: vec4<f32>,   // left, top, right, bottom
    e1: vec4<f32>,     // blur, sharpen, vignette, pixelate
    e2: vec4<f32>,     // temperature, tint, hue (radians), sepia
    e3: vec4<f32>,     // flip h, flip v, invert, chroma key on
    key: vec4<f32>,    // key colour (display space), tolerance
    e5: vec4<f32>,     // key softness, 1/width, 1/height, unused
};
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> VOut {
    var corners = array<vec2<f32>, 4>(
        vec2<f32>(-1.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 1.0), vec2<f32>(1.0, 1.0));
    let p = corners[i];
    var o: VOut;
    o.pos = vec4<f32>(
        u.row0.x * p.x + u.row0.y * p.y + u.row0.z,
        u.row1.x * p.x + u.row1.y * p.y + u.row1.z,
        0.0, 1.0);
    o.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return o;
}

// Colour difference channels, used to compare hues for the chroma key.
fn chroma(c: vec3<f32>) -> vec2<f32> {
    return vec2<f32>(-0.1146 * c.r - 0.3854 * c.g + 0.5 * c.b, 0.5 * c.r - 0.4542 * c.g - 0.0458 * c.b);
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    let texel = u.e5.yz;
    var uv = in.uv;
    if (u.e3.x > 0.5) { uv.x = 1.0 - uv.x; }
    if (u.e3.y > 0.5) { uv.y = 1.0 - uv.y; }
    if (u.e1.w > 0.0) {
        // Pixelate: snap to the centre of square cells.
        let across = mix(240.0, 8.0, u.e1.w);
        let cells = vec2<f32>(across, max(1.0, round(across * texel.x / texel.y)));
        uv = (floor(uv * cells) + vec2<f32>(0.5)) / cells;
    }
    var c = textureSampleLevel(tex, samp, uv, 0.0);
    if (u.e1.x > 0.0) {
        // Blur: 32 taps on a golden-angle spiral, weighted by alpha so edges do not darken.
        let radius = u.e1.x * 0.05;
        let aspect = texel.y / texel.x;
        var acc = vec4<f32>(0.0);
        for (var i = 0; i < 32; i = i + 1) {
            let r = radius * sqrt((f32(i) + 0.5) / 32.0);
            let a = f32(i) * 2.39996323;
            let s = textureSampleLevel(tex, samp, uv + vec2<f32>(cos(a) * r, sin(a) * r * aspect), 0.0);
            acc = acc + vec4<f32>(s.rgb * s.a, s.a);
        }
        c = vec4<f32>(acc.rgb / max(acc.a, 0.0001), acc.a / 32.0);
    }
    if (u.e1.y > 0.0) {
        // Sharpen: push each pixel away from the average of its neighbours.
        let around = textureSampleLevel(tex, samp, uv + vec2<f32>(texel.x, 0.0), 0.0).rgb
            + textureSampleLevel(tex, samp, uv - vec2<f32>(texel.x, 0.0), 0.0).rgb
            + textureSampleLevel(tex, samp, uv + vec2<f32>(0.0, texel.y), 0.0).rgb
            + textureSampleLevel(tex, samp, uv - vec2<f32>(0.0, texel.y), 0.0).rgb;
        c = vec4<f32>(max(c.rgb + (c.rgb * 4.0 - around) * u.e1.y, vec3<f32>(0.0)), c.a);
    }

    // Grade in display (gamma) space so the controls behave the way editors expect.
    var rgb = pow(max(c.rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    var alpha = c.a;
    if (u.e3.w > 0.5) {
        let d = distance(chroma(rgb), chroma(u.key.rgb));
        alpha = alpha * smoothstep(u.key.w, u.key.w + max(u.e5.x, 0.001), d);
    }
    rgb = rgb + vec3<f32>(u.params.y);
    rgb = (rgb - vec3<f32>(0.5)) * u.params.z + vec3<f32>(0.5);
    rgb = rgb + vec3<f32>(u.e2.x * 0.12, u.e2.y * 0.1, -u.e2.x * 0.12);
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3<f32>(luma), rgb, u.params.w);
    if (abs(u.e2.z) > 0.0001) {
        // Hue: rotate the colour around the grey axis.
        let k = vec3<f32>(0.57735027);
        let cs = cos(u.e2.z);
        let sn = sin(u.e2.z);
        rgb = rgb * cs + cross(k, rgb) * sn + k * dot(k, rgb) * (1.0 - cs);
    }
    let sepia = vec3<f32>(
        dot(rgb, vec3<f32>(0.393, 0.769, 0.189)),
        dot(rgb, vec3<f32>(0.349, 0.686, 0.168)),
        dot(rgb, vec3<f32>(0.272, 0.534, 0.131)));
    rgb = mix(rgb, sepia, u.e2.w);
    rgb = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    if (u.e3.z > 0.5) { rgb = vec3<f32>(1.0) - rgb; }
    let from_centre = distance(in.uv, vec2<f32>(0.5)) * 1.41421356;
    rgb = rgb * (1.0 - u.e1.z * smoothstep(0.35, 1.0, from_centre)) * u.fx.z;
    rgb = pow(clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(2.2));

    // Wipes reveal the layer behind a soft edge that sweeps across it.
    var mask = 1.0;
    if (u.fx.x > 0.5) {
        var coord = in.uv.x;
        if (u.fx.x > 1.5) { coord = 1.0 - in.uv.x; }
        if (u.fx.x > 2.5) { coord = in.uv.y; }
        if (u.fx.x > 3.5) { coord = 1.0 - in.uv.y; }
        let soft = 0.04;
        let edge = u.fx.y * (1.0 + soft);
        mask = 1.0 - smoothstep(edge - soft, edge, coord);
    }
    let inside = step(u.crop.x, in.uv.x) * step(in.uv.x, 1.0 - u.crop.z)
        * step(u.crop.y, in.uv.y) * step(in.uv.y, 1.0 - u.crop.w);
    return vec4<f32>(rgb, alpha * u.params.x * mask * inside);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    row0: [f32; 4],
    row1: [f32; 4],
    params: [f32; 4],
    fx: [f32; 4],
    crop: [f32; 4],
    e1: [f32; 4],
    e2: [f32; 4],
    e3: [f32; 4],
    key: [f32; 4],
    e5: [f32; 4],
}

pub struct DrawLayer {
    key: Id,
    frame: Arc<Frame>,
    uniforms: Uniforms,
}

/// Work out where a clip's frame lands in the output and how it is graded.
pub fn draw_layer(out_w: u32, out_h: u32, layer: &Layer, frame_no: i64, frame: Arc<Frame>) -> DrawLayer {
    let clip = &layer.clip;
    let e = &clip.effects;
    let (w, h) = (out_w as f32, out_h as f32);
    let (fw, fh) = (frame.w as f32, frame.h as f32);
    // Fit the source inside the output, then apply the clip's own scale.
    let fit = (w / fw).min(h / fh);
    let (lw, lh) = (fw * fit * clip.scale, fh * fit * clip.scale);
    let (sin, cos) = (-clip.rotation).to_radians().sin_cos();
    let flag = |on: bool| if on { 1.0 } else { 0.0 };
    let [kr, kg, kb] = e.key_color.map(|v| v as f32 / 255.0);
    DrawLayer {
        key: clip.id,
        frame,
        uniforms: Uniforms {
            row0: [cos * lw / w, -sin * lh / w, clip.pos[0] * 2.0, 0.0],
            row1: [sin * lw / h, cos * lh / h, -clip.pos[1] * 2.0, 0.0],
            params: [clip.opacity * clip.fade_gain(frame_no), clip.brightness, clip.contrast, clip.saturation],
            fx: [layer.fx.wipe as f32, layer.fx.progress, layer.fx.gain, 0.0],
            crop: e.crop,
            e1: [e.blur, e.sharpen, e.vignette, e.pixelate],
            e2: [e.temperature, e.tint, e.hue.to_radians(), e.sepia],
            e3: [flag(e.flip_h), flag(e.flip_v), flag(e.invert), flag(e.key)],
            key: [kr, kg, kb, e.key_tolerance],
            e5: [e.key_softness, 1.0 / fw, 1.0 / fh, 0.0],
        },
    }
}

struct LayerGpu {
    texture: wgpu::Texture,
    bind: wgpu::BindGroup,
    ubuf: wgpu::Buffer,
    dims: (u32, u32),
    /// Id of the frame last uploaded, to skip redundant uploads.
    src: u64,
}

pub struct Compositor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    target: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: (u32, u32),
    layers: HashMap<Id, LayerGpu>,
    readback: Option<wgpu::Buffer>,
}

fn make_target(device: &wgpu::Device, w: u32, h: u32) -> (wgpu::Texture, wgpu::TextureView) {
    let t = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("composite"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let v = t.create_view(&Default::default());
    (t, v)
}

impl Compositor {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, w: u32, h: u32) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("composite"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("layer"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("composite"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("composite"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: FORMAT,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let (target, view) = make_target(&device, w, h);
        Self { device, queue, pipeline, layout, sampler, target, view, size: (w, h), layers: HashMap::new(), readback: None }
    }

    /// Returns true if the target was recreated (the view changed).
    pub fn resize(&mut self, w: u32, h: u32) -> bool {
        if self.size == (w, h) {
            return false;
        }
        let (t, v) = make_target(&self.device, w, h);
        self.target = t;
        self.view = v;
        self.size = (w, h);
        self.readback = None;
        true
    }

    fn upload(&mut self, l: &DrawLayer) {
        let dims = (l.frame.w, l.frame.h);
        if self.layers.get(&l.key).is_none_or(|g| g.dims != dims) {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("layer"),
                size: wgpu::Extent3d { width: dims.0, height: dims.1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let ubuf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("layer uniforms"),
                size: std::mem::size_of::<Uniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("layer"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&texture.create_view(&Default::default())),
                    },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            });
            self.layers.insert(l.key, LayerGpu { texture, bind, ubuf, dims, src: 0 });
        }
        let g = self.layers.get_mut(&l.key).unwrap();
        let src = l.frame.id;
        if g.src != src {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &g.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &l.frame.data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * dims.0), rows_per_image: Some(dims.1) },
                wgpu::Extent3d { width: dims.0, height: dims.1, depth_or_array_layers: 1 },
            );
            g.src = src;
        }
        self.queue.write_buffer(&g.ubuf, 0, bytemuck::bytes_of(&l.uniforms));
    }

    /// Composite the layers (bottom first) over black into the target.
    pub fn render(&mut self, layers: &[DrawLayer]) {
        self.layers.retain(|k, _| layers.iter().any(|l| l.key == *k));
        for l in layers {
            self.upload(l);
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.pipeline);
            for l in layers {
                pass.set_bind_group(0, &self.layers[&l.key].bind, &[]);
                pass.draw(0..4, 0..1);
            }
        }
        self.queue.submit([enc.finish()]);
    }

    /// Copy the target back to system memory as tightly packed RGBA rows.
    pub fn read_pixels(&mut self, out: &mut Vec<u8>) -> Result<(), String> {
        let (w, h) = self.size;
        let padded = (4 * w).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buf = self.readback.get_or_insert_with(|| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("readback"),
                size: (padded * h) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.device.poll(wgpu::Maintain::Wait);
        rx.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        {
            let data = slice.get_mapped_range();
            out.clear();
            for row in data.chunks_exact(padded as usize) {
                out.extend_from_slice(&row[..(4 * w) as usize]);
            }
        }
        buf.unmap();
        Ok(())
    }
}

/// A GPU device with no window, for command-line rendering.
pub fn headless_device() -> Result<(wgpu::Device, wgpu::Queue, String), String> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .ok_or("no GPU adapter found")?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        .map_err(|e| e.to_string())?;
    Ok((device, queue, format!("{} ({:?})", info.name, info.backend)))
}
