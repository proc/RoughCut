//! The look of the app: palette, fonts, widget styling and hand-drawn icons.

use eframe::egui::{
    self, epaint, pos2, vec2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Painter, Pos2,
    Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, TextStyle, Ui,
};
use std::sync::Arc;

/// Behind everything.
pub const BG: Color32 = Color32::from_rgb(6, 7, 11);
/// Recessed areas: the viewer and the timeline bed.
pub const WELL: Color32 = Color32::from_rgb(9, 10, 16);
/// Floating panels.
pub const PANEL: Color32 = Color32::from_rgb(14, 16, 24);
/// Controls.
pub const RAISED: Color32 = Color32::from_rgb(24, 27, 39);
pub const RAISED_HI: Color32 = Color32::from_rgb(36, 41, 58);
/// Hairlines.
pub const LINE: Color32 = Color32::from_rgb(34, 38, 54);
pub const TEXT: Color32 = Color32::from_rgb(228, 233, 247);
pub const TEXT_DIM: Color32 = Color32::from_rgb(120, 130, 158);
/// Electric cyan: selection, focus, primary actions.
pub const ACCENT: Color32 = Color32::from_rgb(56, 226, 255);
/// The playhead and anything "live".
pub const HOT: Color32 = Color32::from_rgb(255, 64, 129);
pub const VIDEO: Color32 = Color32::from_rgb(104, 116, 255);
pub const AUDIO: Color32 = Color32::from_rgb(32, 214, 170);
pub const TITLE: Color32 = Color32::from_rgb(206, 96, 255);

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

pub fn alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// Use the operating system's interface typeface when it can be loaded.
fn system_font(fonts: &mut FontDefinitions, name: &str, family: FontFamily, paths: &[&str]) {
    for path in paths {
        let Ok(bytes) = std::fs::read(path) else { continue };
        if ab_glyph::FontRef::try_from_slice(&bytes).is_err() {
            continue;
        }
        fonts.font_data.insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(family).or_default().insert(0, name.to_owned());
        return;
    }
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let (ui_fonts, mono_fonts): (&[&str], &[&str]) = if cfg!(target_os = "macos") {
        (
            &["/System/Library/Fonts/SFNS.ttf", "/System/Library/Fonts/Helvetica.ttc"],
            &["/System/Library/Fonts/SFNSMono.ttf", "/System/Library/Fonts/Menlo.ttc"],
        )
    } else if cfg!(windows) {
        (
            &["C:\\Windows\\Fonts\\SegUIVar.ttf", "C:\\Windows\\Fonts\\segoeui.ttf"],
            &["C:\\Windows\\Fonts\\CascadiaMono.ttf", "C:\\Windows\\Fonts\\consola.ttf"],
        )
    } else {
        (&["/usr/share/fonts/truetype/inter/Inter-Regular.ttf"], &[])
    };
    system_font(&mut fonts, "ui", FontFamily::Proportional, ui_fonts);
    system_font(&mut fonts, "mono", FontFamily::Monospace, mono_fonts);
    ctx.set_fonts(fonts);

    ctx.style_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::proportional(17.0)),
            (TextStyle::Body, FontId::proportional(13.0)),
            (TextStyle::Button, FontId::proportional(13.0)),
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Monospace, FontId::monospace(12.0)),
        ]
        .into();
        s.spacing.item_spacing = vec2(8.0, 7.0);
        s.spacing.button_padding = vec2(11.0, 5.0);
        s.spacing.interact_size = vec2(40.0, 26.0);
        s.spacing.slider_width = 118.0;
        s.spacing.slider_rail_height = 4.0;
        s.spacing.combo_width = 104.0;
        s.spacing.scroll = egui::style::ScrollStyle::floating();
        s.spacing.menu_margin = Margin::same(8);
        s.spacing.window_margin = Margin::same(18);

        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = Color32::from_rgb(17, 20, 30);
        v.extreme_bg_color = Color32::from_rgb(7, 8, 13);
        v.faint_bg_color = RAISED;
        v.window_corner_radius = CornerRadius::same(14);
        v.menu_corner_radius = CornerRadius::same(10);
        v.window_stroke = Stroke::new(1.0_f32, LINE);
        v.window_shadow = epaint::Shadow { offset: [0, 14], blur: 44, spread: 0, color: Color32::from_black_alpha(170) };
        v.popup_shadow = epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(150) };
        v.selection.bg_fill = Color32::from_rgb(20, 108, 138);
        v.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
        v.hyperlink_color = ACCENT;
        v.slider_trailing_fill = true;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, LINE);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT);
        v.widgets.noninteractive.corner_radius = CornerRadius::same(8);
        for (w, fill, stroke, text) in [
            (&mut v.widgets.inactive, RAISED, Stroke::new(1.0_f32, Color32::from_rgb(42, 47, 66)), TEXT),
            (&mut v.widgets.hovered, RAISED_HI, Stroke::new(1.0_f32, alpha(ACCENT, 150)), Color32::WHITE),
            (&mut v.widgets.active, mix(RAISED_HI, ACCENT, 0.35), Stroke::new(1.0_f32, ACCENT), Color32::WHITE),
            (&mut v.widgets.open, RAISED_HI, Stroke::new(1.0_f32, alpha(ACCENT, 110)), Color32::WHITE),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = stroke;
            w.fg_stroke = Stroke::new(1.0_f32, text);
            w.corner_radius = CornerRadius::same(8);
            w.expansion = 0.0;
        }
    });
}

