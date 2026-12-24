//! The timeline panel: drawing, scrubbing, moving, trimming, splitting and drop targets.

use crate::app::{Action, App};
use crate::theme::{self, ACCENT};
use crate::audio::PEAK_BLOCK;
use crate::model::{Clip, Id, Project, TrackKind, AUDIO_RATE};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind};

const HEADER_W: f32 = 142.0;
const RULER_H: f32 = 28.0;
const VIDEO_H: f32 = 58.0;
const AUDIO_H: f32 = 46.0;
const GAP: f32 = 4.0;
const EDGE_PX: f32 = 7.0;
const SCROLLBAR_W: f32 = 12.0;
const MIN_PPF: f32 = 0.02;
const MAX_PPF: f32 = 60.0;

/// Drag-and-drop payload for dragging media from the bin.
pub struct AssetDrag(pub Id);

#[derive(Clone, Copy, PartialEq)]
pub enum Tool {
    Select,
    Razor,
}

#[derive(Clone)]
pub enum Drag {
    None,
    Scrub,
    /// `orig` holds (clip, start, track) for every clip being moved.
    Move { primary: Id, grab: i64, orig: Vec<(Id, i64, Id)> },
    /// `orig` holds (clip, start, src_in, len) for every clip being trimmed.
    Trim { left: bool, orig: Vec<(Id, i64, i64, i64)> },
    /// Dragging the vertical scrollbar; `grab` is where on the thumb it is held.
    VScroll { grab: f32 },
}

pub struct TimelineState {
    /// Zoom: pixels per frame.
    pub ppf: f32,
    /// Horizontal scroll in pixels.
    pub scroll: f32,
    /// Vertical scroll of the tracks in pixels.
    pub vscroll: f32,
    pub tool: Tool,
    pub snap: bool,
    pub drag: Drag,
    /// Zoom to fit the whole timeline on the next frame.
    pub fit: bool,
    /// Whether the current drag has already recorded its undo point.
    pushed: bool,
}

impl Default for TimelineState {
    fn default() -> Self {
        Self { ppf: 2.0, scroll: 0.0, vscroll: 0.0, tool: Tool::Select, snap: true, drag: Drag::None, fit: false, pushed: false }
    }
}

impl TimelineState {
    pub fn zoom_by(&mut self, k: f32) {
        self.ppf = (self.ppf * k).clamp(MIN_PPF, MAX_PPF);
        self.scroll *= k;
    }
}

struct Row {
    track: Id,
    kind: TrackKind,
    y0: f32,
    y1: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Left,
    Right,
    Body,
}

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Ruler,
    Header(usize),
    Clip(Id, Edge),
    Lane,
}

/// Geometry shared by hit-testing and drawing.
struct View {
    rect: Rect,
    x0: f32,
    ppf: f32,
    scroll: f32,
    rows: Vec<Row>,
}

impl View {
    fn x(&self, frame: i64) -> f32 {
        self.x0 + frame as f32 * self.ppf - self.scroll
    }
    fn frame(&self, x: f32) -> i64 {
        ((x - self.x0 + self.scroll) / self.ppf).round() as i64
    }
    fn row_at(&self, y: f32) -> Option<usize> {
        // Rows scrolled up behind the ruler cannot be reached.
        if y < self.rect.top() + RULER_H {
            return None;
        }
        self.rows.iter().position(|r| y >= r.y0 && y < r.y1 + GAP)
    }
    fn hit(&self, project: &Project, p: Pos2) -> Hit {
        if p.x < self.x0 {
            return self.row_at(p.y).map(Hit::Header).unwrap_or(Hit::Lane);
        }
        if p.y < self.rect.top() + RULER_H {
            return Hit::Ruler;
        }
        let Some(row) = self.row_at(p.y).map(|i| &self.rows[i]) else { return Hit::Lane };
        if project.track(row.track).is_some_and(|t| t.locked) {
            return Hit::Lane;
        }
        for c in project.clips.iter().filter(|c| c.track == row.track) {
            let (a, b) = (self.x(c.start), self.x(c.end()));
            if p.x >= a && p.x < b {
                let edge = if b - a < EDGE_PX * 3.0 {
                    Edge::Body
                } else if p.x - a < EDGE_PX {
                    Edge::Left
                } else if b - p.x < EDGE_PX {
                    Edge::Right
                } else {
                    Edge::Body
                };
                return Hit::Clip(c.id, edge);
            }
        }
        Hit::Lane
    }
    fn mute_button(&self, row: &Row) -> Rect {
        Rect::from_min_size(pos2(self.x0 - 60.0, (row.y0 + row.y1) / 2.0 - 10.0), vec2(22.0, 20.0))
    }
    /// Source patch: where insert and overwrite edits put the clip from the source monitor.
    fn patch_button(&self, row: &Row) -> Rect {
        Rect::from_min_size(pos2(self.rect.left() + 6.0, (row.y0 + row.y1) / 2.0 - 10.0), vec2(24.0, 20.0))
    }
    fn lock_button(&self, row: &Row) -> Rect {
        self.mute_button(row).translate(vec2(25.0, 0.0))
    }
}

