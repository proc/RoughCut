//! Project data model: assets, tracks, clips, and the edit operations on them.
//! All timeline positions are in frames at the project frame rate.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub type Id = u64;
pub const AUDIO_RATE: i64 = 48_000;
const UNBOUNDED: i64 = i64::MAX / 4;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    pub id: Id,
    pub path: PathBuf,
    pub name: String,
    /// Seconds.
    pub duration: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_video: bool,
    pub has_audio: bool,
    pub is_image: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackKind {
    Video,
    Audio,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: Id,
    pub kind: TrackKind,
    pub name: String,
    pub muted: bool,
    pub locked: bool,
}

/// Which track of a kind takes the picture or the sound of a clip cut in from the source monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Patch {
    /// The first unlocked track: V1 for picture, A1 for sound.
    #[default]
    Auto,
    Track(Id),
    /// Leave this part of the clip out.
    Off,
}

/// How a clip from the source viewer is cut into the timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditMode {
    /// Later clips move along to make room.
    Insert,
    /// The clip replaces whatever is under it.
    Overwrite,
}

/// A clip property that can be animated with keyframes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Prop {
    PosX,
    PosY,
    Scale,
    Rotation,
    Opacity,
    Volume,
    /// Playback rate. Keyframing it makes a speed ramp.
    Speed,
}

/// How a value travels from one keyframe to the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ease {
    #[default]
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    /// Stay at this keyframe's value, then jump at the next one.
    Hold,
}

impl Ease {
    pub const ALL: [Ease; 5] = [Self::Linear, Self::EaseIn, Self::EaseOut, Self::EaseInOut, Self::Hold];
    pub fn label(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::EaseIn => "Ease In",
            Self::EaseOut => "Ease Out",
            Self::EaseInOut => "Ease In-Out",
            Self::Hold => "Hold",
        }
    }
    /// Map linear progress (0..1) between two keyframes onto the curve.
    pub fn apply(self, t: f32) -> f32 {
        match self {
            Self::Linear => t,
            Self::EaseIn => t * t * t,
            Self::EaseOut => 1.0 - (1.0 - t).powi(3),
            Self::EaseInOut if t < 0.5 => 4.0 * t * t * t,
            Self::EaseInOut => 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0,
            Self::Hold if t < 1.0 => 0.0,
            Self::Hold => 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key {
    pub prop: Prop,
    /// Frames from the clip's start.
    pub t: i64,
    pub v: f32,
    /// Shapes the move from this keyframe to the next one.
    #[serde(default)]
    pub ease: Ease,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransitionKind {
    Dissolve,
    DipToBlack,
    WipeRight,
    WipeLeft,
    WipeDown,
    WipeUp,
    Push,
}

impl TransitionKind {
    pub const ALL: [TransitionKind; 7] = [
        Self::Dissolve,
        Self::DipToBlack,
        Self::WipeRight,
        Self::WipeLeft,
        Self::WipeDown,
        Self::WipeUp,
        Self::Push,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Dissolve => "Cross Dissolve",
            Self::DipToBlack => "Dip to Black",
            Self::WipeRight => "Wipe Right",
            Self::WipeLeft => "Wipe Left",
            Self::WipeDown => "Wipe Down",
            Self::WipeUp => "Wipe Up",
            Self::Push => "Push",
        }
    }
}

/// A transition into a clip. If another clip ends exactly where this one starts, the
/// transition is centred on that cut and blends the two; otherwise it brings the clip in alone.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub kind: TransitionKind,
    pub len: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TitleFont {
    Sans,
    SansBold,
    Serif,
    Mono,
}

impl TitleFont {
    pub const ALL: [TitleFont; 4] = [Self::Sans, Self::SansBold, Self::Serif, Self::Mono];
    pub fn label(self) -> &'static str {
        match self {
            Self::Sans => "Sans",
            Self::SansBold => "Sans Bold",
            Self::Serif => "Serif",
            Self::Mono => "Mono",
        }
    }
}

/// Text rendered as a clip. A clip with a title has no media asset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Title {
    pub text: String,
    pub font: TitleFont,
    /// Text height as a fraction of the frame height.
    pub size: f32,
    pub color: [u8; 3],
    pub shadow: bool,
    /// Opacity of a dark box behind the text (0 = none).
    pub backdrop: f32,
}

impl Default for Title {
    fn default() -> Self {
        Self { text: "Title".into(), font: TitleFont::SansBold, size: 0.12, color: [255, 255, 255], shadow: true, backdrop: 0.0 }
    }
}

/// Per-clip picture effects, applied on the GPU.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    /// Fraction trimmed off the left, top, right and bottom edges.
    pub crop: [f32; 4],
    pub flip_h: bool,
    pub flip_v: bool,
    /// 0..1
    pub blur: f32,
    /// 0..2
    pub sharpen: f32,
    /// 0..1
    pub pixelate: f32,
    /// 0..1
    pub vignette: f32,
    /// -1 (cool) .. 1 (warm)
    pub temperature: f32,
    /// -1 (magenta) .. 1 (green)
    pub tint: f32,
    /// Degrees.
    pub hue: f32,
    /// 0..1
    pub sepia: f32,
    pub invert: bool,
    /// Chroma key: make pixels near `key_color` transparent.
    pub key: bool,
    pub key_color: [u8; 3],
    pub key_tolerance: f32,
    pub key_softness: f32,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            crop: [0.0; 4],
            flip_h: false,
            flip_v: false,
            blur: 0.0,
            sharpen: 0.0,
            pixelate: 0.0,
            vignette: 0.0,
            temperature: 0.0,
            tint: 0.0,
            hue: 0.0,
            sepia: 0.0,
            invert: false,
            key: false,
            key_color: [0, 177, 64],
            key_tolerance: 0.2,
            key_softness: 0.1,
        }
    }
}

fn one() -> f32 {
    1.0
}

/// How a layer is modified by a transition in progress.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fx {
    /// 0 = none, 1..4 = wipe revealing from the left / right / top / bottom.
    pub wipe: u32,
    pub progress: f32,
    /// Multiplier on the colour (dip to black).
    pub gain: f32,
}

impl Default for Fx {
    fn default() -> Self {
        Self { wipe: 0, progress: 0.0, gain: 1.0 }
    }
}