/// A floating panel.
pub fn card(outer: Margin) -> egui::Frame {
    egui::Frame::new()
        .fill(PANEL)
        .corner_radius(14)
        .stroke(Stroke::new(1.0_f32, LINE))
        .inner_margin(Margin::same(12))
        .outer_margin(outer)
}

/// Small, widely spaced capitals for section labels.
pub fn caps(text: &str) -> RichText {
    RichText::new(text).size(10.0).color(TEXT_DIM).extra_letter_spacing(1.6)
}

/// A section label spanning a row of a two-column grid.
pub fn grid_section(ui: &mut Ui, text: &str) {
    ui.label(caps(text));
    ui.label("");
    ui.end_row();
}

/// A rounded tag with a coloured dot, used to name what is selected.
pub fn chip(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new().fill(mix(PANEL, color, 0.16)).corner_radius(99).inner_margin(Margin::symmetric(10, 4)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (dot, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 3.5, color);
            ui.label(RichText::new(text).size(12.0).color(mix(TEXT, color, 0.25)));
        });
    });
}

/// The primary action button.
pub fn accent_button(ui: &mut Ui, text: &str) -> Response {
    let label = RichText::new(text).color(Color32::from_rgb(3, 20, 26)).strong();
    let prev = ui.visuals().widgets.hovered.weak_bg_fill;
    ui.visuals_mut().widgets.hovered.weak_bg_fill = mix(ACCENT, Color32::WHITE, 0.25);
    ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::NONE;
    let r = ui.add(egui::Button::new(label).fill(ACCENT).corner_radius(99).min_size(vec2(84.0, 26.0)));
    ui.visuals_mut().widgets.hovered.weak_bg_fill = prev;
    r
}

/// A line with a soft halo.
pub fn glow_line(p: &Painter, a: Pos2, b: Pos2, color: Color32) {
    p.line_segment([a, b], Stroke::new(7.0_f32, alpha(color, 16)));
    p.line_segment([a, b], Stroke::new(3.5_f32, alpha(color, 46)));
    p.line_segment([a, b], Stroke::new(1.5_f32, color));
}

/// A rounded outline with a soft halo.
pub fn glow_rect(p: &Painter, r: Rect, radius: f32, color: Color32) {
    p.rect_stroke(r.expand(2.5), radius + 2.5, Stroke::new(3.0_f32, alpha(color, 34)), StrokeKind::Middle);
    p.rect_stroke(r, radius, Stroke::new(1.5_f32, color), StrokeKind::Inside);
}