impl App {
    fn snap_points(&self, ignore: &[Id]) -> Vec<i64> {
        let mut pts = vec![0, self.playhead];
        for c in self.project.clips.iter().filter(|c| !ignore.contains(&c.id)) {
            pts.push(c.start);
            pts.push(c.end());
        }
        pts
    }

    /// Nearest snap point to `v` within `thr` frames, if snapping is on.
    fn snap(&self, v: i64, ignore: &[Id], thr: i64) -> i64 {
        if !self.tl.snap {
            return v;
        }
        self.snap_points(ignore)
            .into_iter()
            .filter(|p| (p - v).abs() <= thr)
            .min_by_key(|p| (p - v).abs())
            .unwrap_or(v)
    }

    fn drag_changed(&mut self) {
        if !self.tl.pushed {
            self.tl.pushed = true;
        }
        self.touch();
    }

    fn begin_drag(&mut self, hit: Hit, mouse_frame: i64, additive: bool) {
        self.tl.pushed = false;
        self.tl.drag = match hit {
            Hit::Ruler | Hit::Lane => {
                self.seek(mouse_frame);
                Drag::Scrub
            }
            Hit::Header(_) => Drag::None,
            Hit::Clip(_, _) if self.tl.tool == Tool::Razor => Drag::None,
            Hit::Clip(id, edge) => {
                if !self.selected.contains(&id) {
                    if !additive {
                        self.selected.clear();
                    }
                    self.select_group(id);
                }
                let Some(clip) = self.project.clip(id).cloned() else { return };
                match edge {
                    Edge::Body => Drag::Move {
                        primary: id,
                        grab: mouse_frame - clip.start,
                        orig: self
                            .project
                            .clips
                            .iter()
                            .filter(|c| self.selected.contains(&c.id))
                            .map(|c| (c.id, c.start, c.track))
                            .collect(),
                    },
                    _ => {
                        let left = edge == Edge::Left;
                        // Linked partners trim together when they share the edge being dragged.
                        let orig = self
                            .project
                            .group(id)
                            .into_iter()
                            .filter_map(|g| self.project.clip(g))
                            .filter(|g| if left { g.start == clip.start } else { g.end() == clip.end() })
                            .map(|g| (g.id, g.start, g.src_in, g.len))
                            .collect();
                        Drag::Trim { left, orig }
                    }
                }
            }
        };
    }

    fn drag_move(&mut self, mouse_frame: i64, hover_row: Option<(Id, TrackKind)>, thr: i64) {
        let Drag::Move { primary, grab, orig } = self.tl.drag.clone() else { return };
        let Some(&(_, p_start, p_track)) = orig.iter().find(|o| o.0 == primary) else { return };
        let ids: Vec<Id> = orig.iter().map(|o| o.0).collect();
        let len_of = |id: Id| self.project.clip(id).map(|c| c.len).unwrap_or(0);
        let mut delta = (mouse_frame - grab) - p_start;
        if self.tl.snap {
            let points = self.snap_points(&ids);
            let mut best: Option<i64> = None;
            for (id, start, _) in &orig {
                for edge in [start + delta, start + delta + len_of(*id)] {
                    for p in &points {
                        let adj = p - edge;
                        if adj.abs() <= thr && best.is_none_or(|b| adj.abs() < b.abs()) {
                            best = Some(adj);
                        }
                    }
                }
            }
            delta += best.unwrap_or(0);
        }
        delta = delta.max(-orig.iter().map(|o| o.1).min().unwrap_or(0));

        let p_kind = self.project.track(p_track).map(|t| t.kind);
        let target = hover_row
            .filter(|(id, kind)| Some(*kind) == p_kind && self.project.track(*id).is_some_and(|t| !t.locked))
            .map(|(id, _)| id)
            .unwrap_or(p_track);
        for cand in [target, p_track] {
            let track_for = |id: Id, track: Id| if id == primary { cand } else { track };
            let free = orig.iter().all(|(id, start, track)| {
                let (s, e) = (start + delta, start + delta + len_of(*id));
                self.project.range_free(track_for(*id, *track), s, e, &ids)
            });
            // The moved clips must not land on each other either.
            let clash = cand != p_track
                && orig.iter().any(|(id, start, track)| {
                    *id != primary
                        && *track == cand
                        && start + delta < p_start + delta + len_of(primary)
                        && start + delta + len_of(*id) > p_start + delta
                });
            if !free || clash {
                continue;
            }
            let changed = orig.iter().any(|(id, start, track)| {
                self.project.clip(*id).is_some_and(|c| c.start != start + delta || c.track != track_for(*id, *track))
            });
            if changed {
                if !self.tl.pushed {
                    self.history.push(&self.project);
                }
                for (id, start, track) in &orig {
                    let t = track_for(*id, *track);
                    if let Some(c) = self.project.clip_mut(*id) {
                        c.start = start + delta;
                        c.track = t;
                    }
                }
                self.drag_changed();
            }
            break;
        }
    }

