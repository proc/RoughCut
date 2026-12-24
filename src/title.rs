//! Title rendering: lays out text and rasterizes it to a transparent RGBA frame.

use crate::decode::Frame;
use crate::model::{Title, TitleFont};
use ab_glyph::{point, Font, FontArc, FontVec, PxScale, ScaleFont};
use std::sync::OnceLock;

/// System font files to try, best first. The bundled font is used when none load.
fn candidates(font: TitleFont) -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        match font {
            TitleFont::Sans => &["/System/Library/Fonts/Supplemental/Arial.ttf", "/System/Library/Fonts/Helvetica.ttc"],
            TitleFont::SansBold => &["/System/Library/Fonts/Supplemental/Arial Bold.ttf"],
            TitleFont::Serif => &["/System/Library/Fonts/Supplemental/Georgia.ttf", "/System/Library/Fonts/Supplemental/Times New Roman.ttf"],
            TitleFont::Mono => &["/System/Library/Fonts/Menlo.ttc", "/System/Library/Fonts/Supplemental/Courier New.ttf"],
        }
    } else if cfg!(windows) {
        match font {
            TitleFont::Sans => &["C:\\Windows\\Fonts\\segoeui.ttf", "C:\\Windows\\Fonts\\arial.ttf"],
            TitleFont::SansBold => &["C:\\Windows\\Fonts\\segoeuib.ttf", "C:\\Windows\\Fonts\\arialbd.ttf"],
            TitleFont::Serif => &["C:\\Windows\\Fonts\\georgia.ttf", "C:\\Windows\\Fonts\\times.ttf"],
            TitleFont::Mono => &["C:\\Windows\\Fonts\\consola.ttf", "C:\\Windows\\Fonts\\cour.ttf"],
        }
    } else {
        match font {
            TitleFont::Sans => &["/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"],
            TitleFont::SansBold => &["/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"],
            TitleFont::Serif => &["/usr/share/fonts/truetype/dejavu/DejaVuSerif.ttf"],
            TitleFont::Mono => &["/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"],
        }
    }
}

fn load(font: TitleFont) -> FontArc {
    for path in candidates(font) {
        let loaded = std::fs::read(path).ok().and_then(|data| FontVec::try_from_vec_and_index(data, 0).ok());
        if let Some(f) = loaded {
            return FontArc::new(f);
        }
    }
    let bundled = if font == TitleFont::Mono { epaint_default_fonts::HACK_REGULAR } else { epaint_default_fonts::UBUNTU_LIGHT };
    FontArc::try_from_slice(bundled).expect("bundled font is valid")
}

fn font(font: TitleFont) -> &'static FontArc {
    static FONTS: OnceLock<[FontArc; 4]> = OnceLock::new();
    let all = FONTS.get_or_init(|| TitleFont::ALL.map(load));
    &all[TitleFont::ALL.iter().position(|f| *f == font).unwrap_or(0)]
}

/// Render a title centred in a transparent frame of the given size.
pub fn rasterize(title: &Title, dims: (u32, u32)) -> Frame {
    let (w, h) = (dims.0 as usize, dims.1 as usize);
    let font = font(title.font);
    let px = (title.size * h as f32).max(4.0);
    let scaled = font.as_scaled(PxScale::from(px));
    let line_h = scaled.height() + scaled.line_gap();

    let width_of = |line: &str| {
        let mut x = 0.0;
        let mut prev = None;
        for ch in line.chars() {
            let id = font.glyph_id(ch);
            if let Some(p) = prev {
                x += scaled.kern(p, id);
            }
            x += scaled.h_advance(id);
            prev = Some(id);
        }
        x
    };
    let lines: Vec<&str> = title.text.lines().collect();
    let widths: Vec<f32> = lines.iter().map(|l| width_of(l)).collect();
    let block_w = widths.iter().cloned().fold(0.0f32, f32::max);
    let block_h = line_h * lines.len() as f32;
    let top = (h as f32 - block_h) / 2.0;

    // Glyph coverage for the whole frame.
    let mut cov = vec![0f32; w * h];
    for (i, line) in lines.iter().enumerate() {
        let mut x = (w as f32 - widths[i]) / 2.0;
        let baseline = top + i as f32 * line_h + scaled.ascent();
        let mut prev = None;
        for ch in line.chars() {
            let id = font.glyph_id(ch);
            if let Some(p) = prev {
                x += scaled.kern(p, id);
            }
            if let Some(outline) = font.outline_glyph(id.with_scale_and_position(px, point(x, baseline))) {
                let b = outline.px_bounds();
                outline.draw(|gx, gy, c| {
                    let (tx, ty) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
                    if tx >= 0 && ty >= 0 && (tx as usize) < w && (ty as usize) < h {
                        let slot = &mut cov[ty as usize * w + tx as usize];
                        *slot = slot.max(c);
                    }
                });
            }
            x += scaled.h_advance(id);
            prev = Some(id);
        }
    }

    let pad = px * 0.35;
    let box_x = ((w as f32 - block_w) / 2.0 - pad, (w as f32 + block_w) / 2.0 + pad);
    let box_y = (top - pad * 0.6, top + block_h + pad * 0.6);
    let shadow_d = (px * 0.05).round().max(1.0) as usize;
    let [r, g, b] = title.color;
    let mut data = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let text = cov[y * w + x];
            let mut under = 0.0f32; // black backdrop and shadow beneath the text
            if title.backdrop > 0.0 && !lines.is_empty() {
                let (fx, fy) = (x as f32, y as f32);
                if fx >= box_x.0 && fx < box_x.1 && fy >= box_y.0 && fy < box_y.1 {
                    under = title.backdrop.min(1.0);
                }
            }
            if title.shadow && x >= shadow_d && y >= shadow_d {
                let s = cov[(y - shadow_d) * w + (x - shadow_d)] * 0.65;
                under = s + under * (1.0 - s);
            }
            let alpha = text + under * (1.0 - text);
            let o = (y * w + x) * 4;
            // Straight alpha. Fully transparent pixels keep the text colour so filtering has no dark fringe.
            let k = if alpha > 0.0 { text / alpha } else { 1.0 };
            data[o] = (r as f32 * k).round() as u8;
            data[o + 1] = (g as f32 * k).round() as u8;
            data[o + 2] = (b as f32 * k).round() as u8;
            data[o + 3] = (alpha * 255.0).round() as u8;
        }
    }
    Frame::new(dims.0, dims.1, data)
}
