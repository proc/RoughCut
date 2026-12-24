//! Final render: decode -> GPU composite -> hardware encode (VideoToolbox / NVENC) via FFmpeg.

use crate::audio::{self, AudioData};
use crate::decode::Provider;
use crate::gpu::{self, Compositor};
use crate::media::{self, Codec};
use crate::model::{fps_rational, Id, Project};
use eframe::wgpu;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Clone)]
pub struct ExportSettings {
    pub path: PathBuf,
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub bitrate_mbps: u32,
    pub use_hw: bool,
}

pub struct ExportHandle {
    pub done_frames: Arc<AtomicU64>,
    pub total_frames: u64,
    pub cancel: Arc<AtomicBool>,
    pub result: crossbeam_channel::Receiver<Result<(), String>>,
    pub started: std::time::Instant,
}

pub fn start(
    project: Arc<Project>,
    settings: ExportSettings,
    device: wgpu::Device,
    queue: wgpu::Queue,
    audio: HashMap<Id, Arc<AudioData>>,
    ctx: eframe::egui::Context,
) -> ExportHandle {
    let done_frames = Arc::new(AtomicU64::new(0));
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = crossbeam_channel::bounded(1);
    let (d, c) = (done_frames.clone(), cancel.clone());
    let total_frames = project.duration().max(0) as u64;
    std::thread::Builder::new()
        .name("export".into())
        .spawn(move || {
            let r = run(&project, &settings, device, queue, &audio, &d, &c);
            if r.is_err() || c.load(Ordering::Relaxed) {
                let _ = std::fs::remove_file(&settings.path);
            }
            let _ = tx.send(r);
            ctx.request_repaint();
        })
        .expect("spawn export thread");
    ExportHandle { done_frames, total_frames, cancel, result: rx, started: std::time::Instant::now() }
}

fn encoder_args(encoder: &str, s: &ExportSettings) -> Vec<String> {
    let rate = format!("{}M", s.bitrate_mbps.max(1));
    let v = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    match encoder {
        "h264_videotoolbox" => v(&["-b:v", &rate, "-profile:v", "high", "-allow_sw", "1"]),
        "hevc_videotoolbox" => v(&["-b:v", &rate, "-tag:v", "hvc1", "-allow_sw", "1"]),
        "h264_nvenc" => v(&["-preset", "p5", "-rc", "vbr", "-b:v", &rate, "-maxrate", &rate, "-profile:v", "high"]),
        "hevc_nvenc" => v(&["-preset", "p5", "-rc", "vbr", "-b:v", &rate, "-maxrate", &rate, "-tag:v", "hvc1"]),
        "libx264" => v(&["-preset", "medium", "-b:v", &rate, "-profile:v", "high"]),
        "libx265" => v(&["-preset", "medium", "-b:v", &rate, "-tag:v", "hvc1"]),
        "prores_videotoolbox" => v(&["-profile:v", "hq"]),
        "prores_ks" => v(&["-profile:v", "3", "-vendor", "apl0"]),
        _ => vec![],
    }
}

pub fn run(
    project: &Project,
    s: &ExportSettings,
    device: wgpu::Device,
    queue: wgpu::Queue,
    audio: &HashMap<Id, Arc<AudioData>>,
    done: &AtomicU64,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let total = project.duration();
    if total <= 0 {
        return Err("The timeline is empty.".into());
    }
    let (w, h) = ((s.width / 2 * 2).max(2), (s.height / 2 * 2).max(2));
    let (encoder, _) = media::caps()
        .encoder(s.codec, s.use_hw)
        .ok_or("No encoder for this codec is available in the installed FFmpeg.")?;

    // Mix the whole soundtrack offline into a temporary raw PCM file.
    let mix = audio::build_mix(project, audio);
    let audio_path = if mix.is_empty() {
        None
    } else {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let path = std::env::temp_dir().join(format!("roughcut-{}-{stamp}.f32", std::process::id()));
        let mut f = std::io::BufWriter::new(std::fs::File::create(&path).map_err(|e| e.to_string())?);
        let total_samples = project.frame_to_sample(total);
        let mut pos = 0i64;
        let mut buf = vec![0f32; 48_000 * 2];
        while pos < total_samples {
            let n = ((total_samples - pos) as usize).min(buf.len() / 2);
            buf[..n * 2].fill(0.0);
            audio::mix_into(&mix, pos, &mut buf[..n * 2]);
            for v in &mut buf[..n * 2] {
                *v = v.clamp(-1.0, 1.0);
            }
            f.write_all(bytemuck::cast_slice(&buf[..n * 2])).map_err(|e| e.to_string())?;
            pos += n as i64;
        }
        f.flush().map_err(|e| e.to_string())?;
        Some(path)
    };

    let (fn_, fd) = fps_rational(project.fps);
    let prores = s.codec == Codec::ProRes;
    let mut c = media::command(media::ffmpeg());
    c.args(["-y", "-hide_banner", "-loglevel", "error"])
        .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{w}x{h}"), "-r", &format!("{fn_}/{fd}"), "-i", "pipe:0"]);
    if let Some(p) = &audio_path {
        c.args(["-f", "f32le", "-ar", "48000", "-ac", "2", "-i"]).arg(p);
    }
    c.args(["-map", "0:v"]);
    if audio_path.is_some() {
        c.args(["-map", "1:a"]);
    }
    let pix = if prores { "yuv422p10le" } else { "yuv420p" };
    c.args(["-vf", &format!("scale=out_color_matrix=bt709:out_range=tv,format={pix}")])
        .args(["-c:v", encoder])
        .args(encoder_args(encoder, s))
        .args(["-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709", "-color_range", "tv"]);
    if audio_path.is_some() {
        if prores {
            c.args(["-c:a", "pcm_s24le"]);
        } else {
            c.args(["-c:a", "aac", "-b:a", "256k"]);
        }
    }
    if !prores {
        c.args(["-movflags", "+faststart"]);
    }
    c.arg(&s.path).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());

    let mut child = c.spawn().map_err(|e| format!("could not start ffmpeg: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no ffmpeg stdin")?;
    let mut stderr = child.stderr.take().ok_or("no ffmpeg stderr")?;
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });

    let mut provider = Provider::new();
    let mut comp = Compositor::new(device, queue, w, h);
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    let mut failure: Option<String> = None;
    for frame in 0..total {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let decoded = provider.layers(project, frame, (w, h));
        let keep: Vec<Id> = decoded.iter().map(|(l, _)| l.clip.id).collect();
        provider.retain(&keep);
        let layers: Vec<_> = decoded.into_iter().map(|(layer, f)| gpu::draw_layer(w, h, &layer, frame, f)).collect();
        comp.render(&layers);
        if let Err(e) = comp.read_pixels(&mut pixels) {
            failure = Some(format!("GPU readback failed: {e}"));
            break;
        }
        if stdin.write_all(&pixels).is_err() {
            failure = Some(String::new()); // the encoder quit; its stderr says why
            break;
        }
        done.store(frame as u64 + 1, Ordering::Relaxed);
    }
    drop(stdin);
    let cancelled = cancel.load(Ordering::Relaxed);
    if cancelled {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let log = err_thread.join().unwrap_or_default();
    if let Some(p) = audio_path {
        let _ = std::fs::remove_file(p);
    }
    if cancelled {
        return Err("Export cancelled.".into());
    }
    match failure {
        Some(msg) if !msg.is_empty() => Err(msg),
        _ if !status.success() || failure.is_some() => Err(format!("Encoder ({encoder}) failed: {}", log.trim())),
        _ => Ok(()),
    }
}