#[derive(Clone, Copy)]
pub enum Icon {
    Play,
    Pause,
    Start,
    End,
    Rewind,
    Forward,
}

fn tri(p: &Painter, pts: [Pos2; 3], color: Color32) {
    p.add(Shape::convex_polygon(pts.to_vec(), color, Stroke::NONE));
}

/// Draw an icon centred on `c`, about `2 * s` across.
pub fn paint_icon(p: &Painter, c: Pos2, s: f32, icon: Icon, color: Color32) {
    let right = |x: f32, w: f32| [pos2(x, c.y - s * 0.8), pos2(x, c.y + s * 0.8), pos2(x + w, c.y)];
    let left = |x: f32, w: f32| [pos2(x, c.y - s * 0.8), pos2(x, c.y + s * 0.8), pos2(x - w, c.y)];
    let bar = |x: f32, w: f32| Rect::from_min_max(pos2(x, c.y - s * 0.8), pos2(x + w, c.y + s * 0.8));
    match icon {
        Icon::Play => tri(p, [pos2(c.x - s * 0.55, c.y - s), pos2(c.x - s * 0.55, c.y + s), pos2(c.x + s * 0.95, c.y)], color),
        Icon::Pause => {
            p.rect_filled(bar(c.x - s * 0.75, s * 0.5).expand2(vec2(0.0, s * 0.15)), 1.5, color);
            p.rect_filled(bar(c.x + s * 0.25, s * 0.5).expand2(vec2(0.0, s * 0.15)), 1.5, color);
        }
        Icon::Start => {
            p.rect_filled(bar(c.x - s * 0.9, s * 0.3), 1.0, color);
            tri(p, left(c.x + s * 0.9, s * 1.3), color);
        }
        Icon::End => {
            p.rect_filled(bar(c.x + s * 0.6, s * 0.3), 1.0, color);
            tri(p, right(c.x - s * 0.9, s * 1.3), color);
        }
        Icon::Rewind => {
            tri(p, left(c.x, s), color);
            tri(p, left(c.x + s, s), color);
        }
        Icon::Forward => {
            tri(p, right(c.x - s, s), color);
            tri(p, right(c.x, s), color);
        }
    }
}

/// A round, borderless transport button.
pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
    if resp.hovered() {
        ui.painter().circle_filled(rect.center(), 17.0, RAISED_HI);
    }
    paint_icon(ui.painter(), rect.center(), 6.5, icon, if resp.hovered() { Color32::WHITE } else { TEXT });
    resp.on_hover_text(tip)
}

/// The glowing play / pause button.
pub fn play_button(ui: &mut Ui, playing: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::click());
    let c = rect.center();
    let color = if playing { HOT } else { ACCENT };
    let p = ui.painter();
    p.circle_filled(c, 24.0, alpha(color, 18));
    p.circle_filled(c, 21.5, alpha(color, 40));
    p.circle_filled(c, 18.5, if resp.hovered() { mix(color, Color32::WHITE, 0.25) } else { color });
    paint_icon(p, c, 6.5, if playing { Icon::Pause } else { Icon::Play }, Color32::from_rgb(4, 10, 16));
    resp.on_hover_text("Play / pause (Space)")
}

/// A segmented level meter.
pub fn meter(ui: &mut Ui, level: f32) {
    let segments = 16;
    let (rect, _) = ui.allocate_exact_size(vec2(segments as f32 * 6.0, 14.0), Sense::hover());
    let db = (20.0 * level.max(1e-4).log10()).clamp(-48.0, 0.0);
    let lit = ((db + 48.0) / 48.0 * segments as f32).round() as i32;
    for i in 0..segments {
        let x = rect.left() + i as f32 * 6.0;
        let seg = Rect::from_min_max(pos2(x, rect.top() + 2.0), pos2(x + 4.0, rect.bottom() - 2.0));
        let on_color = if i >= segments - 2 { HOT } else { mix(AUDIO, ACCENT, i as f32 / segments as f32) };
        ui.painter().rect_filled(seg, 1.5, if i < lit { on_color } else { RAISED });
    }
}