    fn drag_trim(&mut self, mouse_frame: i64, thr: i64) {
        let Drag::Trim { left, orig } = self.tl.drag.clone() else { return };
        let ids: Vec<Id> = orig.iter().map(|o| o.0).collect();
        let want = self.snap(mouse_frame, &ids, thr);
        // Neighbouring clips limit how far the edge can go.
        let (mut lo, mut hi) = (i64::MIN, i64::MAX);
        for &(id, start, _, len) in &orig {
            let Some(clip) = self.project.clip(id) else { continue };
            let end = start + len;
            if left {
                lo = lo.max(self.project.prev_end(clip.track, start, &ids)).max(0);
                hi = hi.min(end - 1);
            } else {
                lo = lo.max(start + 1);
                hi = hi.min(self.project.next_start(clip.track, end, &ids));
            }
        }
        if lo > hi {
            return;
        }
        // Each clip as it would be with its edge at `edge`, worked out from how it was when the drag began.
        let project = &self.project;
        let trimmed = |edge: i64| -> Vec<(Clip, bool)> {
            orig.iter()
                .filter_map(|&(id, start, src_in, len)| {
                    let now = project.clip(id)?;
                    let mut was = now.clone();
                    for k in &mut was.keys {
                        k.t += now.start - start;
                    }
                    (was.start, was.src_in, was.len) = (start, src_in, len);
                    let new = was.trimmed(left, edge, project.is_still(now));
                    // The media has to exist, unless the clip is only getting shorter.
                    let ok = new.len <= len || project.fits_source(&new);
                    Some((new, ok))
                })
                .collect()
        };
        let fits = |edge: i64| trimmed(edge).iter().all(|(_, ok)| *ok);
        let mut edge = want.clamp(lo, hi);
        if !fits(edge) {
            // Go as far towards the pointer as the media allows.
            let Some(&(_, start, _, len)) = orig.first() else { return };
            let (mut good, mut bad) = (if left { start } else { start + len }, edge);
            while (good - bad).abs() > 1 {
                let mid = (good + bad) / 2;
                if fits(mid) {
                    good = mid;
                } else {
                    bad = mid;
                }
            }
            edge = good;
        }
        let changed = orig
            .iter()
            .any(|o| self.project.clip(o.0).is_some_and(|c| if left { c.start != edge } else { c.end() != edge }));
        if !changed {
            return;
        }
        let new = trimmed(edge);
        if !self.tl.pushed {
            self.history.push(&self.project);
        }
        for (clip, _) in new {
            if let Some(c) = self.project.clip_mut(clip.id) {
                *c = clip;
            }
        }
        self.drag_changed();
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // Tools sit together in one pill.
            egui::Frame::new().fill(theme::WELL).corner_radius(10).inner_margin(egui::Margin::same(2)).show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.selectable_value(&mut self.tl.tool, Tool::Select, "Select").on_hover_text("Selection tool (V)");
                ui.selectable_value(&mut self.tl.tool, Tool::Razor, "Razor").on_hover_text("Razor tool (C): click a clip to cut it");
            });
            ui.toggle_value(&mut self.tl.snap, "Snap").on_hover_text("Snap to clip edges and the playhead");
            ui.add_space(10.0);
            let has_sel = !self.selected.is_empty();
            if ui.button("Split").on_hover_text("Split at playhead (S)").clicked() {
                self.pending.push(Action::Split);
            }
            if ui.add_enabled(has_sel, egui::Button::new("Delete")).on_hover_text("Delete (Del)").clicked() {
                self.pending.push(Action::Delete);
            }
            if ui.add_enabled(has_sel, egui::Button::new("Ripple Delete")).on_hover_text("Delete and close the gap (Shift+Del)").clicked() {
                self.pending.push(Action::RippleDelete);
            }
            ui.add_space(10.0);
            if ui.button("+ Video Track").clicked() {
                self.pending.push(Action::AddTrack(TrackKind::Video));
            }
            if ui.button("+ Audio Track").clicked() {
                self.pending.push(Action::AddTrack(TrackKind::Audio));
            }
            if ui.button("+ Title").on_hover_text("Add a title at the playhead (T)").clicked() {
                self.pending.push(Action::AddTitle);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Fit").on_hover_text("Zoom to fit (Shift+Z)").clicked() {
                    self.tl.fit = true;
                }
                let before = self.tl.ppf;
                ui.add(egui::Slider::new(&mut self.tl.ppf, MIN_PPF..=MAX_PPF).logarithmic(true).show_value(false));
                self.tl.scroll *= self.tl.ppf / before;
                ui.label(theme::caps("ZOOM"));
            });
        });
    }

    pub(crate) fn timeline_ui(&mut self, ui: &mut egui::Ui) {
        self.toolbar(ui);
        ui.add_space(4.0);
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let x0 = rect.left() + HEADER_W;
        let content = Rect::from_min_max(pos2(x0, rect.top()), rect.max);
        let duration = self.project.duration();

        // ---- zoom and scroll ----
        if self.tl.fit {
            self.tl.fit = false;
            let span = duration.max((self.project.fps * 10.0) as i64) as f32;
            self.tl.ppf = (content.width() * 0.92 / span).clamp(MIN_PPF, MAX_PPF);
            self.tl.scroll = 0.0;
        }
        // Tracks scroll vertically under the ruler when they do not all fit.
        let tracks_h: f32 = self.project.tracks.iter().map(|t| if t.kind == TrackKind::Video { VIDEO_H } else { AUDIO_H } + GAP).sum();
        let max_vscroll = (tracks_h - (rect.height() - RULER_H - GAP)).max(0.0);
        if resp.contains_pointer() {
            let (scroll, zoom, hover) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
            if zoom != 1.0 {
                let px = hover.map(|p| p.x - x0).unwrap_or(0.0);
                let frame = (px + self.tl.scroll) / self.tl.ppf;
                self.tl.ppf = (self.tl.ppf * zoom).clamp(MIN_PPF, MAX_PPF);
                self.tl.scroll = frame * self.tl.ppf - px;
            }
            if max_vscroll > 0.0 {
                // Wheel moves through the tracks; a sideways swipe or Shift+wheel moves through time.
                self.tl.scroll -= scroll.x;
                self.tl.vscroll -= scroll.y;
            } else {
                self.tl.scroll -= scroll.x + scroll.y;
            }
        }
        if self.playing {
            let px = self.playhead as f32 * self.tl.ppf - self.tl.scroll;
            if px > content.width() - 24.0 || px < 0.0 {
                self.tl.scroll = self.playhead as f32 * self.tl.ppf - 60.0;
            }
        }
        let max_scroll = (duration as f32 * self.tl.ppf - content.width() * 0.4).max(0.0);
        self.tl.scroll = self.tl.scroll.clamp(0.0, max_scroll);
        self.tl.vscroll = self.tl.vscroll.clamp(0.0, max_vscroll);

        let mut rows = vec![];
        let mut y = rect.top() + RULER_H + GAP - self.tl.vscroll;
        for t in &self.project.tracks {
            let h = if t.kind == TrackKind::Video { VIDEO_H } else { AUDIO_H };
            rows.push(Row { track: t.id, kind: t.kind, y0: y, y1: y + h });
            y += h + GAP;
        }
        let view = View { rect, x0, ppf: self.tl.ppf, scroll: self.tl.scroll, rows };
        let thr = (8.0 / view.ppf).ceil() as i64;

        // ---- pointer interaction ----
        let (press, pressed, down, mods) =
            ui.input(|i| (i.pointer.press_origin(), i.pointer.primary_pressed(), i.pointer.primary_down(), i.modifiers));
        let additive = mods.shift || mods.command;
        // The vertical scrollbar: a strip down the right edge, below the ruler.
        let bar_top = rect.top() + RULER_H + GAP;
        let bar_len = rect.bottom() - bar_top;
        let on_bar = |p: Pos2| max_vscroll > 0.0 && p.x >= rect.right() - SCROLLBAR_W && p.y >= bar_top;
        if pressed && resp.contains_pointer() {
            if let Some(p) = press.filter(|p| on_bar(*p)) {
                // Hold the thumb where it was grabbed; a press beside it brings its middle to the pointer.
                let thumb_y = bar_top + self.tl.vscroll / tracks_h * bar_len;
                let thumb_h = bar_len * bar_len / tracks_h;
                let grab = if p.y >= thumb_y && p.y <= thumb_y + thumb_h { p.y - thumb_y } else { thumb_h / 2.0 };
                self.tl.drag = Drag::VScroll { grab };
            } else if let Some(p) = press.filter(|p| view.hit(&self.project, *p) == Hit::Ruler) {
                // Scrubbing responds on press; clip drags wait for real movement.
                self.begin_drag(Hit::Ruler, view.frame(p.x), false);
            }
        }
        if resp.drag_started() && matches!(self.tl.drag, Drag::None) {
            if let Some(p) = press {
                let hit = view.hit(&self.project, p);
                self.begin_drag(hit, view.frame(p.x), additive);
            }
        }
        if let Some(p) = resp.interact_pointer_pos().filter(|_| down) {
            let mf = view.frame(p.x);
            // Dragging a clip against the top or bottom edge scrolls the tracks.
            if matches!(self.tl.drag, Drag::Move { .. }) && max_vscroll > 0.0 {
                let step = if p.y < rect.top() + RULER_H + 18.0 {
                    -8.0
                } else if p.y > rect.bottom() - 18.0 {
                    8.0
                } else {
                    0.0
                };
                if step != 0.0 {
                    self.tl.vscroll = (self.tl.vscroll + step).clamp(0.0, max_vscroll);
                    ui.ctx().request_repaint();
                }
            }
            match self.tl.drag {
                Drag::Scrub => self.seek(mf),
                Drag::Move { .. } => {
                    let hover = view.row_at(p.y).map(|i| (view.rows[i].track, view.rows[i].kind));
                    self.drag_move(mf, hover, thr);
                }
                Drag::Trim { .. } => self.drag_trim(mf, thr),
                Drag::VScroll { grab } => {
                    self.tl.vscroll = ((p.y - bar_top - grab) / bar_len * tracks_h).clamp(0.0, max_vscroll);
                    ui.ctx().request_repaint();
                }
                Drag::None => {}
            }
        }
        if !down {
            self.tl.drag = Drag::None;
        }
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos().filter(|p| !on_bar(*p)) {
                let mf = view.frame(p.x);
                match view.hit(&self.project, p) {
                    Hit::Header(i) => {
                        let row = &view.rows[i];
                        let (mute, lock) = (view.mute_button(row).contains(p), view.lock_button(row).contains(p));
                        if view.patch_button(row).contains(p) {
                            self.project.toggle_patch(row.track);
                            self.touch();
                        } else if mute || lock {
                            self.begin_edit();
                            if let Some(t) = self.project.tracks.iter_mut().find(|t| t.id == row.track) {
                                if mute {
                                    t.muted = !t.muted;
                                } else {
                                    t.locked = !t.locked;
                                }
                            }
                        }
                    }
                    Hit::Ruler => self.seek(mf),
                    Hit::Clip(id, _) if self.tl.tool == Tool::Razor => {
                        let group = self.project.group(id);
                        let at = self.snap(mf, &[], thr);
                        let cuts = group.iter().filter_map(|g| self.project.clip(*g)).any(|c| c.start < at && at < c.end());
                        if cuts {
                            self.begin_edit();
                            self.project.split(&group, at);
                        }
                    }
                    Hit::Clip(id, _) => {
                        if additive && self.selected.contains(&id) {
                            for g in self.project.group(id) {
                                self.selected.remove(&g);
                            }
                        } else {
                            if !additive {
                                self.selected.clear();
                            }
                            self.select_group(id);
                        }
                    }
                    Hit::Lane => {
                        self.selected.clear();
                        self.seek(mf);
                    }
                }
            }
        }

        // ---- media dropped from the bin ----
        let drop_pos = ui.ctx().pointer_interact_pos().filter(|p| content.contains(*p));
        let dragging_asset = resp.dnd_hover_payload::<AssetDrag>().is_some();
        if let (Some(payload), Some(p)) = (resp.dnd_release_payload::<AssetDrag>(), drop_pos) {
            let track = view.row_at(p.y).map(|i| view.rows[i].track);
            self.begin_edit();
            let ids = self.project.insert_asset(payload.0, self.snap(view.frame(p.x), &[], thr), track);
            self.selected = ids.into_iter().collect();
        }

        // ---- cursor ----
        if let Some(p) = resp.hover_pos() {
            let icon = match (view.hit(&self.project, p), self.tl.tool, &self.tl.drag) {
                (_, _, Drag::Trim { .. }) => Some(egui::CursorIcon::ResizeHorizontal),
                (_, _, Drag::Move { .. }) => Some(egui::CursorIcon::Grabbing),
                (Hit::Clip(_, _), Tool::Razor, _) => Some(egui::CursorIcon::Crosshair),
                (Hit::Clip(_, Edge::Left | Edge::Right), Tool::Select, _) => Some(egui::CursorIcon::ResizeHorizontal),
                _ => None,
            };
            if let Some(icon) = icon {
                ui.ctx().set_cursor_icon(icon);
            }
        }

        self.draw_timeline(ui, &view, content, resp.hover_pos(), dragging_asset.then_some(drop_pos).flatten());
    }

    fn draw_timeline(&self, ui: &egui::Ui, view: &View, content: Rect, hover: Option<Pos2>, drop: Option<Pos2>) {
        let rect = view.rect;
        let painter = ui.painter_at(rect);
        let lanes = ui.painter_at(Rect::from_min_max(pos2(view.x0, rect.top() + RULER_H), rect.max));
        let below_ruler = ui.painter_at(Rect::from_min_max(pos2(rect.left(), rect.top() + RULER_H), rect.max));
        let font = FontId::proportional(11.0);
        let ruler = Rect::from_min_max(pos2(view.x0, rect.top()), pos2(rect.right(), rect.top() + RULER_H));
        let fps = self.project.fps.round().max(1.0) as i64;
        let steps = [1, 2, 5, 10, fps, 2 * fps, 5 * fps, 10 * fps, 30 * fps, 60 * fps, 120 * fps, 300 * fps, 600 * fps, 1800 * fps, 3600 * fps];
        let step = steps.iter().copied().find(|s| *s as f32 * view.ppf >= 90.0).unwrap_or(3600 * fps);
        let first_tick = (view.scroll / view.ppf) as i64 / step * step;

        // ---- track lanes and headers ----
        for row in &view.rows {
            let Some(track) = self.project.track(row.track) else { continue };
            let painter = &below_ruler;
            let color = if row.kind == TrackKind::Video { theme::VIDEO } else { theme::AUDIO };
            let lane = Rect::from_min_max(pos2(view.x0, row.y0), pos2(rect.right(), row.y1));
            painter.rect_filled(lane, 8.0, if track.locked { theme::mix(theme::WELL, theme::BG, 0.6) } else { theme::WELL });
            let header = Rect::from_min_max(pos2(rect.left(), row.y0), pos2(view.x0 - 6.0, row.y1));
            painter.rect_filled(header, 8.0, theme::RAISED);
            // Source patch: lit on the track that takes the source monitor's picture or sound.
            let patch = view.patch_button(row);
            let patched = self.project.patched(row.kind) == Some(row.track);
            painter.rect_filled(patch, 6.0, if patched { color } else { theme::WELL });
            painter.rect_stroke(patch, 6.0, eframe::egui::Stroke::new(1.0_f32, if patched { color } else { theme::LINE }), eframe::egui::StrokeKind::Inside);
            painter.text(
                patch.center(),
                Align2::CENTER_CENTER,
                if row.kind == TrackKind::Video { "V" } else { "A" },
                FontId::proportional(10.5),
                if patched { theme::BG } else { theme::alpha(theme::TEXT_DIM, 110) },
            );
            let tab = Rect::from_min_max(pos2(header.left() + 35.0, header.top() + 12.0), pos2(header.left() + 38.0, header.bottom() - 12.0));
            painter.rect_filled(tab, 2.0, if track.muted { theme::TEXT_DIM } else { color });
            painter.text(
                pos2(header.left() + 46.0, header.center().y),
                Align2::LEFT_CENTER,
                &track.name,
                FontId::proportional(13.0),
                if track.muted { theme::TEXT_DIM } else { theme::TEXT },
            );
            for (button, label, on, on_color) in [
                (view.mute_button(row), if row.kind == TrackKind::Video { "H" } else { "M" }, track.muted, theme::HOT),
                (view.lock_button(row), "L", track.locked, ACCENT),
            ] {
                painter.rect_filled(button, 6.0, if on { on_color } else { theme::RAISED_HI });
                painter.text(
                    button.center(),
                    Align2::CENTER_CENTER,
                    label,
                    FontId::proportional(10.5),
                    if on { theme::BG } else { theme::TEXT_DIM },
                );
            }
        }

        // ---- time grid behind the clips ----
        let mut f = first_tick;
        while view.x(f) < rect.right() {
            let x = view.x(f);
            for row in &view.rows {
                lanes.line_segment([pos2(x, row.y0 + 4.0), pos2(x, row.y1 - 4.0)], Stroke::new(1.0_f32, theme::alpha(theme::LINE, 150)));
            }
            f += step;
        }

        // ---- clips ----
        for row in &view.rows {
            let muted = self.project.track(row.track).is_some_and(|t| t.muted);
            for clip in self.project.clips.iter().filter(|c| c.track == row.track) {
                let (xa, xb) = (view.x(clip.start), view.x(clip.end()));
                if xb < content.left() || xa > content.right() {
                    continue;
                }
                let r = Rect::from_min_max(pos2(xa + 0.5, row.y0 + 2.0), pos2(xb.max(xa + 2.0) - 0.5, row.y1 - 2.0));
                let selected = self.selected.contains(&clip.id);
                let is_video = row.kind == TrackKind::Video;
                let mut color = if is_video { theme::VIDEO } else { theme::AUDIO };
                if clip.title.is_some() {
                    color = theme::TITLE;
                }
                if muted {
                    color = Color32::from_rgb(92, 98, 116);
                }
                lanes.rect_filled(r, 7.0, theme::mix(theme::PANEL, color, 0.24));
                let inner = lanes.with_clip_rect(r.intersect(lanes.clip_rect()));
                let label_h = 17.0;
                let body = Rect::from_min_max(pos2(r.left(), r.top() + label_h), r.max);

                if is_video {
                    if let Some(t) = self.thumbs.get(&clip.asset).filter(|_| r.width() > 30.0) {
                        let size = t.size_vec2();
                        let h = body.height() - 6.0;
                        let w = h * size.x / size.y;
                        // Keep the thumbnail in view while the clip start is scrolled off-screen.
                        let left = body.left().max(content.left()).min(body.right() - w).max(body.left());
                        let img = Rect::from_min_size(pos2(left + 3.0, body.top() + 3.0), vec2(w, h));
                        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        inner.add(egui::epaint::RectShape::filled(img, 4.0, Color32::WHITE).with_texture(t.id(), uv));
                    }
                } else if let Some(data) = self.audio_data.get(&clip.asset) {
                    let mid = body.center().y;
                    let amp = body.height() * 0.44;
                    // Source position, in samples, under a pixel. It follows reverse and speed ramps.
                    let spf = AUDIO_RATE as f32 / self.project.fps as f32;
                    let table = (clip.reverse || clip.has_ramp()).then(|| clip.offsets(0, clip.len));
                    let span = table.as_ref().and_then(|t| t.last().copied()).unwrap_or(0.0) as f32;
                    let pos_at = |x: f32| -> f32 {
                        let rel = ((x - xa) / view.ppf).max(0.0);
                        let off = match &table {
                            Some(t) => {
                                let i = (rel as usize).min(t.len() - 1);
                                let j = (i + 1).min(t.len() - 1);
                                t[i] as f32 + (t[j] - t[i]) as f32 * (rel - i as f32)
                            }
                            None => rel * clip.speed,
                        };
                        (clip.src_in as f32 + if clip.reverse { span - off } else { off }) * spf
                    };
                    let wave = theme::mix(color, Color32::WHITE, 0.2);
                    let mut x = xa.max(content.left()).floor();
                    let end = xb.min(content.right());
                    while x < end {
                        let (a, b) = (pos_at(x), pos_at(x + 1.0));
                        let i0 = ((a.min(b) / PEAK_BLOCK as f32).max(0.0) as usize).min(data.peaks.len());
                        let i1 = (((a.max(b) / PEAK_BLOCK as f32).max(0.0) as usize).max(i0 + 1)).min(data.peaks.len());
                        let stride = ((i1 - i0) / 48).max(1);
                        let peak = data.peaks[i0..i1].iter().step_by(stride).fold(0.0f32, |m, v| m.max(*v));
                        let hgt = (peak * clip.volume).min(1.0) * amp;
                        inner.line_segment([pos2(x + 0.5, mid - hgt), pos2(x + 0.5, mid + hgt + 0.5)], Stroke::new(1.0_f32, wave));
                        x += 1.0;
                    }
                }

                // Fades.
                let shade = Color32::from_black_alpha(130);
                if clip.fade_in > 0 {
                    let fx = view.x(clip.start + clip.fade_in);
                    inner.add(egui::Shape::convex_polygon(vec![body.left_top(), pos2(fx, body.top()), body.left_bottom()], shade, Stroke::NONE));
                }
                if clip.fade_out > 0 {
                    let fx = view.x(clip.end() - clip.fade_out);
                    inner.add(egui::Shape::convex_polygon(vec![pos2(fx, body.top()), body.right_top(), body.right_bottom()], shade, Stroke::NONE));
                }

                // Name strip.
                let strip = Rect::from_min_max(r.min, pos2(r.right(), r.top() + label_h));
                let top = egui::CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 };
                inner.rect_filled(strip, top, theme::mix(theme::PANEL, color, 0.6));
                if r.width() > 24.0 {
                    let name = match &clip.title {
                        Some(t) => t.text.lines().next().unwrap_or("Title"),
                        None => self.project.asset(clip.asset).map(|a| a.name.as_str()).unwrap_or("Missing media"),
                    };
                    inner.text(
                        pos2(r.left().max(content.left()) + 7.0, strip.center().y),
                        Align2::LEFT_CENTER,
                        {
                            let speed = if clip.has_ramp() {
                                "   ramp".to_string()
                            } else if clip.speed != 1.0 {
                                format!("   {:.0}%", clip.speed * 100.0)
                            } else {
                                String::new()
                            };
                            format!("{name}{speed}{}", if clip.reverse { "   reversed" } else { "" })
                        },
                        font.clone(),
                        Color32::WHITE,
                    );
                }
                if selected {
                    theme::glow_rect(&lanes, r, 7.0, ACCENT);
                } else {
                    lanes.rect_stroke(r, 7.0, Stroke::new(1.0_f32, theme::mix(theme::PANEL, color, 0.75)), StrokeKind::Inside);
                }
            }
        }

        // ---- transitions and keyframes, drawn over the clips ----
        for row in &view.rows {
            for clip in self.project.clips.iter().filter(|c| c.track == row.track) {
                if let Some((w0, len, _)) = self.project.transition_window(clip) {
                    let tr = Rect::from_min_max(pos2(view.x(w0), row.y0 + 21.0), pos2(view.x(w0 + len), row.y1 - 4.0));
                    lanes.rect_filled(tr, 4.0, Color32::from_white_alpha(40));
                    lanes.line_segment([tr.left_bottom(), tr.right_top()], Stroke::new(1.5_f32, Color32::from_white_alpha(200)));
                    lanes.rect_stroke(tr, 4.0, Stroke::new(1.0_f32, Color32::from_white_alpha(120)), StrokeKind::Inside);
                }
                let mut last = i64::MIN;
                for k in clip.keys.iter().filter(|k| k.t >= 0 && k.t <= clip.len) {
                    if k.t == last {
                        continue;
                    }
                    last = k.t;
                    let (kx, ky, d) = (view.x(clip.start + k.t), row.y1 - 10.0, 4.5);
                    lanes.add(egui::Shape::convex_polygon(
                        vec![pos2(kx, ky - d), pos2(kx + d, ky), pos2(kx, ky + d), pos2(kx - d, ky)],
                        ACCENT,
                        Stroke::new(1.0_f32, theme::BG),
                    ));
                }
            }
        }

        // ---- ruler ----
        let ruler_painter = painter.with_clip_rect(ruler);
        let mut f = first_tick;
        while view.x(f) < rect.right() {
            let x = view.x(f);
            ruler_painter.line_segment([pos2(x, ruler.bottom() - 8.0), pos2(x, ruler.bottom() - 2.0)], Stroke::new(1.0_f32, theme::TEXT_DIM));
            ruler_painter.text(pos2(x + 5.0, ruler.top() + 10.0), Align2::LEFT_CENTER, self.project.timecode(f), FontId::monospace(10.0), theme::TEXT_DIM);
            for k in 1..4 {
                let xm = view.x(f) + k as f32 * step as f32 * view.ppf / 4.0;
                ruler_painter.line_segment([pos2(xm, ruler.bottom() - 5.0), pos2(xm, ruler.bottom() - 2.0)], Stroke::new(1.0_f32, theme::LINE));
            }
            f += step;
        }

        // ---- overlays ----
        let overlay = painter.with_clip_rect(content);
        if let Some(p) = hover.filter(|p| self.tl.tool == Tool::Razor && content.contains(*p) && p.y > ruler.bottom()) {
            overlay.line_segment([pos2(p.x, ruler.bottom()), pos2(p.x, rect.bottom())], Stroke::new(1.0_f32, Color32::from_white_alpha(220)));
        }
        if let Some(p) = drop {
            theme::glow_line(&overlay, pos2(p.x, ruler.bottom()), pos2(p.x, rect.bottom()), ACCENT);
        }
        let px = view.x(self.playhead);
        theme::glow_line(&overlay, pos2(px, rect.top() + 12.0), pos2(px, rect.bottom()), theme::HOT);
        overlay.add(egui::Shape::convex_polygon(
            vec![pos2(px - 6.5, rect.top() + 3.0), pos2(px + 6.5, rect.top() + 3.0), pos2(px + 6.5, rect.top() + 11.0), pos2(px, rect.top() + 18.0), pos2(px - 6.5, rect.top() + 11.0)],
            theme::HOT,
            Stroke::NONE,
        ));

        // ---- vertical scrollbar ----
        if let (Some(first), Some(last)) = (view.rows.first(), view.rows.last()) {
            let top = rect.top() + RULER_H + GAP;
            let (total, visible) = (last.y1 - first.y0 + GAP, rect.bottom() - top);
            if total > visible + 0.5 {
                // The thumb thickens and brightens under the pointer and while it is held.
                let held = matches!(self.tl.drag, Drag::VScroll { .. });
                let over = hover.is_some_and(|p| p.x >= rect.right() - SCROLLBAR_W && p.y >= top);
                let w = if held || over { 6.0 } else { 3.0 };
                let thumb = Rect::from_min_size(
                    pos2(rect.right() - w - 2.0, top + (top - first.y0) / total * visible),
                    vec2(w, visible * visible / total),
                );
                let color = if held { ACCENT } else { theme::alpha(theme::TEXT_DIM, if over { 230 } else { 170 }) };
                painter.rect_filled(thumb, w / 2.0, color);
            }
        }
    }
}
