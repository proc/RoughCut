//! Hardware-accelerated frame decoding through FFmpeg, and the background preview worker.

use crate::media;
use crate::model::{fps_rational, Asset, Id, Layer, Project, Title, TrackKind};
use crossbeam_channel::{unbounded, Receiver, Sender};
use std::collections::HashMap;
use std::io::Read;
use std::process::{Child, ChildStdout, Stdio};
use std::sync::Arc;

pub struct Frame {
    /// Unique per frame, so the compositor can tell whether a texture is already up to date.
    /// (A memory address would not do: a new frame can reuse a freed frame's address.)
    pub id: u64,
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

impl Frame {
    pub fn new(w: u32, h: u32, data: Vec<u8>) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), w, h, data }
    }
}

/// Size of an asset fitted inside a box, never upscaled, with even dimensions.
pub fn fit_dims(asset: &Asset, bound: (u32, u32)) -> (u32, u32) {
    let (aw, ah) = (asset.width.max(2) as f64, asset.height.max(2) as f64);
    let s = (bound.0 as f64 / aw).min(bound.1 as f64 / ah).min(1.0);
    let even = |v: f64| (((v / 2.0).round() as u32) * 2).max(2);
    (even(aw * s), even(ah * s))
}

/// One FFmpeg process producing consecutive RGBA frames for a clip: one per timeline frame,
/// already retimed to the clip's speed.
struct Stream {
    child: Child,
    out: ChildStdout,
    asset: Id,
    dims: (u32, u32),
    fps: f64,
    src_in: i64,
    speed: f32,
    /// Clip-relative timeline frame the pipe will deliver next.
    next: i64,
    last: Option<Arc<Frame>>,
    last_idx: i64,
    eof: bool,
    /// Opened on the software decoder for a fast first frame, though a hardware one is available.
    soft: bool,
    /// Consecutive requests that read on by a frame or two: a sign of playback, not scrubbing.
    steady: u32,
}

/// What to decode for a clip at one timeline frame.
#[derive(Clone, Copy)]
pub struct Want {
    /// Timeline frames since the clip's start.
    pub rel: i64,
    pub src_in: i64,
    pub speed: f32,
}

