//! The editor window: application state, panels, shortcuts and playback.

use crate::audio::{self, AudioData, Engine};
use crate::decode::{self, PreviewRequest, PreviewResult};
use crate::export::{self, ExportHandle, ExportSettings};
use crate::gpu::{self, Compositor};
use crate::media::{self, Codec};
use crate::model::{Asset, Clip, Ease, EditMode, History, Id, Project, Prop, TitleFont, TrackKind, Transition, TransitionKind, AUDIO_RATE};
use crate::timeline::{AssetDrag, TimelineState, Tool};
use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{self, pos2, vec2, Color32, Key, Modifiers, Rect, Sense};
use eframe::egui_wgpu::RenderState;
use eframe::wgpu;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use crate::theme::{self, Icon, ACCENT};
const MOD: &str = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };
const MEDIA_EXT: &[&str] = &[
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "mxf", "mts", "m2ts", "wav", "mp3", "m4a", "aac", "flac", "ogg", "aif",
    "aiff", "png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff",
];

enum Msg {
    Imported { session: u64, asset: Asset, thumb: Option<(u32, u32, Vec<u8>)> },
    Thumb { session: u64, id: Id, thumb: Option<(u32, u32, Vec<u8>)> },
    Audio { session: u64, id: Id, data: Option<AudioData> },
    Error(String),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    New,
    Open,
    Save,
    SaveAs,
    Import,
    Export,
    Undo,
    Redo,
    PlayPause,
    Stop,
    Forward,
    Reverse,
    Step(i64),
    Home,
    End,
    PrevEdit,
    NextEdit,
    Split,
    Delete,
    RippleDelete,
    SelectAll,
    ZoomIn,
    ZoomOut,
    ZoomFit,
    AddTrack(TrackKind),
    AddTitle,
    /// Source viewer: mark the in point (false) or out point (true) at the current frame.
    Mark(bool),
    ClearMarks,
    /// Put the marked range of the clip in the source viewer on the timeline at the playhead.
    AddSource,
    /// Cut the marked range in at the playhead, pushing later clips along or replacing what is there.
    SourceEdit(EditMode),
    ShowTimeline,
    /// Make the source (true) or program monitor the one the transport drives.
    Focus(bool),
}

/// One of the two viewers: its own compositor, picture and preview decoder.
struct Monitor {
    comp: Compositor,
    tex: egui::TextureId,
    tx: Sender<PreviewRequest>,
    rx: Receiver<PreviewResult>,
    last_req: Option<(i64, u64, u32, u32, bool, Id)>,
    last: Option<PreviewResult>,
}

impl Monitor {
    fn new(rs: &RenderState, ctx: &egui::Context, w: u32, h: u32) -> Self {
        let comp = Compositor::new(rs.device.clone(), rs.queue.clone(), w, h);
        let tex = rs.renderer.write().register_native_texture(&rs.device, &comp.view, wgpu::FilterMode::Linear);
        let (tx, rx) = decode::spawn_preview(ctx.clone());
        Self { comp, tex, tx, rx, last_req: None, last: None }
    }

    fn composite(&mut self) {
        let (w, h) = self.comp.size;
        let layers: Vec<_> = match &self.last {
            Some(res) => res.layers.iter().map(|(l, f)| gpu::draw_layer(w, h, l, res.frame, f.clone())).collect(),
            None => vec![],
        };
        self.comp.render(&layers);
    }

    fn receive(&mut self) {
        let mut newest = None;
        while let Ok(r) = self.rx.try_recv() {
            newest = Some(r);
        }
        if let Some(r) = newest {
            self.last = Some(r);
            self.composite();
        }
    }

    fn resize(&mut self, rs: &RenderState, w: u32, h: u32) {
        if self.comp.resize(w, h) {
            rs.renderer.write().update_egui_texture_from_wgpu_texture(&rs.device, &self.comp.view, wgpu::FilterMode::Linear, self.tex);
            self.composite();
        }
    }

    fn clear(&mut self) {
        self.last_req = None;
        if self.last.take().is_some() {
            self.composite();
        }
    }

    fn request(&mut self, project: Arc<Project>, frame: i64, rev: u64, bound: (u32, u32), playing: bool, mode: Id) {
        let key = (frame, rev, bound.0, bound.1, playing, mode);
        if self.last_req != Some(key) {
            self.last_req = Some(key);
            let _ = self.tx.send(PreviewRequest { project, frame, playing, bound });
        }
    }
}

/// A media bin clip opened in the viewer, to look through it and mark the part to use.
struct Source {
    asset: Id,
    /// A project of just this asset, so the usual preview and audio paths can play it.
    project: Arc<Project>,
    pos: i64,
    rev: u64,
}

struct ExportUi {
    open: bool,
    codec: Codec,
    /// Output height; 0 means the project resolution.
    height: u32,
    bitrate: u32,
    use_hw: bool,
    job: Option<ExportHandle>,
    message: Option<String>,
}

pub struct App {
    ctx: egui::Context,
    pub(crate) project: Project,
    pub(crate) history: History,
    rev: u64,
    snapshot: Arc<Project>,
    snapshot_rev: u64,
    path: Option<PathBuf>,
    dirty: bool,
    title: String,
    session: u64,

    pub(crate) selected: BTreeSet<Id>,
    pub(crate) playhead: i64,
    pub(crate) playing: bool,
    rate: f64,
    last_tick: Instant,

    rs: RenderState,
    program: Monitor,
    source_mon: Monitor,
    preview_scale: f32,
    viewer_drag: Option<Id>,
    /// The bin clip last opened in the viewer, and whether the viewer is showing it.
    source: Option<Source>,
    in_source: bool,
    /// What a drag on the source scrub bar moves: 0 the position, 1 the in point, 2 the out point.
    source_drag: u8,

    audio: Engine,
    pub(crate) audio_data: HashMap<Id, Arc<AudioData>>,
    audio_rev: (u64, Id),
    pending_audio: usize,
    pub(crate) thumbs: HashMap<Id, egui::TextureHandle>,
    msg_tx: Sender<Msg>,
    msg_rx: Receiver<Msg>,

    pub(crate) tl: TimelineState,
    pub(crate) pending: Vec<Action>,
    inspector_editing: bool,
    export: ExportUi,
    status: String,
    /// Debug aid: ROUGHCUT_SCREENSHOT=<file.png> saves a picture of the window after 3 s and quits.
    shot: Option<(PathBuf, Instant)>,
}

pub fn run(open: Option<PathBuf>) -> i32 {
    crate::open_files::install();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RoughCut")
            // The icon for the window, taskbar and Dock when the app is not run from a bundle.
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-256.png")).unwrap_or_default())
            .with_inner_size([1500.0, 940.0])
            .with_min_inner_size([960.0, 620.0])
            // The header is drawn into the title bar.
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    match eframe::run_native("RoughCut", options, Box::new(|cc| Ok(Box::new(App::new(cc, open))))) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("RoughCut could not start: {e}");
            1
        }
    }
}

fn confirm(title: &str, text: &str) -> bool {
    rfd::MessageDialog::new()
        .set_title(title)
        .set_description(text)
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes
}