/// One thing to draw at a frame: a clip with its animation already applied.
#[derive(Clone, Debug)]
pub struct Layer {
    pub clip: Clip,
    /// Source frame to show.
    #[cfg_attr(not(test), allow(dead_code))]
    pub src: i64,
    /// Timeline frames since the clip's start (negative while a transition leads in).
    pub rel: i64,
    /// The clip is reversed or speed-ramped, so its frames are fetched by source position.
    pub direct: bool,
    pub fx: Fx,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: Id,
    pub asset: Id,
    pub track: Id,
    pub start: i64,
    /// Offset into the source, in project frames.
    pub src_in: i64,
    pub len: i64,
    /// Clips sharing a link id move, trim and select together (video + its audio).
    pub link: Option<Id>,
    /// Offset as a fraction of the frame size (0.5 = half a frame right/down).
    pub pos: [f32; 2],
    pub scale: f32,
    /// Degrees, clockwise.
    pub rotation: f32,
    pub opacity: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    /// Linear gain.
    pub volume: f32,
    pub fade_in: i64,
    pub fade_out: i64,
    /// Keyframes, sorted by time.
    #[serde(default)]
    pub keys: Vec<Key>,
    #[serde(default)]
    pub transition: Option<Transition>,
    #[serde(default)]
    pub title: Option<Title>,
    /// Playback rate: 2.0 plays the source twice as fast. Audio pitch follows the speed.
    #[serde(default = "one")]
    pub speed: f32,
    #[serde(default)]
    pub effects: Effects,
    /// Play the source backwards.
    #[serde(default)]
    pub reverse: bool,
}

impl Clip {
    pub fn new(id: Id, asset: Id, track: Id, start: i64, src_in: i64, len: i64) -> Self {
        Self {
            id,
            asset,
            track,
            start,
            src_in,
            len,
            link: None,
            pos: [0.0, 0.0],
            scale: 1.0,
            rotation: 0.0,
            opacity: 1.0,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            volume: 1.0,
            fade_in: 0,
            fade_out: 0,
            keys: vec![],
            transition: None,
            title: None,
            speed: 1.0,
            effects: Effects::default(),
            reverse: false,
        }
    }

    /// Whether the speed is keyframed.
    pub fn has_ramp(&self) -> bool {
        self.has_keys(Prop::Speed)
    }

    fn speed_at(&self, rel: i64) -> f64 {
        (self.value(Prop::Speed, self.start + rel) as f64).clamp(0.05, 16.0)
    }

    /// Source frames played between the clip's start and `rel` frames into it (negative before the start).
    pub fn offset(&self, rel: i64) -> f64 {
        if !self.has_ramp() {
            rel as f64 * self.speed as f64
        } else if rel >= 0 {
            (0..rel).map(|i| self.speed_at(i)).sum()
        } else {
            -(rel..0).map(|i| self.speed_at(i)).sum::<f64>()
        }
    }

    /// `offset` for every frame in `from..=to`.
    pub fn offsets(&self, from: i64, to: i64) -> Vec<f64> {
        let ramp = self.has_ramp();
        let mut acc = self.offset(from);
        (from..=to)
            .map(|rel| {
                let at = acc;
                acc += if ramp { self.speed_at(rel) } else { self.speed as f64 };
                at
            })
            .collect()
    }

    /// Position in the source, in frames, at `rel` frames into the clip. `src_in` is always the
    /// earliest source frame the clip uses; a reversed clip starts at the far end and runs back to it.
    pub fn source_pos(&self, rel: i64) -> f64 {
        if self.reverse {
            self.src_in as f64 + self.offset(self.len) - self.offset(rel)
        } else {
            self.src_in as f64 + self.offset(rel)
        }
    }

    /// Source frame shown at a timeline frame, before clamping to the media's length.
    pub fn source_frame(&self, frame: i64) -> i64 {
        let pos = self.source_pos(frame - self.start).round() as i64;
        if self.reverse {
            pos - 1
        } else {
            pos
        }
    }

    /// The clip with one edge moved to `edge`, still showing the same media on the frames it keeps.
    /// `still` media (images, titles) has no source position to adjust.
    pub fn trimmed(&self, left: bool, edge: i64, still: bool) -> Clip {
        let mut c = self.clone();
        if left {
            let moved = edge - self.start;
            // Keyframes stay attached to the picture, not to the clip's new start.
            for k in &mut c.keys {
                k.t -= moved;
            }
            c.start = edge;
            c.len = self.end() - edge;
            // A reversed clip loses the far end of its source here, so its in point stays.
            if !still && !self.reverse {
                c.src_in = self.src_in + self.offset(moved).round() as i64;
            }
        } else {
            c.len = edge - self.start;
            if !still && self.reverse {
                c.src_in = self.src_in + (self.offset(self.len) - self.offset(c.len)).round() as i64;
            }
        }
        c.fade_in = c.fade_in.min(c.len);
        c.fade_out = c.fade_out.min(c.len);
        c
    }

    pub fn end(&self) -> i64 {
        self.start + self.len
    }

    /// The un-animated value of a property.
    pub fn base(&self, prop: Prop) -> f32 {
        match prop {
            Prop::PosX => self.pos[0],
            Prop::PosY => self.pos[1],
            Prop::Scale => self.scale,
            Prop::Rotation => self.rotation,
            Prop::Opacity => self.opacity,
            Prop::Volume => self.volume,
            Prop::Speed => self.speed,
        }
    }

    pub fn set_base(&mut self, prop: Prop, v: f32) {
        match prop {
            Prop::PosX => self.pos[0] = v,
            Prop::PosY => self.pos[1] = v,
            Prop::Scale => self.scale = v,
            Prop::Rotation => self.rotation = v,
            Prop::Opacity => self.opacity = v,
            Prop::Volume => self.volume = v,
            Prop::Speed => self.speed = v,
        }
    }

    pub fn has_keys(&self, prop: Prop) -> bool {
        self.keys.iter().any(|k| k.prop == prop)
    }

    pub fn key_at(&self, prop: Prop, rel: i64) -> bool {
        self.keys.iter().any(|k| k.prop == prop && k.t == rel)
    }

    /// A property's value at a timeline frame: interpolated between keyframes, held outside them.
    pub fn value(&self, prop: Prop, frame: i64) -> f32 {
        let rel = frame - self.start;
        let mut prev: Option<&Key> = None;
        for k in self.keys.iter().filter(|k| k.prop == prop) {
            if k.t >= rel {
                return match prev {
                    Some(p) if k.t > p.t => p.v + (k.v - p.v) * p.ease.apply((rel - p.t) as f32 / (k.t - p.t) as f32),
                    _ => k.v,
                };
            }
            prev = Some(k);
        }
        prev.map(|k| k.v).unwrap_or_else(|| self.base(prop))
    }

    pub fn set_key(&mut self, prop: Prop, rel: i64, v: f32) {
        match self.keys.iter_mut().find(|k| k.prop == prop && k.t == rel) {
            Some(k) => k.v = v,
            None => {
                // A new keyframe continues the easing already used before it.
                let ease = self.keys.iter().rev().find(|k| k.prop == prop && k.t < rel).map(|k| k.ease).unwrap_or_default();
                self.keys.push(Key { prop, t: rel, v, ease });
                self.keys.sort_by_key(|k| k.t);
            }
        }
    }

    pub fn remove_key(&mut self, prop: Prop, rel: i64) {
        self.keys.retain(|k| !(k.prop == prop && k.t == rel));
    }

    /// Change a property at a frame: writes a keyframe if the property is animated.
    pub fn set_value(&mut self, prop: Prop, frame: i64, v: f32) {
        if self.has_keys(prop) {
            self.set_key(prop, frame - self.start, v);
        } else {
            self.set_base(prop, v);
        }
    }