impl Stream {
    fn open(asset: &Asset, want: Want, fps: f64, dims: (u32, u32), hw: Option<&str>) -> Option<Stream> {
        let (n, d) = fps_rational(fps);
        let seconds = ((want.src_in as f64 + want.rel as f64 * want.speed as f64) / fps).max(0.0);
        let retime = if want.speed == 1.0 { String::new() } else { format!("setpts=PTS/{},", want.speed) };
        let mut c = media::command(media::ffmpeg());
        c.args(["-hide_banner", "-loglevel", "error"]);
        if let Some(hw) = hw {
            c.args(["-hwaccel", hw]);
        }
        c.args(["-ss", &format!("{seconds:.6}")])
            .arg("-i")
            .arg(&asset.path)
            .args(["-an", "-sn", "-vf"])
            .arg(format!("{retime}fps={n}/{d},scale={}:{}:flags=bilinear", dims.0, dims.1))
            .args(["-pix_fmt", "rgba", "-f", "rawvideo", "-"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = c.spawn().ok()?;
        let out = child.stdout.take()?;
        Some(Stream {
            child,
            out,
            asset: asset.id,
            dims,
            fps,
            src_in: want.src_in,
            speed: want.speed,
            next: want.rel,
            last: None,
            last_idx: i64::MIN,
            eof: false,
            soft: false,
            steady: 0,
        })
    }

    fn read(&mut self) -> Option<Frame> {
        let mut data = vec![0u8; (self.dims.0 * self.dims.1 * 4) as usize];
        self.out.read_exact(&mut data).ok()?;
        Some(Frame::new(self.dims.0, self.dims.1, data))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Serves decoded frames for clips, keeping one sequential stream per clip so playback
/// reads straight through and only seeks (restarts FFmpeg) on a jump.
pub struct Provider {
    streams: HashMap<Id, Stream>,
    images: HashMap<(Id, u32, u32), Arc<Frame>>,
    /// Rasterized titles by clip, re-rendered when the text, style or size changes.
    titles: HashMap<Id, (Title, (u32, u32), Arc<Frame>)>,
    /// Decoded runs of frames for reversed clips, which are read back to front.
    reversed: HashMap<Id, Reversed>,
    /// Hardware streams opened a little ahead of clips playing on the software decoder, which
    /// take over when playback reaches them.
    upgrades: HashMap<Id, Stream>,
    /// How many clips have been handed over to the hardware decoder.
    pub handovers: u32,
    hw: Option<String>,
    /// Favour a fast first frame over decoding throughput: set for the preview, not for export.
    quick: bool,
}

/// Consecutive source frames `start..start + frames.len()` of one asset.
struct Chunk {
    asset: Id,
    dims: (u32, u32),
    fps: f64,
    start: i64,
    /// Frames asked for; fewer are held when the media ends early.
    len: i64,
    frames: Vec<Arc<Frame>>,
}

impl Chunk {
    fn covers(&self, src: i64) -> bool {
        src >= self.start && src < self.start + self.len
    }
}

/// What is held for one reversed clip: the run being shown, and the run before it on its way
/// (described by a `Chunk` without frames until the decode thread delivers it).
#[derive(Default)]
struct Reversed {
    chunk: Option<Chunk>,
    ahead: Option<(Chunk, Receiver<Chunk>)>,
}

fn is_hd(asset: &Asset) -> bool {
    asset.width as u64 * asset.height as u64 <= 1920 * 1088
}

/// Frames per run for a reversed clip: about 160 MB at most.
fn reverse_run(dims: (u32, u32)) -> i64 {
    ((160usize << 20) / (dims.0 as usize * dims.1 as usize * 4)).clamp(4, 30) as i64
}

fn decode_run(asset: &Asset, start: i64, len: i64, fps: f64, dims: (u32, u32), hw: Option<&str>) -> Chunk {
    let mut frames = Vec::with_capacity(len as usize);
    if let Some(mut stream) = Stream::open(asset, Want { rel: start, src_in: 0, speed: 1.0 }, fps, dims, hw) {
        while (frames.len() as i64) < len {
            match stream.read() {
                Some(f) => frames.push(Arc::new(f)),
                None => break,
            }
        }
    }
    Chunk { asset: asset.id, dims, fps, start, len, frames }
}

fn decode_run_later(asset: &Asset, start: i64, len: i64, fps: f64, dims: (u32, u32), hw: Option<String>) -> (Chunk, Receiver<Chunk>) {
    let (tx, rx) = crossbeam_channel::bounded(1);
    let source = asset.clone();
    std::thread::spawn(move || {
        // If the run is no longer wanted the receiver is gone and the result is dropped.
        let _ = tx.send(decode_run(&source, start, len, fps, dims, hw.as_deref()));
    });
    (Chunk { asset: asset.id, dims, fps, start, len, frames: vec![] }, rx)
}

impl Provider {
    pub fn new() -> Self {
        Self { streams: HashMap::new(), images: HashMap::new(), titles: HashMap::new(), reversed: HashMap::new(), upgrades: HashMap::new(), handovers: 0, hw: media::caps().decode.clone(), quick: false }
    }

    /// A provider for interactive use, where seeks and scrubs should answer quickly.
    pub fn for_preview() -> Self {
        Self { quick: true, ..Self::new() }
    }

    /// The decoder for a stream opened because a frame is wanted right now. A hardware decoder
    /// takes far longer to start (about 0.4 s measured with VideoToolbox) than a software one,
    /// and HD video decodes comfortably in software, so the preview starts media up to 1080p there.
    /// Streams warmed up ahead of a cut have time to spare and still use the hardware.
    fn cold_hw(&self, asset: &Asset) -> Option<String> {
        if self.quick && is_hd(asset) {
            None
        } else {
            self.hw.clone()
        }
    }

    fn image(&mut self, asset: &Asset, dims: (u32, u32)) -> Option<Arc<Frame>> {
        let key = (asset.id, dims.0, dims.1);
        if let Some(f) = self.images.get(&key) {
            return Some(f.clone());
        }
        let out = media::command(media::ffmpeg())
            .args(["-v", "error", "-i"])
            .arg(&asset.path)
            .args(["-frames:v", "1", "-vf"])
            .arg(format!("scale={}:{}", dims.0, dims.1))
            .args(["-pix_fmt", "rgba", "-f", "rawvideo", "-"])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if out.stdout.len() != (dims.0 * dims.1 * 4) as usize {
            return None;
        }
        let f = Arc::new(Frame::new(dims.0, dims.1, out.stdout));
        self.images.insert(key, f.clone());
        Some(f)
    }

    /// The frame of `asset` a clip shows at `want`. `key` identifies the stream (clip id).
    pub fn get(&mut self, key: Id, asset: &Asset, want: Want, fps: f64, dims: (u32, u32)) -> Option<Arc<Frame>> {
        if asset.is_image {
            return self.image(asset, dims);
        }
        let reuse = match self.streams.get(&key) {
            Some(s)
                if s.asset == asset.id && s.dims == dims && s.fps == fps && s.src_in == want.src_in && s.speed == want.speed =>
            {
                if s.last_idx == want.rel || (s.eof && want.rel >= s.next) {
                    return s.last.clone();
                }
                // Reading forward a little is cheaper than restarting the decoder.
                !s.eof && want.rel >= s.next && want.rel - s.next <= 60
            }
            _ => false,
        };
        if !reuse {
            self.streams.remove(&key);
            self.upgrades.remove(&key);
            let hw = self.cold_hw(asset);
            let mut s = Stream::open(asset, want, fps, dims, hw.as_deref())?;
            s.soft = hw.is_none() && self.hw.is_some();
            self.streams.insert(key, s);
        } else if self.upgrades.get(&key).is_some_and(|u| want.rel >= u.next) {
            // Playback has reached the hardware stream opened ahead of it: carry on from there.
            if let (Some(mut up), Some(old)) = (self.upgrades.remove(&key), self.streams.remove(&key)) {
                // If the media ends before the hand-over point, the last picture still holds.
                up.last = old.last.clone();
                self.streams.insert(key, up);
                self.handovers += 1;
            }
        }
        let s = self.streams.get_mut(&key)?;
        let before = s.next;
        while s.next <= want.rel {
            match s.read() {
                Some(f) => {
                    s.last = Some(Arc::new(f));
                    s.last_idx = s.next;
                    s.next += 1;
                }
                None => {
                    s.eof = true;
                    break;
                }
            }
        }
        s.steady = if s.next - before <= 3 { s.steady + 1 } else { 0 };
        // A clip that started in software and is now playing steadily gets a hardware stream
        // opened about a second ahead. That is longer than the hardware decoder takes to start,
        // so the switch costs no wait.
        if s.soft && s.steady >= 8 && !s.eof {
            s.soft = false;
            let ahead = Want { rel: s.next + fps.ceil() as i64, ..want };
            if let Some(up) = Stream::open(asset, ahead, fps, dims, self.hw.as_deref()) {
                self.upgrades.insert(key, up);
            }
        }
        s.last.clone()
    }

    /// A source frame of a reversed clip. Video can only be decoded forwards, so a run of frames
    /// ending at the one wanted is decoded at once and served back to front, while the run before
    /// it is decoded on another thread so playback does not wait at the join.
    fn get_reverse(&mut self, key: Id, asset: &Asset, src: i64, fps: f64, dims: (u32, u32)) -> Option<Arc<Frame>> {
        if asset.is_image {
            return self.image(asset, dims);
        }
        self.streams.remove(&key);
        self.upgrades.remove(&key);
        let run = reverse_run(dims);
        let hw = self.reverse_hw(asset);
        let r = self.reversed.entry(key).or_default();
        let same = |c: &Chunk| c.asset == asset.id && c.dims == dims && c.fps == fps;
        if !r.chunk.as_ref().is_some_and(|c| same(c) && c.covers(src)) {
            let ready = match r.ahead.take() {
                Some((plan, rx)) if same(&plan) && plan.covers(src) => rx.recv().ok(),
                _ => None,
            };
            r.chunk = Some(ready.unwrap_or_else(|| {
                let start = (src - run + 1).max(0);
                decode_run(asset, start, src - start + 1, fps, dims, hw.as_deref())
            }));
        }
        let c = r.chunk.as_ref()?;
        if c.start > 0 && !r.ahead.as_ref().is_some_and(|(plan, _)| same(plan) && plan.start + plan.len == c.start) {
            let start = (c.start - run).max(0);
            r.ahead = Some(decode_run_later(asset, start, c.start - start, fps, dims, hw));
        }
        c.frames.get((src - c.start) as usize).or(c.frames.last()).cloned()
    }

    /// The decoder for a reversed clip's runs. Each run is a fresh, short decode, and a hardware
    /// decoder takes longer to start than it saves on 30 frames of HD video, so media up to 1080p
    /// is decoded in software, in export as well as preview.
    fn reverse_hw(&self, asset: &Asset) -> Option<String> {
        if is_hd(asset) {
            None
        } else {
            self.hw.clone()
        }
    }

    /// Begin decoding the first run of a reversed clip that is about to play.
    pub fn prewarm_reverse(&mut self, key: Id, asset: &Asset, src: i64, fps: f64, dims: (u32, u32)) {
        if asset.is_image || self.reversed.contains_key(&key) {
            return;
        }
        let start = (src - reverse_run(dims) + 1).max(0);
        let ahead = decode_run_later(asset, start, src - start + 1, fps, dims, self.reverse_hw(asset));
        self.reversed.insert(key, Reversed { chunk: None, ahead: Some(ahead) });
    }

    /// Start a decoder for a clip that is about to play so the cut does not stall.
    pub fn prewarm(&mut self, key: Id, asset: &Asset, want: Want, fps: f64, dims: (u32, u32)) {
        if asset.is_image || self.streams.contains_key(&key) {
            return;
        }
        if let Some(s) = Stream::open(asset, want, fps, dims, self.hw.as_deref()) {
            self.streams.insert(key, s);
        }
    }

    pub fn retain(&mut self, keep: &[Id]) {
        self.streams.retain(|k, _| keep.contains(k));
        self.titles.retain(|k, _| keep.contains(k));
        self.upgrades.retain(|k, _| keep.contains(k));
        self.reversed.retain(|k, _| keep.contains(k));
    }

    fn title(&mut self, clip: Id, title: &Title, dims: (u32, u32)) -> Arc<Frame> {
        if let Some((t, d, f)) = self.titles.get(&clip) {
            if t == title && *d == dims {
                return f.clone();
            }
        }
        let f = Arc::new(crate::title::rasterize(title, dims));
        self.titles.insert(clip, (title.clone(), dims, f.clone()));
        f
    }

    /// Decode everything visible at a timeline frame, bottom layer first.
    pub fn layers(&mut self, project: &Project, frame: i64, bound: (u32, u32)) -> Vec<(Layer, Arc<Frame>)> {
        let mut out = vec![];
        for layer in project.render_layers(frame) {
            let decoded = if let Some(title) = &layer.clip.title {
                Some(self.title(layer.clip.id, title, bound))
            } else {
                project
                    .asset(layer.clip.asset)
                    .filter(|a| a.has_video)
                    .and_then(|a| {
                        let (id, dims) = (layer.clip.id, fit_dims(a, bound));
                        if layer.clip.reverse {
                            return self.get_reverse(id, a, layer.src, project.fps, dims);
                        }
                        self.reversed.remove(&id);
                        // A ramped clip is read at normal speed and asked for the frames it needs.
                        let want = if layer.direct {
                            Want { rel: layer.src, src_in: 0, speed: 1.0 }
                        } else {
                            Want { rel: layer.rel, src_in: layer.clip.src_in, speed: layer.clip.speed }
                        };
                        self.get(id, a, want, project.fps, dims)
                    })
            };
            if let Some(f) = decoded {
                out.push((layer, f));
            }
        }
        out
    }
}

pub struct PreviewRequest {
    pub project: Arc<Project>,
    pub frame: i64,
    pub playing: bool,
    /// Preview render size; layers are decoded to fit inside it.
    pub bound: (u32, u32),
}

pub struct PreviewResult {
    pub frame: i64,
    pub layers: Vec<(Layer, Arc<Frame>)>,
}

/// Spawn the preview decode thread. It always works on the newest request and drops stale ones.
pub fn spawn_preview(ctx: eframe::egui::Context) -> (Sender<PreviewRequest>, Receiver<PreviewResult>) {
    let (req_tx, req_rx) = unbounded::<PreviewRequest>();
    let (res_tx, res_rx) = unbounded::<PreviewResult>();
    std::thread::Builder::new()
        .name("preview-decode".into())
        .spawn(move || {
            let mut provider = Provider::for_preview();
            while let Ok(mut req) = req_rx.recv() {
                while let Ok(newer) = req_rx.try_recv() {
                    req = newer;
                }
                let p = &req.project;
                let layers = provider.layers(p, req.frame, req.bound);
                let mut keep: Vec<Id> = layers.iter().map(|(l, _)| l.clip.id).collect();
                if req.playing {
                    let horizon = req.frame + (p.fps * 1.5) as i64;
                    for c in &p.clips {
                        let visible = p.track(c.track).is_some_and(|t| t.kind == TrackKind::Video && !t.muted);
                        // A clip with a transition comes on screen before its own start.
                        let lead = p.lead_in(c);
                        if visible && c.start - lead > req.frame && c.start - lead <= horizon {
                            if let Some(asset) = p.asset(c.asset).filter(|a| a.has_video) {
                                if c.reverse {
                                    let first = c.source_frame(c.start - lead).clamp(0, (p.source_len(c) - 1).max(0));
                                    provider.prewarm_reverse(c.id, asset, first, p.fps, fit_dims(asset, req.bound));
                                    keep.push(c.id);
                                    continue;
                                }
                                let want = if c.has_ramp() {
                                    Want { rel: c.source_frame(c.start - lead).max(0), src_in: 0, speed: 1.0 }
                                } else {
                                    Want { rel: -lead, src_in: c.src_in, speed: c.speed }
                                };
                                provider.prewarm(c.id, asset, want, p.fps, fit_dims(asset, req.bound));
                                keep.push(c.id);
                            }
                        }
                    }
                }
                provider.retain(&keep);
                if res_tx.send(PreviewResult { frame: req.frame, layers }).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        })
        .expect("spawn preview thread");
    (req_tx, res_rx)
}