/// The keyframe diamond beside a control: filled on a keyframe; click to add or remove one at the playhead.
fn key_toggle(ui: &mut egui::Ui, c: &mut Clip, frame: i64, prop: Prop, v: f32) {
    let rel = frame - c.start;
    let (rect, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
    let on_key = c.key_at(prop, rel);
    let color = if c.has_keys(prop) { ACCENT } else { theme::TEXT_DIM };
    let (m, r) = (rect.center(), 5.0);
    let pts = vec![pos2(m.x, m.y - r), pos2(m.x + r, m.y), pos2(m.x, m.y + r), pos2(m.x - r, m.y)];
    if on_key {
        ui.painter().add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
    } else {
        ui.painter().add(egui::Shape::closed_line(pts, egui::Stroke::new(1.5_f32, color)));
    }
    if resp.on_hover_text("Add or remove a keyframe at the playhead").clicked() {
        if on_key {
            c.remove_key(prop, rel);
            if !c.has_keys(prop) {
                c.set_base(prop, v);
            }
        } else {
            c.set_key(prop, rel, v);
        }
    }
}

/// An inspector row for an animatable property: the control plus a keyframe toggle.
fn anim_row(
    ui: &mut egui::Ui,
    c: &mut Clip,
    frame: i64,
    label: &str,
    prop: Prop,
    widget: impl FnOnce(&mut egui::Ui, &mut f32) -> egui::Response,
) {
    ui.label(label);
    ui.horizontal(|ui| {
        let mut v = c.value(prop, frame);
        if widget(ui, &mut v).changed() {
            c.set_value(prop, frame, v);
        }
        key_toggle(ui, c, frame, prop, v);
    });
    ui.end_row();
}

fn even(v: f32) -> u32 {
    (((v / 2.0).round() as u32) * 2).max(2)
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, open: Option<PathBuf>) -> Self {
        let ctx = cc.egui_ctx.clone();
        crate::open_files::set_waker(ctx.clone());
        theme::apply(&ctx);

        let rs = cc.wgpu_render_state.clone().expect("RoughCut needs a GPU (Metal, DX12 or Vulkan)");
        let project = Project::default();
        let preview_scale = 0.5;
        let (w, h) = (even(project.width as f32 * preview_scale), even(project.height as f32 * preview_scale));
        let program = Monitor::new(&rs, &ctx, w, h);
        let source_mon = Monitor::new(&rs, &ctx, w, h);
        let (msg_tx, msg_rx) = unbounded();
        media::caps_ready();

        let mut app = Self {
            ctx,
            snapshot: Arc::new(project.clone()),
            project,
            history: History::default(),
            rev: 1,
            snapshot_rev: 1,
            path: None,
            dirty: false,
            title: String::new(),
            session: 0,
            selected: BTreeSet::new(),
            playhead: 0,
            playing: false,
            rate: 1.0,
            last_tick: Instant::now(),
            rs,
            program,
            source_mon,
            preview_scale,
            viewer_drag: None,
            source: None,
            in_source: false,
            source_drag: 0,
            audio: Engine::new(),
            audio_data: HashMap::new(),
            audio_rev: (0, 0),
            pending_audio: 0,
            thumbs: HashMap::new(),
            msg_tx,
            msg_rx,
            tl: TimelineState::default(),
            pending: vec![],
            inspector_editing: false,
            export: ExportUi { open: false, codec: Codec::H264, height: 0, bitrate: 20, use_hw: true, job: None, message: None },
            status: "Import media to get started (drag files in, or File > Import Media).".into(),
            shot: std::env::var_os("ROUGHCUT_SCREENSHOT").map(|p| (p.into(), Instant::now())),
        };
        if let Some(p) = open {
            app.open_project(p);
        }
        if app.shot.is_some() {
            app.seek(60);
            let top = app.project.render_layers(60).last().map(|l| l.clip.id);
            if let Some(id) = top {
                app.select_group(id);
            }
            if std::env::var_os("ROUGHCUT_SCROLL").is_some() {
                app.tl.vscroll = f32::MAX;
            }
            if std::env::var_os("ROUGHCUT_SOURCE").is_some() {
                if let Some(id) = app.project.assets.iter().find(|a| a.has_video && !a.is_image).map(|a| a.id) {
                    app.project.set_mark(id, false, 45);
                    app.project.set_mark(id, true, 110);
                    app.open_source(id);
                    app.seek_view(70);
                    match std::env::var("ROUGHCUT_SOURCE").as_deref() {
                        Ok("insert") => app.act(Action::SourceEdit(EditMode::Insert)),
                        Ok("overwrite") => app.act(Action::SourceEdit(EditMode::Overwrite)),
                        _ => {}
                    }
                }
            }
            if std::env::var_os("ROUGHCUT_AUTOPLAY").is_some() {
                app.seek(0);
                app.set_playing(true);
            }
        }
        app
    }

    // ---- editing helpers -------------------------------------------------

    /// Mark the project as changed (re-render preview, rebuild audio mix).
    pub(crate) fn touch(&mut self) {
        self.rev += 1;
        self.dirty = true;
    }

    /// Record an undo point, then mark the project changed.
    pub(crate) fn begin_edit(&mut self) {
        self.history.push(&self.project);
        self.touch();
    }

    fn kind_of(&self, clip: Id) -> Option<TrackKind> {
        self.project.clip(clip).and_then(|c| self.project.track(c.track)).map(|t| t.kind)
    }

    pub(crate) fn select_group(&mut self, id: Id) {
        self.selected.extend(self.project.group(id));
    }

    fn restore(&mut self, undo: bool) {
        // Imported media is not part of undo history; only the edit is.
        let assets = self.project.assets.clone();
        let marks = self.project.marks.clone();
        let next = self.project.next_id;
        let changed =
            if undo { self.history.undo(&mut self.project) } else { self.history.redo(&mut self.project) };
        if changed {
            self.project.assets = assets;
            self.project.marks = marks;
            self.project.next_id = self.project.next_id.max(next);
            self.touch();
        }
    }

    // ---- media ------------------------------------------------------------

    fn import(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            if path.extension().is_some_and(|e| e == "roughcut") {
                if !self.dirty || confirm("Open project", "Discard unsaved changes?") {
                    self.open_project(path);
                }
                continue;
            }
            if self.project.assets.iter().any(|a| a.path == path) {
                continue;
            }
            let (tx, ctx, session) = (self.msg_tx.clone(), self.ctx.clone(), self.session);
            std::thread::spawn(move || {
                let msg = match media::probe(&path) {
                    Ok(asset) => {
                        let thumb = media::thumbnail(&asset);
                        Msg::Imported { session, asset, thumb }
                    }
                    Err(e) => Msg::Error(e),
                };
                let _ = tx.send(msg);
                ctx.request_repaint();
            });
        }
    }

    fn load_aux(&mut self, asset: &Asset, want_thumb: bool) {
        let (tx, ctx, session, asset) = (self.msg_tx.clone(), self.ctx.clone(), self.session, asset.clone());
        if asset.has_audio {
            self.pending_audio += 1;
        }
        std::thread::spawn(move || {
            if want_thumb {
                let _ = tx.send(Msg::Thumb { session, id: asset.id, thumb: media::thumbnail(&asset) });
                ctx.request_repaint();
            }
            if asset.has_audio {
                let _ = tx.send(Msg::Audio { session, id: asset.id, data: audio::decode_audio(&asset.path) });
                ctx.request_repaint();
            }
        });
    }

    fn set_thumb(&mut self, id: Id, thumb: Option<(u32, u32, Vec<u8>)>) {
        if let Some((w, h, data)) = thumb {
            let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &data);
            self.thumbs.insert(id, self.ctx.load_texture(format!("thumb-{id}"), img, egui::TextureOptions::LINEAR));
        }
    }

    fn handle_msgs(&mut self) {
        while let Ok(msg) = self.msg_rx.try_recv() {
            match msg {
                Msg::Imported { session, mut asset, thumb } if session == self.session => {
                    if self.project.assets.iter().any(|a| a.path == asset.path) {
                        continue;
                    }
                    asset.id = self.project.new_id();
                    self.set_thumb(asset.id, thumb);
                    self.status = format!("Imported {}", asset.name);
                    self.load_aux(&asset, false);
                    self.project.assets.push(asset);
                    self.touch();
                }
                Msg::Thumb { session, id, thumb } if session == self.session => self.set_thumb(id, thumb),
                Msg::Audio { session, id, data } if session == self.session => {
                    self.pending_audio = self.pending_audio.saturating_sub(1);
                    if let Some(d) = data {
                        self.audio_data.insert(id, Arc::new(d));
                        self.audio_rev = (0, 0);
                    }
                }
                Msg::Error(e) => self.status = format!("Import failed: {e}"),
                _ => {}
            }
        }
    }

    // ---- project files ----------------------------------------------------

    fn reset_session(&mut self, project: Project, path: Option<PathBuf>) {
        self.source = None;
        self.in_source = false;
        self.set_playing(false);
        self.session += 1;
        self.project = project;
        self.path = path;
        self.history.clear();
        self.selected.clear();
        self.thumbs.clear();
        self.audio_data.clear();
        self.pending_audio = 0;
        self.audio_rev = (0, 0);
        self.playhead = 0;
        self.program.clear();
        self.source_mon.clear();
        self.touch();
        self.dirty = false;
        for asset in self.project.assets.clone() {
            self.load_aux(&asset, true);
        }
    }

    fn open_project(&mut self, path: PathBuf) {
        match Project::load(&path) {
            Ok(p) => {
                let missing = p.assets.iter().filter(|a| !a.path.exists()).count();
                self.status = if missing > 0 {
                    format!("Opened {} ({missing} media file(s) are missing)", path.display())
                } else {
                    format!("Opened {}", path.display())
                };
                self.reset_session(p, Some(path));
            }
            Err(e) => self.status = format!("Could not open project: {e}"),
        }
    }

    fn save(&mut self, save_as: bool) {
        let path = match (&self.path, save_as) {
            (Some(p), false) => Some(p.clone()),
            _ => rfd::FileDialog::new()
                .add_filter("RoughCut Project", &["roughcut"])
                .set_file_name("Untitled.roughcut")
                .save_file(),
        };
        let Some(path) = path else { return };
        match self.project.save(&path) {
            Ok(()) => {
                self.status = format!("Saved {}", path.display());
                self.path = Some(path);
                self.dirty = false;
            }
            Err(e) => self.status = format!("Save failed: {e}"),
        }
    }

    // ---- transport --------------------------------------------------------

    /// Move the timeline playhead. The viewer goes back to the timeline if it was showing a bin clip.
    pub(crate) fn seek(&mut self, frame: i64) {
        if self.in_source {
            self.show_timeline();
        }
        self.seek_view(frame);
    }

    fn src(&self) -> Option<&Source> {
        self.source.as_ref().filter(|_| self.in_source)
    }

    /// Position of whatever the viewer shows: the bin clip when one is open, else the timeline.
    fn view_pos(&self) -> i64 {
        self.src().map_or(self.playhead, |s| s.pos)
    }

    /// Where playback of the viewer's content stops.
    fn view_end(&self) -> i64 {
        match self.src() {
            Some(s) => (s.project.duration() - 1).max(0),
            None => self.project.duration(),
        }
    }

    fn put_pos(&mut self, frame: i64) {
        match self.source.as_mut().filter(|_| self.in_source) {
            Some(s) => s.pos = frame,
            None => self.playhead = frame,
        }
    }

    fn seek_view(&mut self, frame: i64) {
        let frame = if self.in_source { frame.clamp(0, self.view_end()) } else { frame.max(0) };
        self.put_pos(frame);
        self.audio.shared.lock().unwrap().pos = self.project.frame_to_sample(frame) as f64;
    }

    /// Show a bin clip in the viewer, starting at its in point.
    fn open_source(&mut self, asset: Id) {
        self.set_playing(false);
        let Some(project) = self.project.source_view(asset) else { return };
        let keep = self.source.as_ref().filter(|s| s.asset == asset).map(|s| s.pos);
        let pos = keep.unwrap_or_else(|| self.project.asset(asset).map_or(0, |a| self.project.marked(a).0));
        self.source = Some(Source { asset, project: Arc::new(project), pos, rev: self.rev });
        self.in_source = true;
        self.seek_view(pos);
        self.status = "Source: I and O mark the range. Comma inserts it at the playhead, full stop overwrites, Enter adds it in free space.".into();
    }

    /// Hand the transport to the source monitor, if it has a clip.
    fn focus_source(&mut self) {
        if !self.in_source {
            if let Some(pos) = self.source.as_ref().map(|s| s.pos) {
                self.set_playing(false);
                self.in_source = true;
                self.seek_view(pos);
            }
        }
    }

    fn focus(&mut self, source: bool) {
        if source {
            self.focus_source();
        } else {
            self.show_timeline();
        }
    }

    fn show_timeline(&mut self) {
        if self.in_source {
            self.set_playing(false);
            self.in_source = false;
            self.seek_view(self.playhead);
        }
    }

    fn set_playing(&mut self, on: bool) {
        if on && self.rate > 0.0 && self.view_pos() >= self.view_end() {
            self.put_pos(0);
        }
        self.playing = on;
        let mut sh = self.audio.shared.lock().unwrap();
        sh.pos = self.project.frame_to_sample(self.view_pos()) as f64;
        sh.rate = self.rate;
        sh.playing = on;
    }

    fn tick_playback(&mut self) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f64();
        self.last_tick = now;
        if !self.playing {
            return;
        }
        let pos = {
            let mut sh = self.audio.shared.lock().unwrap();
            if !self.audio.has_device {
                sh.pos = (sh.pos + dt * AUDIO_RATE as f64 * sh.rate).max(0.0);
            }
            sh.pos
        };
        let frame = (pos * self.project.fps / AUDIO_RATE as f64).floor() as i64;
        let end = self.view_end();
        if self.rate > 0.0 && frame >= end {
            self.put_pos(end);
            self.set_playing(false);
        } else if self.rate < 0.0 && pos <= 0.0 {
            self.put_pos(0);
            self.set_playing(false);
        } else {
            self.put_pos(frame);
        }
        self.ctx.request_repaint();
    }

    fn edit_points(&self) -> Vec<i64> {
        let mut pts: Vec<i64> = match self.src() {
            // In the source viewer the stops are the marks and the ends of the clip.
            Some(s) => {
                let (i, o) = self.project.asset(s.asset).map_or((0, 1), |a| self.project.marked(a));
                vec![i, o - 1, self.view_end()]
            }
            None => self.project.clips.iter().flat_map(|c| [c.start, c.end()]).collect(),
        };
        pts.push(0);
        pts.sort_unstable();
        pts.dedup();
        pts
    }

    // ---- actions ----------------------------------------------------------

    fn act(&mut self, action: Action) {
        match action {
            Action::New => {
                if !self.dirty || confirm("New project", "Discard unsaved changes?") {
                    self.reset_session(Project::default(), None);
                    self.status = "New project".into();
                }
            }
            Action::Open => {
                if !self.dirty || confirm("Open project", "Discard unsaved changes?") {
                    if let Some(p) = rfd::FileDialog::new().add_filter("RoughCut Project", &["roughcut"]).pick_file() {
                        self.open_project(p);
                    }
                }
            }
            Action::Save => self.save(false),
            Action::SaveAs => self.save(true),
            Action::Import => {
                if let Some(paths) = rfd::FileDialog::new().add_filter("Media", MEDIA_EXT).pick_files() {
                    self.import(paths);
                }
            }
            Action::Export => {
                self.export.open = true;
                self.export.message = None;
            }
            Action::Undo => self.restore(true),
            Action::Redo => self.restore(false),
            Action::PlayPause => {
                self.rate = 1.0;
                self.set_playing(!self.playing);
            }
            Action::Stop => self.set_playing(false),
            Action::Forward => {
                self.rate = if self.playing && self.rate > 0.0 { (self.rate * 2.0).min(8.0) } else { 1.0 };
                self.set_playing(true);
            }
            Action::Reverse => {
                self.rate = if self.playing && self.rate < 0.0 { (self.rate * 2.0).max(-8.0) } else { -1.0 };
                self.set_playing(true);
            }
            Action::Step(n) => {
                self.set_playing(false);
                self.seek_view(self.view_pos() + n);
            }
            Action::Home => self.seek_view(0),
            Action::End => self.seek_view(self.view_end()),
            Action::PrevEdit => {
                let at = self.view_pos();
                let t = self.edit_points().into_iter().rev().find(|p| *p < at).unwrap_or(0);
                self.seek_view(t);
            }
            Action::NextEdit => {
                let at = self.view_pos();
                if let Some(t) = self.edit_points().into_iter().find(|p| *p > at) {
                    self.seek_view(t);
                }
            }
            Action::Split => {
                let at = self.playhead;
                let unlocked = |c: &crate::model::Clip| self.project.track(c.track).is_some_and(|t| !t.locked);
                let ids: Vec<Id> = self
                    .project
                    .clips
                    .iter()
                    .filter(|c| c.start < at && at < c.end() && unlocked(c))
                    .filter(|c| self.selected.is_empty() || self.selected.contains(&c.id))
                    .map(|c| c.id)
                    .collect();
                if !ids.is_empty() {
                    self.begin_edit();
                    self.project.split(&ids, at);
                }
            }
            Action::Delete | Action::RippleDelete => {
                if !self.selected.is_empty() {
                    let ids: Vec<Id> = self.selected.iter().copied().collect();
                    self.begin_edit();
                    if action == Action::Delete {
                        self.project.remove(&ids);
                    } else {
                        self.project.ripple_delete(&ids);
                    }
                    self.selected.clear();
                }
            }
            Action::SelectAll => self.selected = self.project.clips.iter().map(|c| c.id).collect(),
            Action::ZoomIn => self.tl.zoom_by(1.4),
            Action::ZoomOut => self.tl.zoom_by(1.0 / 1.4),
            Action::ZoomFit => self.tl.fit = true,
            Action::AddTrack(kind) => {
                self.begin_edit();
                self.project.add_track(kind);
            }
            Action::AddTitle => {
                self.begin_edit();
                let id = self.project.add_title(self.playhead);
                self.selected = [id].into_iter().collect();
            }
            Action::Mark(out) => match self.source.as_ref().map(|s| (s.asset, s.pos)) {
                Some((asset, pos)) => {
                    self.project.set_mark(asset, out, pos);
                    self.touch();
                }
                None => self.status = "Click a clip in the project bin to open it in the source monitor, then mark it.".into(),
            },
            Action::ClearMarks => {
                if let Some(asset) = self.source.as_ref().map(|s| s.asset) {
                    self.project.marks.remove(&asset);
                    self.touch();
                }
            }
            Action::AddSource => {
                if let Some(asset) = self.source.as_ref().map(|s| s.asset) {
                    self.begin_edit();
                    let ids = self.project.insert_asset(asset, self.playhead, None);
                    // Move on to the end of the new clip, so the next one lands right after it.
                    if let Some(c) = ids.first().and_then(|id| self.project.clip(*id)) {
                        self.playhead = c.end();
                        self.status = format!("Added {} to the timeline at {}.", self.project.timecode(c.len), self.project.timecode(c.start));
                    }
                    self.selected = ids.into_iter().collect();
                }
            }
            Action::SourceEdit(mode) => {
                if let Some(asset) = self.source.as_ref().map(|s| s.asset) {
                    self.begin_edit();
                    let ids = self.project.edit_asset(asset, self.playhead, mode);
                    match ids.first().and_then(|id| self.project.clip(*id)) {
                        Some(c) => {
                            let verb = if mode == EditMode::Insert { "Inserted" } else { "Overwrote with" };
                            self.status = format!("{verb} {} at {}.", self.project.timecode(c.len), self.project.timecode(c.start));
                            self.playhead = c.end();
                        }
                        None => self.status = "No track to put the clip on: patch a track with its V or A button, or unlock one.".into(),
                    }
                    self.selected = ids.into_iter().collect();
                }
            }
            Action::ShowTimeline => self.show_timeline(),
            Action::Focus(source) => self.focus(source),
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }
        let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let table: &[(Modifiers, Key, Action)] = &[
            (cmd_shift, Key::Z, Action::Redo),
            (cmd_shift, Key::S, Action::SaveAs),
            (Modifiers::COMMAND, Key::Z, Action::Undo),
            (Modifiers::COMMAND, Key::Y, Action::Redo),
            (Modifiers::COMMAND, Key::S, Action::Save),
            (Modifiers::COMMAND, Key::O, Action::Open),
            (Modifiers::COMMAND, Key::N, Action::New),
            (Modifiers::COMMAND, Key::I, Action::Import),
            (Modifiers::COMMAND, Key::E, Action::Export),
            (Modifiers::COMMAND, Key::A, Action::SelectAll),
            (Modifiers::COMMAND, Key::B, Action::Split),
            (Modifiers::COMMAND, Key::K, Action::Split),
            (Modifiers::NONE, Key::Backslash, Action::ZoomFit),
            (Modifiers::SHIFT, Key::Delete, Action::RippleDelete),
            (Modifiers::SHIFT, Key::Backspace, Action::RippleDelete),
            (Modifiers::SHIFT, Key::ArrowLeft, Action::Step(-10)),
            (Modifiers::SHIFT, Key::ArrowRight, Action::Step(10)),
            (Modifiers::SHIFT, Key::Z, Action::ZoomFit),
            (Modifiers::NONE, Key::Delete, Action::Delete),
            (Modifiers::NONE, Key::Backspace, Action::Delete),
            (Modifiers::NONE, Key::Space, Action::PlayPause),
            (Modifiers::NONE, Key::K, Action::Stop),
            (Modifiers::NONE, Key::L, Action::Forward),
            (Modifiers::NONE, Key::J, Action::Reverse),
            (Modifiers::NONE, Key::S, Action::Split),
            (Modifiers::NONE, Key::T, Action::AddTitle),
            (Modifiers::NONE, Key::I, Action::Mark(false)),
            (Modifiers::NONE, Key::O, Action::Mark(true)),
            (Modifiers::NONE, Key::ArrowLeft, Action::Step(-1)),
            (Modifiers::NONE, Key::ArrowRight, Action::Step(1)),
            (Modifiers::NONE, Key::ArrowUp, Action::PrevEdit),
            (Modifiers::NONE, Key::ArrowDown, Action::NextEdit),
            (Modifiers::NONE, Key::Home, Action::Home),
            (Modifiers::NONE, Key::End, Action::End),
            (Modifiers::NONE, Key::Equals, Action::ZoomIn),
            (Modifiers::NONE, Key::Minus, Action::ZoomOut),
        ];
        ctx.input_mut(|i| {
            for (m, k, a) in table {
                if i.consume_key(*m, *k) {
                    self.pending.push(*a);
                }
            }
            if self.source.is_some() {
                if i.consume_key(Modifiers::NONE, Key::Enter) {
                    self.pending.push(Action::AddSource);
                }
                if i.consume_key(Modifiers::NONE, Key::Comma) {
                    self.pending.push(Action::SourceEdit(EditMode::Insert));
                }
                if i.consume_key(Modifiers::NONE, Key::Period) {
                    self.pending.push(Action::SourceEdit(EditMode::Overwrite));
                }
            }
            if self.in_source && i.consume_key(Modifiers::NONE, Key::Escape) {
                self.pending.push(Action::ShowTimeline);
            }
            if i.consume_key(Modifiers::NONE, Key::V) {
                self.tl.tool = Tool::Select;
            }
            if i.consume_key(Modifiers::NONE, Key::C) {
                self.tl.tool = Tool::Razor;
            }
        });
    }

    // ---- preview ----------------------------------------------------------

    /// Push the current state to the preview decoder and the audio engine.
    fn sync(&mut self) {
        let w = even(self.project.width as f32 * self.preview_scale);
        let h = even(self.project.height as f32 * self.preview_scale);
        self.program.resize(&self.rs, w, h);
        self.source_mon.resize(&self.rs, w, h);
        if self.snapshot_rev != self.rev {
            self.snapshot = Arc::new(self.project.clone());
            self.snapshot_rev = self.rev;
        }
        // The bin clip in the viewer follows project changes (size, frame rate), or goes with its asset.
        if let Some(src) = self.source.as_mut().filter(|s| s.rev != self.rev) {
            match self.project.source_view(src.asset) {
                Some(p) => {
                    src.pos = src.pos.clamp(0, (p.duration() - 1).max(0));
                    src.project = Arc::new(p);
                    src.rev = self.rev;
                }
                None => {
                    self.source = None;
                    if self.in_source {
                        self.playing = false;
                        self.audio.shared.lock().unwrap().playing = false;
                    }
                    self.in_source = false;
                }
            }
        }
        // Sound follows the monitor the transport drives.
        let (mix, mode) = match self.src() {
            Some(s) => (s.project.clone(), s.asset),
            None => (self.snapshot.clone(), 0),
        };
        if self.audio_rev != (self.rev, mode) {
            self.audio.shared.lock().unwrap().clips = audio::build_mix(&mix, &self.audio_data);
            self.audio_rev = (self.rev, mode);
        }
        let rolling = self.playing && self.rate > 0.0;
        self.program.request(self.snapshot.clone(), self.playhead, self.rev, (w, h), rolling && !self.in_source, 0);
        match &self.source {
            Some(s) => self.source_mon.request(s.project.clone(), s.pos, self.rev, (w, h), rolling && self.in_source, s.asset),
            None => self.source_mon.clear(),
        }
    }

    // ---- panels -----------------------------------------------------------

    fn item(&mut self, ui: &mut egui::Ui, label: &str, shortcut: &str, action: Action) {
        if ui.add(egui::Button::new(label).shortcut_text(shortcut)).clicked() {
            self.pending.push(action);
            ui.close_menu();
        }
    }

    /// The top strip: brand, menus, project name and the main actions. It is also the title bar.
    fn header(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        if cfg!(target_os = "macos") {
            let bar = ui.interact(rect, ui.id().with("titlebar"), Sense::click_and_drag());
            if bar.drag_started() {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            if bar.double_clicked() {
                let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
            }
        }
        let name = self.path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned());
        let name = name.unwrap_or_else(|| "Untitled".into());
        let drawn = ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, name, egui::FontId::proportional(13.0), theme::TEXT_DIM);
        if self.dirty {
            ui.painter().circle_filled(pos2(drawn.right() + 9.0, drawn.center().y), 3.0, theme::HOT);
        }
        egui::menu::bar(ui, |ui| {
            // Room for the window buttons, which sit on top of the header on macOS.
            ui.add_space(if cfg!(target_os = "macos") { 74.0 } else { 6.0 });
            let (mark, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
            theme::paint_icon(ui.painter(), mark.center(), 6.0, Icon::Play, ACCENT);
            ui.label(egui::RichText::new("ROUGHCUT").size(12.0).color(theme::TEXT).extra_letter_spacing(2.6));
            ui.add_space(10.0);
            ui.menu_button("File", |ui| {
                self.item(ui, "New Project", &format!("{MOD}N"), Action::New);
                self.item(ui, "Open Project…", &format!("{MOD}O"), Action::Open);
                self.item(ui, "Save", &format!("{MOD}S"), Action::Save);
                self.item(ui, "Save As…", &format!("Shift+{MOD}S"), Action::SaveAs);
                ui.separator();
                self.item(ui, "Import Media…", &format!("{MOD}I"), Action::Import);
                self.item(ui, "Export…", &format!("{MOD}E"), Action::Export);
            });
            ui.menu_button("Edit", |ui| {
                self.item(ui, "Undo", &format!("{MOD}Z"), Action::Undo);
                self.item(ui, "Redo", &format!("Shift+{MOD}Z"), Action::Redo);
                ui.separator();
                self.item(ui, "Split at Playhead", "S", Action::Split);
                self.item(ui, "Delete", "Del", Action::Delete);
                self.item(ui, "Ripple Delete", "Shift+Del", Action::RippleDelete);
                self.item(ui, "Select All", &format!("{MOD}A"), Action::SelectAll);
            });
            ui.menu_button("Timeline", |ui| {
                self.item(ui, "Add Video Track", "", Action::AddTrack(TrackKind::Video));
                self.item(ui, "Add Audio Track", "", Action::AddTrack(TrackKind::Audio));
                self.item(ui, "Add Title at Playhead", "T", Action::AddTitle);
                ui.separator();
                self.item(ui, "Zoom In", "=", Action::ZoomIn);
                self.item(ui, "Zoom Out", "-", Action::ZoomOut);
                self.item(ui, "Zoom to Fit", "Shift+Z", Action::ZoomFit);
                ui.separator();
                self.item(ui, "Previous Edit", "Up", Action::PrevEdit);
                self.item(ui, "Next Edit", "Down", Action::NextEdit);
            });
            ui.menu_button("Playback", |ui| {
                self.item(ui, "Play / Pause", "Space", Action::PlayPause);
                self.item(ui, "Shuttle Reverse", "J", Action::Reverse);
                self.item(ui, "Stop", "K", Action::Stop);
                self.item(ui, "Shuttle Forward", "L", Action::Forward);
                self.item(ui, "Step Back", "Left", Action::Step(-1));
                self.item(ui, "Step Forward", "Right", Action::Step(1));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(4.0);
                if theme::accent_button(ui, "Export").on_hover_text(format!("Export the timeline ({MOD}E)")).clicked() {
                    self.pending.push(Action::Export);
                }
                if ui.add(egui::Button::new("Import").corner_radius(99).min_size(vec2(72.0, 26.0))).clicked() {
                    self.pending.push(Action::Import);
                }
            });
        });
    }

    fn media_bin(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(theme::caps("PROJECT"));
            if !self.project.assets.is_empty() {
                ui.label(egui::RichText::new(self.project.assets.len().to_string()).size(10.0).color(ACCENT));
            }
        });
        ui.add_space(6.0);
        if self.project.assets.is_empty() {
            let (zone, _) = ui.allocate_exact_size(vec2(ui.available_width(), 170.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(zone, 12.0, theme::WELL);
            p.rect_stroke(zone, 12.0, egui::Stroke::new(1.0_f32, theme::LINE), egui::StrokeKind::Inside);
            let c = zone.center() - vec2(0.0, 26.0);
            p.circle_filled(c, 20.0, theme::alpha(ACCENT, 26));
            p.circle_stroke(c, 20.0, egui::Stroke::new(1.5_f32, ACCENT));
            p.line_segment([c - vec2(7.0, 0.0), c + vec2(7.0, 0.0)], egui::Stroke::new(2.0_f32, ACCENT));
            p.line_segment([c - vec2(0.0, 7.0), c + vec2(0.0, 7.0)], egui::Stroke::new(2.0_f32, ACCENT));
            p.text(c + vec2(0.0, 44.0), egui::Align2::CENTER_CENTER, "Drop media here", egui::FontId::proportional(13.0), theme::TEXT);
            p.text(c + vec2(0.0, 63.0), egui::Align2::CENTER_CENTER, "Video, audio or images", egui::FontId::proportional(11.0), theme::TEXT_DIM);
            return;
        }
        let mut add: Option<Id> = None;
        let mut open: Option<Id> = None;
        let mut remove: Option<Id> = None;
        let viewing = self.source.as_ref().map(|s| s.asset);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for asset in &self.project.assets {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click_and_drag());
                if viewing == Some(asset.id) {
                    ui.painter().rect_filled(rect, 10.0, theme::alpha(ACCENT, 22));
                    ui.painter().rect_stroke(rect, 10.0, egui::Stroke::new(1.0_f32, theme::alpha(ACCENT, 120)), egui::StrokeKind::Inside);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 10.0, theme::RAISED);
                }
                let thumb = Rect::from_min_size(rect.min + vec2(6.0, 7.0), vec2(74.0, 42.0));
                ui.painter().rect_filled(thumb, 6.0, theme::BG);
                match self.thumbs.get(&asset.id) {
                    Some(t) => {
                        let size = t.size_vec2();
                        let s = (thumb.width() / size.x).min(thumb.height() / size.y);
                        let r = Rect::from_center_size(thumb.center(), size * s);
                        egui::Image::new((t.id(), r.size())).corner_radius(5).paint_at(ui, r);
                    }
                    None => {
                        let glyph = if asset.has_video { "…" } else { "♪" };
                        ui.painter().text(thumb.center(), egui::Align2::CENTER_CENTER, glyph, egui::FontId::proportional(18.0), theme::AUDIO);
                    }
                }
                let text_clip = ui.painter().with_clip_rect(rect.shrink2(vec2(6.0, 0.0)));
                text_clip.text(
                    pos2(thumb.right() + 10.0, rect.top() + 20.0),
                    egui::Align2::LEFT_CENTER,
                    &asset.name,
                    egui::FontId::proportional(13.0),
                    theme::TEXT,
                );
                let marked = self.project.marks.contains_key(&asset.id);
                let info = if marked {
                    let (i, o) = self.project.marked(asset);
                    let secs = |f: i64| {
                        let s = (f as f64 / self.project.fps) as i64;
                        format!("{}:{:02}", s / 60, s % 60)
                    };
                    format!("Marked {} to {}", secs(i), secs(o))
                } else if asset.is_image {
                    format!("Image  {}x{}", asset.width, asset.height)
                } else if asset.has_video {
                    let s = asset.duration as i64;
                    let fps = if asset.fps.fract().abs() < 0.005 { format!("{:.0}", asset.fps) } else { format!("{:.2}", asset.fps) };
                    format!("{}:{:02}  ·  {}p  ·  {fps} fps", s / 60, s % 60, asset.height)
                } else {
                    let s = asset.duration as i64;
                    format!("{}:{:02}  Audio", s / 60, s % 60)
                };
                text_clip.text(
                    pos2(thumb.right() + 10.0, rect.top() + 37.0),
                    egui::Align2::LEFT_CENTER,
                    info,
                    egui::FontId::proportional(11.0),
                    if marked { ACCENT } else { theme::TEXT_DIM },
                );
                resp.dnd_set_drag_payload(AssetDrag(asset.id));
                if resp.clicked() || resp.double_clicked() {
                    open = Some(asset.id);
                }
                let resp = resp.on_hover_text("Click to open in the source monitor. Drag to the timeline to add it.");
                resp.context_menu(|ui| {
                    if ui.button("Open in Source Monitor").clicked() {
                        open = Some(asset.id);
                        ui.close_menu();
                    }
                    if ui.button("Add to Timeline at Playhead").clicked() {
                        add = Some(asset.id);
                        ui.close_menu();
                    }
                    if ui.button("Remove from Project").clicked() {
                        remove = Some(asset.id);
                        ui.close_menu();
                    }
                });
            }
        });
        if let Some(id) = open {
            self.open_source(id);
        }
        if let Some(id) = add {
            self.begin_edit();
            let ids = self.project.insert_asset(id, self.playhead, None);
            self.selected = ids.into_iter().collect();
        }
        if let Some(id) = remove {
            // Clips of a removed asset cannot come back, so history starts over.
            self.project.clips.retain(|c| c.asset != id);
            self.project.assets.retain(|a| a.id != id);
            self.project.marks.remove(&id);
            self.history.clear();
            self.thumbs.remove(&id);
            self.audio_data.remove(&id);
            self.touch();
        }
    }

    /// The source monitor (a bin clip, for marking) or the program monitor (the timeline).
    fn monitor(&mut self, ui: &mut egui::Ui, source: bool) {
        let avail = ui.available_rect_before_wrap();
        let focused = self.in_source == source;
        let loaded = !source || self.source.is_some();
        let bar = Rect::from_min_max(pos2(avail.left(), (avail.bottom() - 58.0).max(avail.top() + 40.0)), avail.max);
        let head = Rect::from_min_max(avail.min, pos2(avail.right(), avail.top() + 34.0));
        // The source monitor has a strip above its transport for scrubbing and marking.
        let strip_h = if source && loaded { 62.0 } else { 0.0 };
        let strip = Rect::from_min_max(pos2(avail.left(), (bar.top() - strip_h).max(head.bottom())), pos2(avail.right(), bar.top()));
        let rect = Rect::from_min_max(pos2(avail.left(), head.bottom()), pos2(avail.right(), strip.top()));
        self.monitor_title(ui, head, source, focused);
        if strip_h > 0.0 {
            self.source_strip(ui, strip);
        }
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        if resp.clicked() || resp.drag_started() {
            self.focus(source);
        }
        let aspect = self.project.width as f32 / self.project.height as f32;
        let inner = rect.shrink2(vec2(14.0, 8.0));
        let mut size = vec2(inner.width(), inner.width() / aspect);
        if size.y > inner.height() {
            size = vec2(inner.height() * aspect, inner.height());
        }
        let img = Rect::from_center_size(inner.center(), size);
        if loaded {
            let glow = egui::epaint::Shadow { offset: [0, 12], blur: 48, spread: 0, color: Color32::from_black_alpha(190) };
            ui.painter().add(glow.as_shape(img, 2));
            let tex = if source { self.source_mon.tex } else { self.program.tex };
            ui.painter().image(tex, img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            ui.painter().rect_stroke(img, 2.0, egui::Stroke::new(1.0_f32, theme::LINE), egui::StrokeKind::Outside);
        } else {
            let p = ui.painter();
            p.rect_stroke(img, 8.0, egui::Stroke::new(1.0_f32, theme::LINE), egui::StrokeKind::Inside);
            p.text(img.center() - vec2(0.0, 9.0), egui::Align2::CENTER_CENTER, "No clip open", egui::FontId::proportional(13.0), theme::TEXT);
            p.text(
                img.center() + vec2(0.0, 11.0),
                egui::Align2::CENTER_CENTER,
                "Click a clip in the project bin to view and mark it",
                egui::FontId::proportional(11.0),
                theme::TEXT_DIM,
            );
        }

        // Drag in the program monitor to reposition the selected video clip.
        if !source {
            if resp.drag_started() {
                let at = self.playhead;
                self.viewer_drag = self
                    .selected
                    .iter()
                    .copied()
                    .find(|id| self.kind_of(*id) == Some(TrackKind::Video) && self.project.clip(*id).is_some_and(|c| c.start <= at && at < c.end()));
                if self.viewer_drag.is_some() {
                    self.begin_edit();
                }
            }
            if resp.dragged() {
                let d = resp.drag_delta();
                let at = self.playhead;
                if let Some(c) = self.viewer_drag.and_then(|id| self.project.clip_mut(id)) {
                    // Writes keyframes when the position is animated.
                    c.set_value(Prop::PosX, at, c.value(Prop::PosX, at) + d.x / img.width());
                    c.set_value(Prop::PosY, at, c.value(Prop::PosY, at) + d.y / img.height());
                    self.touch();
                }
            }
            if resp.drag_stopped() {
                self.viewer_drag = None;
            }
        }

        // ---- transport ----
        ui.allocate_rect(bar, Sense::hover());
        ui.painter().line_segment([bar.left_top(), bar.right_top()], egui::Stroke::new(1.0_f32, theme::LINE));
        let side = bar.shrink2(vec2(16.0, 0.0));
        let wide = bar.width() > 600.0;
        let (pos, total) = if source {
            self.source.as_ref().map_or((0, 0), |s| (s.pos, s.project.duration()))
        } else {
            (self.playhead, self.project.duration())
        };
        let mut left = ui.new_child(egui::UiBuilder::new().max_rect(side).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let tc_color = if focused { ACCENT } else { theme::TEXT_DIM };
        left.label(egui::RichText::new(self.project.timecode(pos)).monospace().size(if wide { 21.0 } else { 16.0 }).color(tc_color));
        if wide {
            left.label(egui::RichText::new(self.project.timecode(total)).monospace().size(11.0).color(theme::TEXT_DIM));
            if focused && self.playing && self.rate != 1.0 {
                theme::chip(&mut left, &format!("{}x", self.rate), theme::HOT);
            }
        }

        let middle = Rect::from_center_size(bar.center(), vec2(200.0, bar.height()));
        let mut mid = ui.new_child(egui::UiBuilder::new().max_rect(middle).layout(egui::Layout::left_to_right(egui::Align::Center)));
        mid.spacing_mut().item_spacing.x = 4.0;
        if !loaded {
            mid.disable();
        }
        let mut press = None;
        for (icon, tip, action) in [
            (Icon::Start, "Go to start (Home)", Action::Home),
            (Icon::Rewind, "Shuttle reverse (J)", Action::Reverse),
        ] {
            if theme::icon_button(&mut mid, icon, tip).clicked() {
                press = Some(action);
            }
        }
        if theme::play_button(&mut mid, self.playing && focused).clicked() {
            press = Some(Action::PlayPause);
        }
        for (icon, tip, action) in [
            (Icon::Forward, "Shuttle forward (L)", Action::Forward),
            (Icon::End, "Go to end (End)", Action::End),
        ] {
            if theme::icon_button(&mut mid, icon, tip).clicked() {
                press = Some(action);
            }
        }
        if let Some(action) = press {
            // The buttons drive their own monitor, whichever one the keys were driving.
            self.pending.push(Action::Focus(source));
            self.pending.push(action);
        }

        if !source {
            let mut right = ui.new_child(egui::UiBuilder::new().max_rect(side).layout(egui::Layout::right_to_left(egui::Align::Center)));
            let level = self.audio.shared.lock().unwrap().level;
            theme::meter(&mut right, level);
        }
    }

    fn monitor_title(&mut self, ui: &mut egui::Ui, rect: Rect, source: bool, focused: bool) {
        let inner = rect.shrink2(vec2(14.0, 0.0));
        let mut row = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let name = self.source.as_ref().and_then(|s| self.project.asset(s.asset)).map(|a| a.name.clone());
        let text = match name {
            Some(name) if source => {
                let short: String = if name.chars().count() > 28 { name.chars().take(27).chain(['…']).collect() } else { name };
                format!("SOURCE  ·  {short}")
            }
            _ if source => "SOURCE".to_string(),
            _ => "PROGRAM".to_string(),
        };
        let color = if focused { ACCENT } else { theme::TEXT_DIM };
        let resp = row.add(egui::Button::new(egui::RichText::new(text).size(10.5).color(color)).frame(false));
        if focused {
            let y = resp.rect.bottom() + 2.0;
            theme::glow_line(ui.painter(), pos2(resp.rect.left(), y), pos2(resp.rect.right(), y), ACCENT);
        }
        if resp.on_hover_text(if source { "The clip from the project bin" } else { "The timeline (Esc)" }).clicked() {
            self.pending.push(Action::Focus(source));
        }
        if !source {
            let mut right = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::right_to_left(egui::Align::Center)));
            egui::ComboBox::from_id_salt("quality")
                .selected_text(match self.preview_scale {
                    s if s >= 1.0 => "Full",
                    s if s >= 0.5 => "1/2",
                    _ => "1/4",
                })
                .width(54.0)
                .show_ui(&mut right, |ui| {
                    ui.selectable_value(&mut self.preview_scale, 1.0, "Full");
                    ui.selectable_value(&mut self.preview_scale, 0.5, "1/2");
                    ui.selectable_value(&mut self.preview_scale, 0.25, "1/4");
                })
                .response
                .on_hover_text("Preview quality");
        }
    }

    /// Scrub bar and marking controls for the bin clip in the viewer.
    fn source_strip(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let Some((asset, pos, len)) = self.source.as_ref().map(|s| (s.asset, s.pos, s.project.duration().max(1))) else { return };
        let Some(a) = self.project.asset(asset) else { return };
        let still = a.is_image;
        let (mark_in, mark_out) = self.project.marked(a);
        ui.painter().line_segment([rect.left_top(), rect.right_top()], egui::Stroke::new(1.0_f32, theme::LINE));

        // ---- scrub bar ----
        let track = Rect::from_min_max(pos2(rect.left() + 18.0, rect.top() + 9.0), pos2(rect.right() - 18.0, rect.top() + 27.0));
        let resp = ui.allocate_rect(track.expand2(vec2(6.0, 5.0)), Sense::click_and_drag());
        let x_of = |f: i64| track.left() + track.width() * (f as f32 / len.max(1) as f32);
        let p = ui.painter();
        p.rect_filled(track, 5.0, theme::BG);
        p.rect_stroke(track, 5.0, egui::Stroke::new(1.0_f32, theme::LINE), egui::StrokeKind::Inside);
        if !still {
            let range = Rect::from_min_max(pos2(x_of(mark_in), track.top()), pos2(x_of(mark_out), track.bottom()));
            p.rect_filled(range, 3.0, theme::alpha(ACCENT, 56));
            for (x, dir) in [(range.left(), 1.0), (range.right(), -1.0)] {
                p.line_segment([pos2(x, track.top() - 2.0), pos2(x, track.bottom() + 2.0)], egui::Stroke::new(2.0_f32, ACCENT));
                for y in [track.top() - 2.0, track.bottom() + 2.0] {
                    p.line_segment([pos2(x, y), pos2(x + 5.0 * dir, y)], egui::Stroke::new(2.0_f32, ACCENT));
                }
            }
        }
        let px = x_of(pos) + track.width() / len.max(1) as f32 * 0.5;
        theme::glow_line(p, pos2(px, track.top() - 5.0), pos2(px, track.bottom() + 5.0), theme::HOT);
        if let Some(m) = resp.interact_pointer_pos() {
            let frame = (((m.x - track.left()) / track.width()) * len as f32).floor() as i64;
            self.focus_source();
            if resp.drag_started() || resp.is_pointer_button_down_on() && !resp.dragged() {
                let near = |x: f32| (m.x - x).abs() < 7.0;
                self.source_drag = match () {
                    _ if still => 0,
                    _ if near(x_of(mark_in)) && self.project.marks.contains_key(&asset) => 1,
                    _ if near(x_of(mark_out)) && self.project.marks.contains_key(&asset) => 2,
                    _ => 0,
                };
            }
            match self.source_drag {
                1 => {
                    // Dragging a mark never jumps over the other one.
                    let f = frame.clamp(0, mark_out - 1);
                    self.project.set_mark(asset, false, f);
                    self.touch();
                    self.seek_view(f);
                }
                2 => {
                    let f = (frame - 1).clamp(mark_in, len - 1);
                    self.project.set_mark(asset, true, f);
                    self.touch();
                    self.seek_view(f);
                }
                _ => {
                    self.set_playing(false);
                    self.seek_view(frame);
                }
            }
        }
        if !still && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        // ---- marks ----
        let line = Rect::from_min_max(pos2(rect.left() + 18.0, rect.top() + 32.0), pos2(rect.right() - 18.0, rect.bottom() - 2.0));
        let mut row = ui.new_child(egui::UiBuilder::new().max_rect(line).layout(egui::Layout::left_to_right(egui::Align::Center)));
        row.spacing_mut().item_spacing.x = 6.0;
        row.add_enabled_ui(!still, |row| {
            if row.button("In").on_hover_text("Start the range at this frame (I)").clicked() {
                self.pending.push(Action::Mark(false));
            }
            if row.button("Out").on_hover_text("End the range on this frame (O)").clicked() {
                self.pending.push(Action::Mark(true));
            }
            if row.add_enabled(self.project.marks.contains_key(&asset), egui::Button::new("Clear")).on_hover_text("Use the whole clip").clicked() {
                self.pending.push(Action::ClearMarks);
            }
        });
        row.add_space(6.0);
        if !still {
            let dim = |t: &str| egui::RichText::new(t).size(10.5).color(theme::TEXT_DIM);
            let tc = |f: i64, c: Color32| egui::RichText::new(self.project.timecode(f)).monospace().size(11.5).color(c);
            if rect.width() > 700.0 {
                row.label(dim("IN"));
                row.label(tc(mark_in, theme::TEXT));
                row.label(dim("OUT"));
                row.label(tc(mark_out - 1, theme::TEXT));
            }
            if rect.width() > 500.0 {
                row.label(dim("LENGTH"));
                row.label(tc(mark_out - mark_in, ACCENT));
            }
        }
        let mut right = ui.new_child(egui::UiBuilder::new().max_rect(line).layout(egui::Layout::right_to_left(egui::Align::Center)));
        right.spacing_mut().item_spacing.x = 6.0;
        if theme::accent_button(&mut right, "Add").on_hover_text("Put the marked range at the playhead, or after the last clip if that spot is taken (Enter)").clicked() {
            self.pending.push(Action::AddSource);
        }
        if right.button("Overwrite").on_hover_text("Put the marked range at the playhead on the patched tracks, replacing what is there (.)").clicked() {
            self.pending.push(Action::SourceEdit(EditMode::Overwrite));
        }
        if right.button("Insert").on_hover_text("Put the marked range at the playhead on the patched tracks, moving later clips along (,)").clicked() {
            self.pending.push(Action::SourceEdit(EditMode::Insert));
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui) {
        ui.label(theme::caps("INSPECTOR"));
        ui.add_space(6.0);
        let video = self.selected.iter().copied().find(|id| self.kind_of(*id) == Some(TrackKind::Video));
        let audio_clip = self.selected.iter().copied().find(|id| self.kind_of(*id) == Some(TrackKind::Audio));
        let fps = self.project.fps;
        let playhead = self.playhead;
        let mut jump: Option<i64> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            // Quiet labels, bright values.
            ui.visuals_mut().widgets.noninteractive.fg_stroke.color = theme::mix(theme::TEXT, theme::TEXT_DIM, 0.6);
            if video.is_none() && audio_clip.is_none() {
                self.project_settings(ui);
                return;
            }
            for (id, is_video) in video.map(|v| (v, true)).into_iter().chain(audio_clip.map(|a| (a, false))) {
                let Some(orig) = self.project.clip(id).cloned() else { continue };
                let mut c = orig.clone();
                let still = self.project.is_still(&orig);
                let heading = if c.title.is_some() {
                    "Title"
                } else if is_video {
                    "Video Clip"
                } else {
                    "Audio Clip"
                };
                let tone = if c.title.is_some() {
                    theme::TITLE
                } else if is_video {
                    theme::VIDEO
                } else {
                    theme::AUDIO
                };
                theme::chip(ui, heading, tone);
                if c.title.is_none() {
                    ui.weak(self.project.asset(c.asset).map(|a| a.name.clone()).unwrap_or_else(|| "Missing media".into()));
                }
                ui.weak(format!("In {}   Dur {}", self.project.timecode(c.start), self.project.timecode(c.len)));
                ui.add_space(4.0);

                if let Some(t) = &mut c.title {
                    ui.add(egui::TextEdit::multiline(&mut t.text).desired_rows(2).desired_width(f32::INFINITY));
                    ui.add_space(2.0);
                    egui::Grid::new(("title", id)).num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                        ui.label("Font");
                        egui::ComboBox::from_id_salt(("font", id)).selected_text(t.font.label()).show_ui(ui, |ui| {
                            for f in TitleFont::ALL {
                                ui.selectable_value(&mut t.font, f, f.label());
                            }
                        });
                        ui.end_row();
                        ui.label("Size");
                        ui.add(egui::Slider::new(&mut t.size, 0.02..=0.5));
                        ui.end_row();
                        ui.label("Colour");
                        ui.color_edit_button_srgb(&mut t.color);
                        ui.end_row();
                        ui.label("Shadow");
                        ui.checkbox(&mut t.shadow, "");
                        ui.end_row();
                        ui.label("Backdrop");
                        ui.add(egui::Slider::new(&mut t.backdrop, 0.0..=1.0));
                        ui.end_row();
                    });
                    ui.add_space(6.0);
                }

                egui::Grid::new(("clip", id)).num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                    if is_video {
                        theme::grid_section(ui, "TRANSFORM");
                        anim_row(ui, &mut c, playhead, "Position X", Prop::PosX, |ui, v| {
                            ui.add(egui::DragValue::new(v).speed(0.002).fixed_decimals(3))
                        });
                        anim_row(ui, &mut c, playhead, "Position Y", Prop::PosY, |ui, v| {
                            ui.add(egui::DragValue::new(v).speed(0.002).fixed_decimals(3))
                        });
                        anim_row(ui, &mut c, playhead, "Scale", Prop::Scale, |ui, v| {
                            ui.add(egui::Slider::new(v, 0.05..=4.0).logarithmic(true))
                        });
                        anim_row(ui, &mut c, playhead, "Rotation", Prop::Rotation, |ui, v| {
                            ui.add(egui::DragValue::new(v).speed(0.5).suffix("°").fixed_decimals(1))
                        });
                        anim_row(ui, &mut c, playhead, "Opacity", Prop::Opacity, |ui, v| ui.add(egui::Slider::new(v, 0.0..=1.0)));
                        theme::grid_section(ui, "COLOUR");
                        ui.label("Brightness");
                        ui.add(egui::Slider::new(&mut c.brightness, -0.5..=0.5));
                        ui.end_row();
                        ui.label("Contrast");
                        ui.add(egui::Slider::new(&mut c.contrast, 0.0..=2.0));
                        ui.end_row();
                        ui.label("Saturation");
                        ui.add(egui::Slider::new(&mut c.saturation, 0.0..=2.0));
                        ui.end_row();
                    } else {
                        theme::grid_section(ui, "LEVEL");
                        anim_row(ui, &mut c, playhead, "Volume", Prop::Volume, |ui, v| {
                            let mut db = if *v <= 0.001 { -60.0 } else { 20.0 * v.log10() };
                            let r = ui.add(egui::Slider::new(&mut db, -60.0..=12.0).suffix(" dB").fixed_decimals(1));
                            *v = if db <= -60.0 { 0.0 } else { 10f32.powf(db / 20.0) };
                            r
                        });
                    }
                    theme::grid_section(ui, "TIMING");
                    let max = c.len as f64 / fps;
                    let (mut fi, mut fo) = (c.fade_in as f64 / fps, c.fade_out as f64 / fps);
                    ui.label("Fade In");
                    ui.add(egui::DragValue::new(&mut fi).speed(0.02).range(0.0..=max).suffix(" s").fixed_decimals(2));
                    ui.end_row();
                    ui.label("Fade Out");
                    ui.add(egui::DragValue::new(&mut fo).speed(0.02).range(0.0..=max).suffix(" s").fixed_decimals(2));
                    ui.end_row();
                    c.fade_in = (fi * fps).round() as i64;
                    c.fade_out = (fo * fps).round() as i64;

                    if !still {
                        ui.label("Speed");
                        ui.horizontal(|ui| {
                            let mut v = c.value(Prop::Speed, playhead);
                            if c.has_ramp() {
                                // A ramp: the clip keeps its length and each keyframe sets the speed there.
                                let mut pct = v * 100.0;
                                let drag = egui::DragValue::new(&mut pct).speed(1.0).range(5.0..=1600.0).suffix(" %").fixed_decimals(0);
                                if ui.add(drag).on_hover_text("Speed at the playhead. The clip keeps its length; the speed changes between keyframes.").changed() {
                                    v = pct / 100.0;
                                    c.set_value(Prop::Speed, playhead, v);
                                }
                            } else {
                                egui::ComboBox::from_id_salt(("speed", id))
                                    .selected_text(format!("{:.0} %", c.speed * 100.0))
                                    .show_ui(ui, |ui| {
                                        for pct in [10, 25, 50, 75, 100, 125, 150, 200, 300, 400, 800] {
                                            ui.selectable_value(&mut c.speed, pct as f32 / 100.0, format!("{pct} %"));
                                        }
                                    })
                                    .response
                                    .on_hover_text("Changes the clip's length. Add a keyframe to ramp the speed instead. Audio pitch follows the speed.");
                            }
                            key_toggle(ui, &mut c, playhead, Prop::Speed, v);
                        });
                        ui.end_row();
                        ui.label("Reverse");
                        ui.checkbox(&mut c.reverse, "").on_hover_text("Play the clip backwards. Linked picture and sound reverse together.");
                        ui.end_row();
                    }

                    if is_video {
                        theme::grid_section(ui, "TRANSITION");
                        let mut kind = c.transition.map(|t| t.kind);
                        ui.label("Transition In");
                        egui::ComboBox::from_id_salt(("transition", id))
                            .selected_text(kind.map(|k| k.label()).unwrap_or("None"))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut kind, None, "None");
                                for k in TransitionKind::ALL {
                                    ui.selectable_value(&mut kind, Some(k), k.label());
                                }
                            });
                        ui.end_row();
                        let default_len = (fps.round() as i64).min(c.len).max(1);
                        c.transition = kind.map(|k| Transition { kind: k, len: c.transition.map(|t| t.len).unwrap_or(default_len) });
                        if let Some(t) = &mut c.transition {
                            let mut secs = t.len as f64 / fps;
                            ui.label("Duration");
                            ui.add(egui::DragValue::new(&mut secs).speed(0.02).range(1.0 / fps..=max).suffix(" s").fixed_decimals(2));
                            ui.end_row();
                            t.len = ((secs * fps).round() as i64).max(1);
                        }
                    } else {
                        let mut secs = c.transition.map(|t| t.len as f64 / fps).unwrap_or(0.0);
                        ui.label("Crossfade In");
                        ui.add(egui::DragValue::new(&mut secs).speed(0.02).range(0.0..=max).suffix(" s").fixed_decimals(2))
                            .on_hover_text("Crossfades from the clip before this one on the track, or fades in if there is none");
                        ui.end_row();
                        let len = (secs * fps).round() as i64;
                        c.transition = (len > 0).then_some(Transition { kind: TransitionKind::Dissolve, len });
                    }
                });

                if is_video {
                    let active = c.effects != crate::model::Effects::default();
                    let header = egui::RichText::new(if active { "Effects  •" } else { "Effects" });
                    egui::CollapsingHeader::new(header).id_salt(("effects", id)).show(ui, |ui| {
                        let e = &mut c.effects;
                        egui::Grid::new(("fx", id)).num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                            for (label, value, range) in [
                                ("Blur", &mut e.blur, 0.0..=1.0),
                                ("Sharpen", &mut e.sharpen, 0.0..=2.0),
                                ("Pixelate", &mut e.pixelate, 0.0..=1.0),
                                ("Vignette", &mut e.vignette, 0.0..=1.0),
                                ("Temperature", &mut e.temperature, -1.0..=1.0),
                                ("Tint", &mut e.tint, -1.0..=1.0),
                                ("Hue", &mut e.hue, -180.0..=180.0),
                                ("Sepia", &mut e.sepia, 0.0..=1.0),
                            ] {
                                ui.label(label);
                                ui.add(egui::Slider::new(value, range));
                                ui.end_row();
                            }
                            ui.label("Crop L / R");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut e.crop[0]).speed(0.002).range(0.0..=0.95).fixed_decimals(3));
                                ui.add(egui::DragValue::new(&mut e.crop[2]).speed(0.002).range(0.0..=0.95).fixed_decimals(3));
                            });
                            ui.end_row();
                            ui.label("Crop T / B");
                            ui.horizontal(|ui| {
                                ui.add(egui::DragValue::new(&mut e.crop[1]).speed(0.002).range(0.0..=0.95).fixed_decimals(3));
                                ui.add(egui::DragValue::new(&mut e.crop[3]).speed(0.002).range(0.0..=0.95).fixed_decimals(3));
                            });
                            ui.end_row();
                            ui.label("Flip");
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut e.flip_h, "Horizontal");
                                ui.checkbox(&mut e.flip_v, "Vertical");
                            });
                            ui.end_row();
                            ui.label("Invert");
                            ui.checkbox(&mut e.invert, "");
                            ui.end_row();
                            ui.label("Chroma Key");
                            ui.horizontal(|ui| {
                                ui.checkbox(&mut e.key, "");
                                ui.color_edit_button_srgb(&mut e.key_color);
                            });
                            ui.end_row();
                            if e.key {
                                ui.label("Key Tolerance");
                                ui.add(egui::Slider::new(&mut e.key_tolerance, 0.0..=0.6));
                                ui.end_row();
                                ui.label("Key Softness");
                                ui.add(egui::Slider::new(&mut e.key_softness, 0.0..=0.4));
                                ui.end_row();
                            }
                        });
                        if ui.button("Clear Effects").clicked() {
                            *e = crate::model::Effects::default();
                        }
                    });
                }

                if !c.keys.is_empty() {
                    // Applies to the keyframes under the playhead, or to all of them when it is between keys.
                    let rel = playhead - c.start;
                    let on_playhead = c.keys.iter().any(|k| k.t == rel);
                    let targets = |k: &crate::model::Key| !on_playhead || k.t == rel;
                    let first = c.keys.iter().find(|k| targets(k)).map(|k| k.ease).unwrap_or_default();
                    let mixed = c.keys.iter().any(|k| targets(k) && k.ease != first);
                    let mut pick = None;
                    ui.horizontal(|ui| {
                        ui.label(if on_playhead { "Easing (this key)" } else { "Easing (all keys)" });
                        egui::ComboBox::from_id_salt(("ease", id))
                            .selected_text(if mixed { "Mixed" } else { first.label() })
                            .show_ui(ui, |ui| {
                                for e in Ease::ALL {
                                    if ui.selectable_label(!mixed && e == first, e.label()).clicked() {
                                        pick = Some(e);
                                    }
                                }
                            })
                            .response
                            .on_hover_text("How the value moves from a keyframe to the next one");
                    });
                    if let Some(e) = pick {
                        for k in c.keys.iter_mut().filter(|k| !on_playhead || k.t == rel) {
                            k.ease = e;
                        }
                    }
                }

                ui.horizontal(|ui| {
                    if ui.button("Reset").clicked() {
                        let d = Clip::new(c.id, c.asset, c.track, c.start, c.src_in, c.len);
                        c = Clip { link: c.link, title: c.title.clone(), speed: c.speed, ..d };
                    }
                    if !c.keys.is_empty() {
                        let rel = playhead - c.start;
                        if ui.button("Prev Key").clicked() {
                            jump = c.keys.iter().rev().find(|k| k.t < rel).map(|k| c.start + k.t);
                        }
                        if ui.button("Next Key").clicked() {
                            jump = c.keys.iter().find(|k| k.t > rel).map(|k| c.start + k.t);
                        }
                    }
                });
                ui.add_space(10.0);
                if c != orig {
                    if !self.inspector_editing {
                        self.history.push(&self.project);
                        self.inspector_editing = true;
                    }
                    // A picture transition brings a matching crossfade on the linked sound, and takes it away again.
                    let sync = (is_video && c.transition != orig.transition).then_some((c.start, c.link, c.transition));
                    // Speed goes through the model so the length and any linked clip follow.
                    // A ramped clip keeps its length, so its speed is written as it is.
                    let new_speed = c.speed;
                    let constant = !orig.has_ramp() && !c.has_ramp();
                    if constant {
                        c.speed = orig.speed;
                    }
                    let speed_keys = |c: &Clip| c.keys.iter().filter(|k| k.prop == Prop::Speed).copied().collect::<Vec<_>>();
                    let retimed = c.reverse != orig.reverse || speed_keys(&c) != speed_keys(&orig) || (!constant && new_speed != orig.speed);
                    if let Some(slot) = self.project.clip_mut(id) {
                        *slot = c;
                    }
                    if constant && new_speed != orig.speed {
                        self.project.set_speed(id, new_speed);
                    }
                    if retimed {
                        self.project.sync_retime(id);
                    }
                    if let Some((start, Some(link), transition)) = sync {
                        let audio_tracks: Vec<Id> =
                            self.project.tracks.iter().filter(|t| t.kind == TrackKind::Audio).map(|t| t.id).collect();
                        for o in self.project.clips.iter_mut() {
                            if o.link == Some(link) && o.start == start && audio_tracks.contains(&o.track) {
                                o.transition = transition.map(|t| Transition { kind: TransitionKind::Dissolve, len: t.len.min(o.len) });
                            }
                        }
                    }
                    self.touch();
                }
            }
        });
        if let Some(frame) = jump {
            self.seek(frame);
        }
        // One undo step per gesture: a whole slider drag or text edit.
        if !ui.ctx().is_using_pointer() && !ui.ctx().wants_keyboard_input() {
            self.inspector_editing = false;
        }
    }

    fn project_settings(&mut self, ui: &mut egui::Ui) {
        theme::chip(ui, "Project", ACCENT);
        ui.add_space(4.0);
        let (mut res, mut fps) = ((self.project.width, self.project.height), self.project.fps);
        egui::Grid::new("project").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Resolution");
            egui::ComboBox::from_id_salt("res").selected_text(format!("{} x {}", res.0, res.1)).show_ui(ui, |ui| {
                for (w, h, label) in [
                    (3840, 2160, "4K UHD"),
                    (2560, 1440, "1440p"),
                    (1920, 1080, "1080p"),
                    (1280, 720, "720p"),
                    (1080, 1920, "Vertical 9:16"),
                    (1080, 1080, "Square"),
                ] {
                    ui.selectable_value(&mut res, (w, h), format!("{w} x {h}  ({label})"));
                }
            });
            ui.end_row();
            ui.label("Frame rate");
            egui::ComboBox::from_id_salt("fps").selected_text(format!("{:.3}", fps)).show_ui(ui, |ui| {
                for f in [24000.0 / 1001.0, 24.0, 25.0, 30000.0 / 1001.0, 30.0, 50.0, 60000.0 / 1001.0, 60.0] {
                    ui.selectable_value(&mut fps, f, format!("{f:.3}"));
                }
            });
            ui.end_row();
        });
        if res != (self.project.width, self.project.height) || fps != self.project.fps {
            self.begin_edit();
            (self.project.width, self.project.height) = res;
            if fps != self.project.fps {
                let t = self.playhead as f64 / self.project.fps;
                self.project.set_fps(fps);
                self.seek((t * fps).round() as i64);
            }
        }
        ui.add_space(12.0);
        ui.weak("Select a clip to edit its transform, colour, volume and fades.");
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let small = |t: &str| egui::RichText::new(t).size(11.0).color(theme::TEXT_DIM);
        ui.horizontal(|ui| {
            ui.label(small(&self.status));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                match media::caps_ready() {
                    Some(c) => {
                        ui.label(small(&c.summary()));
                        let (dot, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.5, theme::AUDIO);
                    }
                    None => {
                        ui.label(small("Detecting hardware acceleration…"));
                    }
                }
                if self.pending_audio > 0 {
                    ui.add_space(8.0);
                    ui.label(small("Loading audio"));
                    ui.spinner();
                }
            });
        });
    }

    fn export_window(&mut self, ctx: &egui::Context) {
        if !self.export.open {
            return;
        }
        let mut open = true;
        let mut start = false;
        let (pw, ph) = (self.project.width, self.project.height);
        egui::Window::new("Export")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let ex = &mut self.export;
                if let Some(job) = &ex.job {
                    let done = job.done_frames.load(Ordering::Relaxed);
                    let frac = done as f32 / job.total_frames.max(1) as f32;
                    let speed = done as f64 / job.started.elapsed().as_secs_f64().max(0.001);
                    ui.add(egui::ProgressBar::new(frac).show_percentage().desired_width(340.0));
                    ui.label(format!("Frame {done} of {}   {speed:.0} fps", job.total_frames));
                    if ui.button("Cancel").clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                }
                egui::Grid::new("export").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Format");
                    egui::ComboBox::from_id_salt("codec")
                        .selected_text(match ex.codec {
                            Codec::H264 => "H.264 (.mp4)",
                            Codec::Hevc => "HEVC / H.265 (.mp4)",
                            Codec::ProRes => "ProRes 422 HQ (.mov)",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut ex.codec, Codec::H264, "H.264 (.mp4)");
                            ui.selectable_value(&mut ex.codec, Codec::Hevc, "HEVC / H.265 (.mp4)");
                            ui.selectable_value(&mut ex.codec, Codec::ProRes, "ProRes 422 HQ (.mov)");
                        });
                    ui.end_row();
                    ui.label("Resolution");
                    let label = |h: u32| if h == 0 { format!("Project ({pw} x {ph})") } else { format!("{h}p") };
                    egui::ComboBox::from_id_salt("outres").selected_text(label(ex.height)).show_ui(ui, |ui| {
                        for h in [0, 2160, 1440, 1080, 720, 480] {
                            ui.selectable_value(&mut ex.height, h, label(h));
                        }
                    });
                    ui.end_row();
                    if ex.codec != Codec::ProRes {
                        ui.label("Bitrate");
                        ui.add(egui::Slider::new(&mut ex.bitrate, 2..=120).suffix(" Mbps"));
                        ui.end_row();
                    }
                    ui.label("Encoder");
                    ui.checkbox(&mut ex.use_hw, "Use hardware encoder");
                    ui.end_row();
                    ui.label("");
                    match media::caps_ready().map(|c| c.encoder(ex.codec, ex.use_hw)) {
                        Some(Some((name, hw))) => ui.weak(format!("{name}{}", if hw { "  (GPU)" } else { "  (CPU)" })),
                        Some(None) => ui.colored_label(theme::HOT, "No encoder available for this format"),
                        None => ui.weak("Detecting…"),
                    };
                    ui.end_row();
                });
                if let Some(m) = &ex.message {
                    ui.add_space(4.0);
                    ui.label(m);
                }
                ui.add_space(8.0);
                if theme::accent_button(ui, "Export…").clicked() {
                    start = true;
                }
            });
        self.export.open = open || self.export.job.is_some();

        if start {
            let ext = if self.export.codec == Codec::ProRes { "mov" } else { "mp4" };
            let stem = self.path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned());
            let picked = rfd::FileDialog::new()
                .add_filter("Video", &[ext])
                .set_file_name(format!("{}.{ext}", stem.unwrap_or_else(|| "Untitled".into())))
                .save_file();
            if let Some(path) = picked {
                let (w, h) = if self.export.height == 0 {
                    (pw, ph)
                } else {
                    (even(self.export.height as f32 * pw as f32 / ph as f32), self.export.height)
                };
                self.set_playing(false);
                let settings = ExportSettings {
                    path: path.with_extension(ext),
                    codec: self.export.codec,
                    width: w,
                    height: h,
                    bitrate_mbps: self.export.bitrate,
                    use_hw: self.export.use_hw,
                };
                self.export.message = None;
                self.export.job = Some(export::start(
                    Arc::new(self.project.clone()),
                    settings,
                    self.rs.device.clone(),
                    self.rs.queue.clone(),
                    self.audio_data.clone(),
                    ctx.clone(),
                ));
            }
        }
        if let Some(result) = self.export.job.as_ref().and_then(|j| j.result.try_recv().ok()) {
            let secs = self.export.job.take().map(|j| j.started.elapsed().as_secs_f32()).unwrap_or(0.0);
            let msg = match result {
                Ok(()) => format!("Export finished in {secs:.1}s"),
                Err(e) => e,
            };
            self.status = msg.clone();
            self.export.message = Some(msg);
        }
    }
}