    /// A copy with every animated property evaluated at `frame`.
    pub fn resolved(&self, frame: i64) -> Clip {
        let mut c = self.clone();
        if !self.keys.is_empty() {
            for prop in [Prop::PosX, Prop::PosY, Prop::Scale, Prop::Rotation, Prop::Opacity, Prop::Volume] {
                c.set_base(prop, self.value(prop, frame));
            }
            c.keys.clear();
        }
        c
    }

    /// Fade multiplier (0..1) at a timeline frame.
    pub fn fade_gain(&self, frame: i64) -> f32 {
        let rel = (frame - self.start) as f32;
        let mut g = 1.0f32;
        if self.fade_in > 0 {
            g = g.min((rel + 0.5) / self.fade_in as f32);
        }
        if self.fade_out > 0 {
            g = g.min((self.len as f32 - rel - 0.5) / self.fade_out as f32);
        }
        g.clamp(0.0, 1.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub assets: Vec<Asset>,
    /// Display order, top to bottom. Video tracks higher in the list composite on top.
    pub tracks: Vec<Track>,
    pub clips: Vec<Clip>,
    pub next_id: Id,
    /// In and out points marked on assets in the source viewer: first frame used and the frame
    /// after the last one, in project frames. An asset with no entry is used whole.
    #[serde(default)]
    pub marks: std::collections::BTreeMap<Id, (i64, i64)>,
    /// Source patching for insert and overwrite edits.
    #[serde(default)]
    pub patch_video: Patch,
    #[serde(default)]
    pub patch_audio: Patch,
}

impl Default for Project {
    fn default() -> Self {
        let mut p = Self {
            width: 1920,
            height: 1080,
            fps: 30.0,
            assets: vec![],
            tracks: vec![],
            clips: vec![],
            next_id: 1,
            marks: Default::default(),
            patch_video: Patch::Auto,
            patch_audio: Patch::Auto,
        };
        p.add_track(TrackKind::Video);
        p.add_track(TrackKind::Video);
        p.add_track(TrackKind::Audio);
        p.add_track(TrackKind::Audio);
        p
    }
}

impl Project {
    pub fn load(path: &std::path::Path) -> Result<Project, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path, text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn new_id(&mut self) -> Id {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn add_track(&mut self, kind: TrackKind) -> Id {
        let id = self.new_id();
        let n = self.tracks.iter().filter(|t| t.kind == kind).count() + 1;
        let track = Track {
            id,
            kind,
            name: format!("{}{}", if kind == TrackKind::Video { "V" } else { "A" }, n),
            muted: false,
            locked: false,
        };
        match kind {
            TrackKind::Video => self.tracks.insert(0, track),
            TrackKind::Audio => self.tracks.push(track),
        }
        id
    }

    pub fn asset(&self, id: Id) -> Option<&Asset> {
        self.assets.iter().find(|a| a.id == id)
    }
    pub fn track(&self, id: Id) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }
    pub fn clip(&self, id: Id) -> Option<&Clip> {
        self.clips.iter().find(|c| c.id == id)
    }
    pub fn clip_mut(&mut self, id: Id) -> Option<&mut Clip> {
        self.clips.iter_mut().find(|c| c.id == id)
    }

    /// Timeline length in frames.
    pub fn duration(&self) -> i64 {
        self.clips.iter().map(|c| c.end()).max().unwrap_or(0)
    }

    /// Usable source length of an asset in project frames.
    pub fn asset_len(&self, asset: &Asset) -> i64 {
        if asset.is_image {
            UNBOUNDED
        } else {
            ((asset.duration * self.fps).floor() as i64).max(1)
        }
    }

    /// The part of an asset that goes to the timeline: (first frame, frame after the last).
    pub fn marked(&self, asset: &Asset) -> (i64, i64) {
        let len = if asset.is_image { (self.fps * 5.0).round() as i64 } else { self.asset_len(asset) };
        match self.marks.get(&asset.id) {
            Some(&(a, b)) if !asset.is_image => {
                let a = a.clamp(0, len - 1);
                (a, b.clamp(a + 1, len))
            }
            _ => (0, len),
        }
    }

    /// Move an asset's in point (`out` false) or out point to `frame`. The out point includes
    /// that frame. A mark that would cross the other one resets the other.
    pub fn set_mark(&mut self, asset: Id, out: bool, frame: i64) {
        let Some(a) = self.asset(asset).filter(|a| !a.is_image) else { return };
        let len = self.asset_len(a);
        let (mut i, mut o) = self.marked(a);
        let frame = frame.clamp(0, len - 1);
        if out {
            o = frame + 1;
            if i >= o {
                i = 0;
            }
        } else {
            i = frame;
            if o <= i {
                o = len;
            }
        }
        if (i, o) == (0, len) {
            self.marks.remove(&asset);
        } else {
            self.marks.insert(asset, (i, o));
        }
    }

    /// A project holding just one asset, whole, for looking at it before it is cut in.
    pub fn source_view(&self, asset: Id) -> Option<Project> {
        let asset = self.asset(asset)?.clone();
        let len = if asset.is_image { (self.fps * 5.0).round() as i64 } else { self.asset_len(&asset) };
        let mut p = Project { width: self.width, height: self.height, fps: self.fps, ..Project::default() };
        p.tracks.clear();
        // Ids from the top of the range, so decoders kept for timeline clips are never mistaken for these.
        let (v, a) = (Id::MAX - 1, Id::MAX - 2);
        if asset.has_video {
            let t = p.add_track(TrackKind::Video);
            p.clips.push(Clip::new(v, asset.id, t, 0, 0, len));
        }
        if asset.has_audio {
            let t = p.add_track(TrackKind::Audio);
            p.clips.push(Clip::new(a, asset.id, t, 0, 0, len));
        }
        p.assets.push(asset);
        Some(p)
    }

    /// Whether a clip has no time of its own (titles and still images), so it can be any length.
    pub fn is_still(&self, clip: &Clip) -> bool {
        clip.title.is_some() || self.asset(clip.asset).is_some_and(|a| a.is_image)
    }

    /// Usable source length behind a clip in project frames.
    pub fn source_len(&self, clip: &Clip) -> i64 {
        if clip.title.is_some() {
            return UNBOUNDED;
        }
        self.asset(clip.asset).map(|a| self.asset_len(a)).unwrap_or(clip.src_in + clip.len)
    }

    /// Where a clip's transition plays: (first frame, length, outgoing clip if it blends two clips).
    pub fn transition_window(&self, clip: &Clip) -> Option<(i64, i64, Option<Id>)> {
        let t = clip.transition?;
        let len = t.len.min(clip.len);
        if len < 1 {
            return None;
        }
        match self.clips.iter().find(|a| a.track == clip.track && a.id != clip.id && a.end() == clip.start) {
            Some(a) => Some((clip.start - (len / 2).min(a.len), len, Some(a.id))),
            None => Some((clip.start, len, None)),
        }
    }

    /// Frames a clip is on screen before its own start because of its transition.
    pub fn lead_in(&self, clip: &Clip) -> i64 {
        self.transition_window(clip).map(|(w0, _, _)| clip.start - w0).unwrap_or(0)
    }

    fn layer(&self, clip: &Clip, frame: i64) -> Layer {
        let src = clip.source_frame(frame).clamp(0, (self.source_len(clip) - 1).max(0));
        Layer { clip: clip.resolved(frame), src, rel: frame - clip.start, direct: clip.reverse || clip.has_ramp(), fx: Fx::default() }
    }

    /// Everything to draw at a frame, bottom layer first, with transitions and keyframes applied.
    pub fn render_layers(&self, frame: i64) -> Vec<Layer> {
        let mut out = vec![];
        for t in self.tracks.iter().rev().filter(|t| t.kind == TrackKind::Video && !t.muted) {
            let on_track = || self.clips.iter().filter(|c| c.track == t.id);
            let active = on_track().find_map(|b| {
                let (w0, len, a) = self.transition_window(b)?;
                (frame >= w0 && frame < w0 + len).then_some((b, w0, len, a))
            });
            let Some((b, w0, len, a)) = active else {
                if let Some(c) = on_track().find(|c| c.start <= frame && frame < c.end()) {
                    out.push(self.layer(c, frame));
                }
                continue;
            };
            let kind = b.transition.map(|t| t.kind).unwrap_or(TransitionKind::Dissolve);
            let p = ((frame - w0) as f32 + 0.5) / len as f32;
            if let Some(a) = a.and_then(|id| self.clip(id)) {
                let mut l = self.layer(a, frame);
                match kind {
                    TransitionKind::DipToBlack => l.fx.gain = (1.0 - 2.0 * p).max(0.0),
                    TransitionKind::Push => l.clip.pos[0] -= p,
                    _ => {}
                }
                if kind != TransitionKind::DipToBlack || p < 0.5 {
                    out.push(l);
                }
            }
            let mut l = self.layer(b, frame);
            match kind {
                TransitionKind::Dissolve => l.clip.opacity *= p,
                TransitionKind::DipToBlack => l.fx.gain = (2.0 * p - 1.0).max(0.0),
                TransitionKind::Push => l.clip.pos[0] += 1.0 - p,
                wipe => {
                    l.fx.wipe = match wipe {
                        TransitionKind::WipeRight => 1,
                        TransitionKind::WipeLeft => 2,
                        TransitionKind::WipeDown => 3,
                        _ => 4,
                    };
                    l.fx.progress = p;
                }
            }
            if kind != TransitionKind::DipToBlack || p >= 0.5 || a.is_none() {
                out.push(l);
            }
        }
        out
    }

    /// Change a clip's playback speed. The clip keeps its start and its source in point, and its
    /// length changes to cover the same media, up to the next clip on the track. Linked clips
    /// that run alongside it change with it so picture and sound stay in sync.
    pub fn set_speed(&mut self, id: Id, speed: f32) {
        let speed = speed.clamp(0.05, 16.0);
        let Some(c) = self.clip(id).filter(|c| !self.is_still(c)) else { return };
        let (start, len, old) = (c.start, c.len, c.speed);
        let members: Vec<Id> = self
            .group(id)
            .into_iter()
            .filter(|g| self.clip(*g).is_some_and(|m| m.start == start && m.len == len && !self.is_still(m)))
            .collect();
        let mut new_len = ((len as f64 * old as f64 / speed as f64).round() as i64).max(1);
        for m in members.iter().filter_map(|m| self.clip(*m)) {
            new_len = new_len.min(self.next_start(m.track, m.end(), &members) - start);
        }
        let new_len = new_len.max(1);
        for m in &members {
            let Some(c) = self.clip_mut(*m) else { continue };
            c.speed = speed;
            c.len = new_len;
            c.fade_in = c.fade_in.min(new_len);
            c.fade_out = c.fade_out.min(new_len);
            // Keyframes stay on the same picture.
            for k in &mut c.keys {
                k.t = (k.t as f64 * old as f64 / speed as f64).round() as i64;
            }
            if let Some(t) = &mut c.transition {
                t.len = t.len.min(new_len);
            }
        }
    }

    /// Whether a clip's whole source range exists in its media.
    pub fn fits_source(&self, clip: &Clip) -> bool {
        self.is_still(clip) || (clip.src_in >= 0 && clip.src_in as f64 + clip.offset(clip.len) <= self.source_len(clip) as f64 + 0.5)
    }

    /// Copy a clip's reverse switch and speed ramp to the linked clips that run alongside it,
    /// so picture and sound stay in sync.
    pub fn sync_retime(&mut self, id: Id) {
        let Some(src) = self.clip(id).cloned() else { return };
        let members: Vec<Id> = self.group(id).into_iter().filter(|g| *g != id).collect();
        for m in members {
            let still = self.clip(m).is_some_and(|c| self.is_still(c));
            let Some(c) = self.clip_mut(m).filter(|c| c.start == src.start && c.len == src.len && !still) else { continue };
            c.reverse = src.reverse;
            c.speed = src.speed;
            c.keys.retain(|k| k.prop != Prop::Speed);
            c.keys.extend(src.keys.iter().filter(|k| k.prop == Prop::Speed).copied());
            c.keys.sort_by_key(|k| k.t);
        }
    }

    /// Add a title clip at `at` on the highest video track with room (a new track if none has).
    pub fn add_title(&mut self, at: i64) -> Id {
        let at = at.max(0);
        let len = (self.fps * 5.0).round() as i64;
        let free = self
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Video && !t.locked && self.range_free(t.id, at, at + len, &[]))
            .map(|t| t.id);
        let track = free.unwrap_or_else(|| self.add_track(TrackKind::Video));
        let id = self.new_id();
        let mut clip = Clip::new(id, 0, track, at, 0, len);
        clip.title = Some(Title::default());
        clip.fade_in = (self.fps * 0.3).round() as i64;
        clip.fade_out = clip.fade_in;
        self.clips.push(clip);
        id
    }

    pub fn frame_to_sample(&self, frame: i64) -> i64 {
        (frame as f64 * AUDIO_RATE as f64 / self.fps).round() as i64
    }

    pub fn range_free(&self, track: Id, start: i64, end: i64, ignore: &[Id]) -> bool {
        start >= 0
            && !self
                .clips
                .iter()
                .any(|c| c.track == track && !ignore.contains(&c.id) && c.start < end && c.end() > start)
    }

    pub fn track_end(&self, track: Id) -> i64 {
        self.clips.iter().filter(|c| c.track == track).map(|c| c.end()).max().unwrap_or(0)
    }

    /// End of the nearest clip before `frame` on a track (0 if none).
    pub fn prev_end(&self, track: Id, frame: i64, ignore: &[Id]) -> i64 {
        self.clips
            .iter()
            .filter(|c| c.track == track && !ignore.contains(&c.id) && c.end() <= frame)
            .map(|c| c.end())
            .max()
            .unwrap_or(0)
    }

    /// Start of the nearest clip at or after `frame` on a track.
    pub fn next_start(&self, track: Id, frame: i64, ignore: &[Id]) -> i64 {
        self.clips
            .iter()
            .filter(|c| c.track == track && !ignore.contains(&c.id) && c.start >= frame)
            .map(|c| c.start)
            .min()
            .unwrap_or(UNBOUNDED)
    }

    /// Ids of a clip and everything linked to it.
    pub fn group(&self, id: Id) -> Vec<Id> {
        match self.clip(id).and_then(|c| c.link) {
            Some(link) => self.clips.iter().filter(|c| c.link == Some(link)).map(|c| c.id).collect(),
            None => vec![id],
        }
    }

    fn pick_track(&self, kind: TrackKind, prefer: Option<Id>, start: i64, end: i64) -> Option<Id> {
        let usable = |t: &&Track| t.kind == kind && !t.locked;
        if let Some(t) = prefer.and_then(|p| self.track(p)).filter(usable) {
            return Some(t.id);
        }
        // Video defaults to the lowest track (V1), audio to the highest (A1).
        let mut tracks: Vec<&Track> = self.tracks.iter().filter(usable).collect();
        if kind == TrackKind::Video {
            tracks.reverse();
        }
        tracks
            .iter()
            .find(|t| self.range_free(t.id, start, end, &[]))
            .or(tracks.first())
            .map(|t| t.id)
    }

    /// Place an asset's marked range on the timeline at `at` (or at the end of the tracks if that spot is taken).
    /// Video with sound becomes a linked video + audio clip pair.
    pub fn insert_asset(&mut self, asset_id: Id, at: i64, prefer: Option<Id>) -> Vec<Id> {
        let Some(asset) = self.asset(asset_id).cloned() else { return vec![] };
        let at = at.max(0);
        let (src_in, out) = self.marked(&asset);
        let len = out - src_in;
        let vt = if asset.has_video { self.pick_track(TrackKind::Video, prefer, at, at + len) } else { None };
        let at_track = if asset.has_audio { self.pick_track(TrackKind::Audio, prefer, at, at + len) } else { None };
        let targets: Vec<Id> = vt.into_iter().chain(at_track).collect();
        if targets.is_empty() {
            return vec![];
        }
        let mut start = at;
        if !targets.iter().all(|t| self.range_free(*t, start, start + len, &[])) {
            start = targets.iter().map(|t| self.track_end(*t)).max().unwrap_or(0);
        }
        let link = if targets.len() > 1 { Some(self.new_id()) } else { None };
        let mut ids = vec![];
        for t in targets {
            let id = self.new_id();
            let mut clip = Clip::new(id, asset_id, t, start, src_in, len);
            clip.link = link;
            self.clips.push(clip);
            ids.push(id);
        }
        ids
    }

    /// The track that insert and overwrite edits put picture or sound on, if any. A locked
    /// track takes nothing.
    pub fn patched(&self, kind: TrackKind) -> Option<Id> {
        let patch = if kind == TrackKind::Video { self.patch_video } else { self.patch_audio };
        let chosen = match patch {
            Patch::Off => return None,
            Patch::Track(id) => self.track(id).filter(|t| t.kind == kind),
            Patch::Auto => None,
        };
        if let Some(t) = chosen {
            return (!t.locked).then_some(t.id);
        }
        let mut it = self.tracks.iter().filter(|t| t.kind == kind && !t.locked);
        if kind == TrackKind::Video { it.last() } else { it.next() }.map(|t| t.id)
    }

    /// Patch the source to this track, or switch its kind off if it is already patched here.
    pub fn toggle_patch(&mut self, track: Id) {
        let Some(kind) = self.track(track).map(|t| t.kind) else { return };
        let patch = if self.patched(kind) == Some(track) { Patch::Off } else { Patch::Track(track) };
        if kind == TrackKind::Video {
            self.patch_video = patch;
        } else {
            self.patch_audio = patch;
        }
    }

    /// Cut an asset's marked range into the timeline at `at`, on the patched video and audio
    /// tracks (V1 and A1 unless chosen otherwise). Insert makes room: clips on every unlocked track are cut at `at` and
    /// everything from there on moves later, so tracks stay in step. Overwrite keeps all timing
    /// and replaces whatever the new clip covers on the tracks it lands on.
    pub fn edit_asset(&mut self, asset_id: Id, at: i64, mode: EditMode) -> Vec<Id> {
        let Some(asset) = self.asset(asset_id).cloned() else { return vec![] };
        let at = at.max(0);
        let (src_in, out) = self.marked(&asset);
        let len = out - src_in;
        let vt = if asset.has_video { self.patched(TrackKind::Video) } else { None };
        let at_track = if asset.has_audio { self.patched(TrackKind::Audio) } else { None };
        let targets: Vec<Id> = vt.into_iter().chain(at_track).collect();
        if targets.is_empty() {
            return vec![];
        }
        let on = |p: &Project, tracks: &[Id], frame: i64| -> Vec<Id> {
            p.clips.iter().filter(|c| tracks.contains(&c.track) && c.start < frame && frame < c.end()).map(|c| c.id).collect()
        };
        match mode {
            EditMode::Insert => {
                let open: Vec<Id> = self.tracks.iter().filter(|t| !t.locked).map(|t| t.id).collect();
                let cut = on(self, &open, at);
                self.split(&cut, at);
                for c in self.clips.iter_mut().filter(|c| open.contains(&c.track) && c.start >= at) {
                    c.start += len;
                }
            }
            EditMode::Overwrite => {
                for edge in [at, at + len] {
                    let cut = on(self, &targets, edge);
                    self.split(&cut, edge);
                }
                self.clips.retain(|c| !(targets.contains(&c.track) && c.start >= at && c.end() <= at + len));
            }
        }
        let link = if targets.len() > 1 { Some(self.new_id()) } else { None };
        let mut ids = vec![];
        for t in targets {
            let id = self.new_id();
            let mut clip = Clip::new(id, asset_id, t, at, src_in, len);
            clip.link = link;
            self.clips.push(clip);
            ids.push(id);
        }
        ids
    }

    /// Split the given clips at `frame`. Returns the ids of the new right-hand halves.
    pub fn split(&mut self, ids: &[Id], frame: i64) -> Vec<Id> {
        let mut new_links: Vec<(Id, Id)> = vec![];
        let mut out = vec![];
        for &id in ids {
            let Some(orig) = self.clip(id).cloned() else { continue };
            if frame <= orig.start || frame >= orig.end() {
                continue;
            }
            let still = self.is_still(&orig);
            let mut right = orig.trimmed(true, frame, still);
            right.id = self.new_id();
            right.fade_in = 0;
            right.transition = None;
            if let Some(link) = orig.link {
                let new_link = match new_links.iter().find(|(old, _)| *old == link) {
                    Some((_, n)) => *n,
                    None => {
                        let n = self.new_id();
                        new_links.push((link, n));
                        n
                    }
                };
                right.link = Some(new_link);
            }
            let left = self.clip_mut(id).unwrap();
            *left = orig.trimmed(false, frame, still);
            left.fade_out = 0;
            out.push(right.id);
            self.clips.push(right);
        }
        out
    }

    pub fn remove(&mut self, ids: &[Id]) {
        self.clips.retain(|c| !ids.contains(&c.id));
    }

    /// Remove clips and close the gaps they leave on their tracks.
    pub fn ripple_delete(&mut self, ids: &[Id]) {
        let mut gone: Vec<Clip> = self.clips.iter().filter(|c| ids.contains(&c.id)).cloned().collect();
        gone.sort_by_key(|c| std::cmp::Reverse(c.start));
        self.remove(ids);
        for g in gone {
            for c in self.clips.iter_mut().filter(|c| c.track == g.track && c.start >= g.end()) {
                c.start -= g.len;
            }
        }
    }

    /// Change the frame rate, keeping every clip at the same point in time.
    pub fn set_fps(&mut self, fps: f64) {
        let k = fps / self.fps;
        for c in &mut self.clips {
            let end = ((c.end() as f64) * k).round() as i64;
            c.start = ((c.start as f64) * k).round() as i64;
            c.len = (end - c.start).max(1);
            c.src_in = ((c.src_in as f64) * k).round() as i64;
            c.fade_in = ((c.fade_in as f64) * k).round() as i64;
            c.fade_out = ((c.fade_out as f64) * k).round() as i64;
            for key in &mut c.keys {
                key.t = ((key.t as f64) * k).round() as i64;
            }
            if let Some(t) = &mut c.transition {
                t.len = (((t.len as f64) * k).round() as i64).max(1);
            }
        }
        for (a, b) in self.marks.values_mut() {
            *a = ((*a as f64) * k).round() as i64;
            *b = (((*b as f64) * k).round() as i64).max(*a + 1);
        }
        self.fps = fps;
    }

    pub fn timecode(&self, frame: i64) -> String {
        let fps = self.fps.round().max(1.0) as i64;
        let f = frame.max(0);
        let s = f / fps;
        format!("{:02}:{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60, f % fps)
    }
}

/// Frame rate as an exact rational for FFmpeg.
pub fn fps_rational(fps: f64) -> (u32, u32) {
    for (n, d) in [(24000u32, 1001u32), (30000, 1001), (60000, 1001)] {
        if (fps - n as f64 / d as f64).abs() < 0.005 {
            return (n, d);
        }
    }
    if (fps - fps.round()).abs() < 1e-6 {
        (fps.round() as u32, 1)
    } else {
        ((fps * 1000.0).round() as u32, 1000)
    }
}

#[derive(Default)]
pub struct History {
    undo: Vec<Project>,
    redo: Vec<Project>,
}

impl History {
    pub fn push(&mut self, p: &Project) {
        self.undo.push(p.clone());
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }
    pub fn undo(&mut self, cur: &mut Project) -> bool {
        match self.undo.pop() {
            Some(p) => {
                self.redo.push(std::mem::replace(cur, p));
                true
            }
            None => false,
        }
    }
    pub fn redo(&mut self, cur: &mut Project) -> bool {
        match self.redo.pop() {
            Some(p) => {
                self.undo.push(std::mem::replace(cur, p));
                true
            }
            None => false,
        }
    }
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_with_av() -> (Project, Id) {
        let mut p = Project::default();
        let id = p.new_id();
        p.assets.push(Asset {
            id,
            path: "a.mp4".into(),
            name: "a".into(),
            duration: 10.0,
            width: 1920,
            height: 1080,
            fps: 30.0,
            has_video: true,
            has_audio: true,
            is_image: false,
        });
        (p, id)
    }

    #[test]
    fn insert_creates_linked_pair() {
        let (mut p, a) = project_with_av();
        let ids = p.insert_asset(a, 0, None);
        assert_eq!(ids.len(), 2);
        assert_eq!(p.duration(), 300);
        assert_eq!(p.group(ids[0]).len(), 2);
        // A second insert at the same spot must not overlap anything.
        p.insert_asset(a, 0, None);
        for t in &p.tracks {
            let mut cs: Vec<_> = p.clips.iter().filter(|c| c.track == t.id).collect();
            cs.sort_by_key(|c| c.start);
            assert!(cs.windows(2).all(|w| w[0].end() <= w[1].start));
        }
    }

    #[test]
    fn split_keeps_source_continuous_and_relinks() {
        let (mut p, a) = project_with_av();
        let ids = p.insert_asset(a, 0, None);
        let right = p.split(&ids, 100);
        assert_eq!(right.len(), 2);
        let l = p.clip(ids[0]).unwrap();
        let r = p.clip(right[0]).unwrap();
        assert_eq!((l.start, l.len), (0, 100));
        assert_eq!((r.start, r.len, r.src_in), (100, 200, 100));
        assert_ne!(l.link, r.link);
        assert_eq!(p.group(right[0]).len(), 2);
        assert!(p.split(&ids, 0).is_empty());
    }

    #[test]
    fn ripple_delete_closes_gap() {
        let (mut p, a) = project_with_av();
        let ids = p.insert_asset(a, 0, None);
        let right = p.split(&ids, 100);
        let right2 = p.split(&right, 200);
        p.ripple_delete(&right);
        assert_eq!(p.duration(), 200);
        assert_eq!(p.clip(right2[0]).unwrap().start, 100);
    }

    #[test]
    fn undo_redo_round_trip() {
        let (mut p, a) = project_with_av();
        let mut h = History::default();
        let before = p.clone();
        h.push(&p);
        p.insert_asset(a, 0, None);
        let after = p.clone();
        assert!(h.undo(&mut p));
        assert_eq!(p, before);
        assert!(h.redo(&mut p));
        assert_eq!(p, after);
    }

    #[test]
    fn keyframes_interpolate_and_survive_a_split() {
        let (mut p, a) = project_with_av();
        let ids = p.insert_asset(a, 100, None);
        let c = p.clip_mut(ids[0]).unwrap();
        c.set_key(Prop::Scale, 0, 1.0);
        c.set_key(Prop::Scale, 100, 2.0);
        assert_eq!(c.value(Prop::Scale, 150), 1.5);
        assert_eq!(c.value(Prop::Scale, 50), 1.0);
        assert_eq!(c.value(Prop::Scale, 900), 2.0);
        assert_eq!(c.value(Prop::Opacity, 150), 1.0);
        c.set_value(Prop::Scale, 150, 3.0);
        assert!(c.key_at(Prop::Scale, 50));
        c.remove_key(Prop::Scale, 50);
        let right = p.split(&ids, 150);
        // The animation reads the same on both sides of the cut.
        assert_eq!(p.clip(ids[0]).unwrap().value(Prop::Scale, 149), p.clip(right[0]).unwrap().value(Prop::Scale, 149));
        assert_eq!(p.clip(right[0]).unwrap().value(Prop::Scale, 175), 1.75);
        assert_eq!(p.render_layers(175)[0].clip.scale, 1.75);
    }

    #[test]
    fn easing_shapes_the_move_between_keys() {
        let mut c = Clip::new(1, 1, 1, 0, 0, 200);
        c.set_key(Prop::Scale, 0, 0.0);
        c.set_key(Prop::Scale, 100, 1.0);
        let mut at = |ease: Ease, frame: i64| {
            c.keys[0].ease = ease;
            c.value(Prop::Scale, frame)
        };
        assert_eq!(at(Ease::Linear, 25), 0.25);
        assert!(at(Ease::EaseIn, 25) < 0.1);
        assert!(at(Ease::EaseOut, 25) > 0.5);
        assert_eq!(at(Ease::EaseInOut, 50), 0.5);
        assert!(at(Ease::EaseInOut, 25) < 0.25 && at(Ease::EaseInOut, 75) > 0.75);
        assert_eq!((at(Ease::Hold, 99), at(Ease::Hold, 100)), (0.0, 1.0));
        for e in Ease::ALL.into_iter().filter(|e| *e != Ease::Hold) {
            assert_eq!((e.apply(0.0), e.apply(1.0)), (0.0, 1.0));
        }
        // A key added later picks up the easing of the one before it, and old files default to linear.
        c.keys[0].ease = Ease::EaseOut;
        c.set_key(Prop::Scale, 50, 0.5);
        assert_eq!(c.keys[1].ease, Ease::EaseOut);
        let old: Key = serde_json::from_str(r#"{"prop":"Scale","t":0,"v":1.0}"#).unwrap();
        assert_eq!(old.ease, Ease::Linear);
    }

    #[test]
    fn speed_changes_length_and_source_mapping() {
        let (mut p, a) = project_with_av();
        let ids = p.insert_asset(a, 0, None);
        p.clip_mut(ids[0]).unwrap().set_key(Prop::Scale, 100, 2.0);
        p.set_speed(ids[0], 2.0);
        // Picture and linked sound both halve in length and stay aligned.
        for id in &ids {
            let c = p.clip(*id).unwrap();
            assert_eq!((c.len, c.speed), (150, 2.0));
        }
        assert_eq!(p.clip(ids[0]).unwrap().keys[0].t, 50);
        assert_eq!(p.render_layers(60)[0].src, 120);
        // Splitting a fast clip continues from the right source frame.
        let right = p.split(&ids, 100);
        assert_eq!(p.clip(right[0]).unwrap().src_in, 200);
        assert_eq!(p.render_layers(110)[0].src, 220);
        // Slowing down is limited by the next clip on the track.
        p.set_speed(ids[0], 0.5);
        assert_eq!(p.clip(ids[0]).unwrap().len, 100);
        p.remove(&right);
        p.set_speed(ids[0], 0.25);
        assert_eq!(p.clip(ids[0]).unwrap().len, 200);
        // Projects saved before speed existed load at normal speed with no effects.
        let mut json = serde_json::to_value(Clip::new(1, 1, 1, 0, 0, 10)).unwrap();
        json.as_object_mut().unwrap().remove("speed");
        json.as_object_mut().unwrap().remove("effects");
        let old: Clip = serde_json::from_value(json).unwrap();
        assert_eq!((old.speed, old.effects), (1.0, Effects::default()));
    }

    #[test]
    fn reverse_and_ramps_map_the_source() {
        let (mut p, a) = project_with_av();
        let ids = p.insert_asset(a, 0, None);
        let len = p.clip(ids[0]).unwrap().len;
        // Reversed: the first frame shows the last source frame, the last shows the in point.
        p.clip_mut(ids[0]).unwrap().reverse = true;
        p.sync_retime(ids[0]);
        assert!(p.clip(ids[1]).unwrap().reverse);
        assert_eq!(p.render_layers(0)[0].src, len - 1);
        assert_eq!(p.render_layers(len - 1)[0].src, 0);
        // Splitting keeps every frame on the same source frame; the first half holds the later media.
        let right = p.split(&ids, 100);
        assert_eq!((p.clip(ids[0]).unwrap().src_in, p.clip(right[0]).unwrap().src_in), (len - 100, 0));
        assert_eq!(p.render_layers(99)[0].src, len - 100);
        assert_eq!(p.render_layers(100)[0].src, len - 101);
        // Trimming the end of a reversed clip gives up the earliest media.
        let c = p.clip(right[0]).unwrap().trimmed(false, 150, false);
        assert_eq!((c.len, c.src_in), (50, len - 150));
        // Extending its start reaches later media, which runs out one frame past the original end.
        assert!(p.fits_source(&c.trimmed(true, 0, false)) && !p.fits_source(&c.trimmed(true, -1, false)));

        // A ramp from 100% to 300% over 20 frames, then holding 300%.
        let mut c = Clip::new(1, a, 1, 10, 5, 100);
        c.set_key(Prop::Speed, 0, 1.0);
        c.set_key(Prop::Speed, 20, 3.0);
        assert!((c.offset(10) - 14.5).abs() < 1e-3);
        assert!((c.offset(30) - (39.0 + 30.0)).abs() < 1e-3);
        assert_eq!(c.source_frame(10 + 30), 5 + 69);
        // Trimming the start keeps later frames on the same source frames. (A cut where the ramp has
        // played a fractional number of frames can shift the rest by up to half a frame.)
        let t = c.trimmed(true, 30, false);
        assert_eq!(t.source_frame(40), c.source_frame(40));
        assert_eq!(c.offsets(0, 30)[30], c.offset(30));
    }

    #[test]
    fn transition_blends_adjacent_clips() {
        let (mut p, a) = project_with_av();
        let ids = p.insert_asset(a, 0, None);
        let right = p.split(&ids, 150);
        let v = right.iter().copied().find(|i| p.clip(*i).unwrap().track == p.tracks[1].id).unwrap();
        p.clip_mut(v).unwrap().transition = Some(Transition { kind: TransitionKind::Dissolve, len: 20 });
        assert_eq!(p.transition_window(p.clip(v).unwrap()), Some((140, 20, Some(ids[0]))));
        assert_eq!(p.render_layers(139).len(), 1);
        let mid = p.render_layers(150);
        assert_eq!(mid.len(), 2);
        assert_eq!(mid[0].clip.id, ids[0]);
        assert!((mid[1].clip.opacity - 0.525).abs() < 1e-4);
        // Both sides keep playing their own source through the overlap.
        assert_eq!((mid[0].src, mid[1].src), (150, 150));
        assert_eq!(p.render_layers(145)[1].src, 145);
        assert_eq!(p.render_layers(160).len(), 1);
        // Dip to black shows one side at a time.
        p.clip_mut(v).unwrap().transition = Some(Transition { kind: TransitionKind::DipToBlack, len: 20 });
        assert_eq!(p.render_layers(142).len(), 1);
        assert!(p.render_layers(142)[0].fx.gain < 1.0);
    }

    #[test]
    fn titles_get_their_own_track_space() {
        let (mut p, a) = project_with_av();
        p.insert_asset(a, 0, None);
        let t = p.add_title(10);
        let clip = p.clip(t).unwrap();
        assert!(clip.title.is_some() && p.is_still(clip));
        assert_eq!(p.render_layers(20).len(), 2);
        assert_eq!(p.render_layers(20)[1].clip.id, t);
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Project>(&json).unwrap(), p);
    }

    #[test]
    fn fps_change_preserves_time() {
        let (mut p, a) = project_with_av();
        p.insert_asset(a, 30, None);
        p.set_fps(60.0);
        assert_eq!(p.clips[0].start, 60);
        assert_eq!(p.clips[0].len, 600);
        assert_eq!(fps_rational(24000.0 / 1001.0), (24000, 1001));
    }
    #[test]
    fn marks_choose_what_goes_to_the_timeline() {
        let mut p = Project::default();
        let a = p.new_id();
        p.assets.push(Asset {
            id: a,
            path: "a.mp4".into(),
            name: "a".into(),
            duration: 10.0,
            width: 1920,
            height: 1080,
            fps: 30.0,
            has_video: true,
            has_audio: true,
            is_image: false,
        });
        assert_eq!(p.marked(p.asset(a).unwrap()), (0, 300));
        p.set_mark(a, false, 60);
        p.set_mark(a, true, 149);
        assert_eq!(p.marked(p.asset(a).unwrap()), (60, 150));
        let ids = p.insert_asset(a, 0, None);
        assert_eq!(ids.len(), 2);
        for id in &ids {
            let c = p.clip(*id).unwrap();
            assert_eq!((c.start, c.src_in, c.len), (0, 60, 90));
        }
        // An in point after the out point starts a new range that runs to the end.
        p.set_mark(a, false, 200);
        assert_eq!(p.marked(p.asset(a).unwrap()), (200, 300));
        // An out point before the in point runs from the start.
        p.set_mark(a, true, 100);
        assert_eq!(p.marked(p.asset(a).unwrap()), (0, 101));
        // Marking the whole clip is the same as no marks.
        p.set_mark(a, true, 299);
        assert!(p.marks.is_empty());
        // The viewing project shows the whole asset whatever is marked.
        p.set_mark(a, false, 60);
        let v = p.source_view(a).unwrap();
        assert_eq!(v.duration(), 300);
        assert_eq!(v.clips.len(), 2);
        assert!(v.clips.iter().all(|c| c.src_in == 0));
        // Marks follow a frame rate change.
        p.set_fps(60.0);
        assert_eq!(p.marked(p.asset(a).unwrap()), (120, 600));
    }
    #[test]
    fn insert_and_overwrite_edits() {
        let mut p = Project::default();
        let a = p.new_id();
        p.assets.push(Asset {
            id: a,
            path: "a.mp4".into(),
            name: "a".into(),
            duration: 10.0,
            width: 1920,
            height: 1080,
            fps: 30.0,
            has_video: true,
            has_audio: true,
            is_image: false,
        });
        // The whole clip on V1 + A1, frames 0..300.
        let base = p.insert_asset(a, 0, None);
        let (v1, a1) = (p.clip(base[0]).unwrap().track, p.clip(base[1]).unwrap().track);
        let spans = |p: &Project, track: Id| {
            let mut v: Vec<(i64, i64, i64)> = p.clips.iter().filter(|c| c.track == track).map(|c| (c.start, c.end(), c.src_in)).collect();
            v.sort();
            v
        };
        p.set_mark(a, false, 60);
        p.set_mark(a, true, 89);

        // Insert 30 frames at 100: the clip under it is cut and its tail moves along.
        let mut q = p.clone();
        let ids = q.edit_asset(a, 100, EditMode::Insert);
        assert_eq!(ids.len(), 2);
        for t in [v1, a1] {
            assert_eq!(spans(&q, t), vec![(0, 100, 0), (100, 130, 60), (130, 330, 100)]);
        }
        assert_eq!(q.duration(), 330);
        // The new picture and sound are linked to each other and to nothing else.
        assert_eq!(q.group(ids[0]).len(), 2);

        // Overwrite 30 frames at 100: nothing moves, the middle is replaced.
        let mut q = p.clone();
        q.edit_asset(a, 100, EditMode::Overwrite);
        for t in [v1, a1] {
            assert_eq!(spans(&q, t), vec![(0, 100, 0), (100, 130, 60), (130, 300, 130)]);
        }
        assert_eq!(q.duration(), 300);

        // Overwrite swallows clips that lie wholly under it, and trims one it overlaps.
        let mut q = Project::default();
        q.assets = p.assets.clone();
        q.next_id = p.next_id;
        q.set_mark(a, false, 0);
        q.set_mark(a, true, 19);
        q.insert_asset(a, 0, None);
        q.insert_asset(a, 20, None);
        q.insert_asset(a, 40, None);
        q.marks.clear();
        q.set_mark(a, true, 29);
        q.edit_asset(a, 10, EditMode::Overwrite);
        assert_eq!(spans(&q, v1), vec![(0, 10, 0), (10, 40, 0), (40, 60, 0)]);

        // A locked track is left alone by an insert, and is not a target.
        let mut q = p.clone();
        q.tracks.iter_mut().find(|t| t.id == a1).unwrap().locked = true;
        let ids = q.edit_asset(a, 100, EditMode::Insert);
        assert_eq!(spans(&q, a1), vec![(0, 300, 0)]);
        assert_eq!(spans(&q, v1), vec![(0, 100, 0), (100, 130, 60), (130, 330, 100)]);
        assert!(ids.iter().all(|id| q.clip(*id).unwrap().track != a1));

        // Source patching: picture to V2, sound switched off.
        let mut q = p.clone();
        let v2 = q.tracks.iter().find(|t| t.kind == TrackKind::Video && t.id != v1).unwrap().id;
        assert_eq!((q.patched(TrackKind::Video), q.patched(TrackKind::Audio)), (Some(v1), Some(a1)));
        q.toggle_patch(v2);
        q.toggle_patch(a1);
        assert_eq!((q.patched(TrackKind::Video), q.patched(TrackKind::Audio)), (Some(v2), None));
        let ids = q.edit_asset(a, 100, EditMode::Overwrite);
        assert_eq!(ids.len(), 1);
        assert_eq!(spans(&q, v2), vec![(100, 130, 60)]);
        assert_eq!(spans(&q, v1), vec![(0, 300, 0)]);
        assert_eq!(spans(&q, a1), vec![(0, 300, 0)]);
        // A patched track that gets locked takes nothing; one that is deleted falls back to V1.
        q.tracks.iter_mut().find(|t| t.id == v2).unwrap().locked = true;
        assert_eq!(q.patched(TrackKind::Video), None);
        q.tracks.retain(|t| t.id != v2);
        assert_eq!(q.patched(TrackKind::Video), Some(v1));
    }
}