impl App {
    fn screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, since)) = &self.shot else { return };
        ctx.request_repaint();
        let image = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = image {
            use std::io::Write;
            let child = media::command(media::ffmpeg())
                .args(["-y", "-v", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s"])
                .arg(format!("{}x{}", img.width(), img.height()))
                .args(["-i", "-", "-frames:v", "1"])
                .arg(path)
                .stdin(std::process::Stdio::piped())
                .spawn();
            if let Ok(mut child) = child {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(bytemuck::cast_slice(&img.pixels));
                }
                let _ = child.wait();
            }
            self.shot = None;
            self.dirty = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if since.elapsed().as_secs_f32() > 3.0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_msgs();
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.import(dropped);
        }
        // Files opened from Finder or the Dock: projects open, media is imported.
        let opened = crate::open_files::take();
        if !opened.is_empty() {
            self.import(opened);
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.dirty && !confirm("Quit RoughCut", "Discard unsaved changes?") {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.program.receive();
        self.source_mon.receive();
        self.shortcuts(ctx);
        self.tick_playback();
        let project = &self.project;
        self.selected.retain(|id| project.clip(*id).is_some());

        // Panels float as rounded cards on a near-black backdrop.
        let m = |left, right, top, bottom| egui::Margin { left, right, top, bottom };
        let bare = egui::Frame::new().fill(theme::BG);
        egui::TopBottomPanel::top("menu")
            .exact_height(46.0)
            .show_separator_line(false)
            .frame(bare.inner_margin(m(10, 10, 10, 8)))
            .show(ctx, |ui| self.header(ui));
        egui::TopBottomPanel::bottom("status")
            .show_separator_line(false)
            .frame(bare.inner_margin(m(18, 18, 3, 6)))
            .show(ctx, |ui| self.status_bar(ui));
        // Below: project bin and timeline. Above: source monitor, program monitor, inspector.
        egui::TopBottomPanel::bottom("lower")
            .resizable(true)
            .default_height(372.0)
            .min_height(170.0)
            .show_separator_line(false)
            .frame(bare)
            .show(ctx, |ui| {
                egui::SidePanel::left("bin")
                    .resizable(true)
                    .default_width(250.0)
                    .min_width(180.0)
                    .show_separator_line(false)
                    .frame(theme::card(m(8, 3, 3, 2)))
                    .show_inside(ui, |ui| self.media_bin(ui));
                egui::CentralPanel::default().frame(theme::card(m(3, 8, 3, 2))).show_inside(ui, |ui| self.timeline_ui(ui));
            });
        egui::SidePanel::right("inspector")
            .resizable(true)
            .default_width(290.0)
            .min_width(240.0)
            .show_separator_line(false)
            .frame(theme::card(m(3, 8, 0, 3)))
            .show(ctx, |ui| self.inspector(ui));
        egui::CentralPanel::default().frame(bare).show(ctx, |ui| {
            let all = ui.available_rect_before_wrap();
            let (left, right) = all.split_left_right_at_fraction(0.5);
            for (rect, source, margin) in [(left, true, m(8, 3, 0, 3)), (right, false, m(3, 3, 0, 3))] {
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(source));
                theme::card(margin).fill(theme::WELL).inner_margin(0).show(&mut child, |ui| self.monitor(ui, source));
            }
            ui.allocate_rect(all, Sense::hover());
        });
        self.export_window(ctx);

        for action in std::mem::take(&mut self.pending) {
            self.act(action);
        }
        self.sync();

        self.screenshot(ctx);

        let name = self.path.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned());
        let title = format!("{}{} | RoughCut", name.unwrap_or_else(|| "Untitled".into()), if self.dirty { " •" } else { "" });
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
}
