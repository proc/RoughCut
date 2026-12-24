//! Audio decoding, mixing and real-time playback. The audio device is the master clock.

use crate::media;
use crate::model::{Clip, Ease, Id, Project, Prop, TrackKind, AUDIO_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

/// Sample frames per waveform peak (10 ms).
pub const PEAK_BLOCK: usize = 480;

pub struct AudioData {
    /// Interleaved stereo, 48 kHz.
    pub samples: Vec<f32>,
    pub peaks: Vec<f32>,
}

/// Decode a file's audio fully into memory.
pub fn decode_audio(path: &Path) -> Option<AudioData> {
    let out = media::command(media::ffmpeg())
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-vn", "-sn", "-ac", "2", "-ar", "48000", "-f", "f32le", "-"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let samples: Vec<f32> =
        out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    if samples.is_empty() {
        return None;
    }
    let peaks = samples.chunks(PEAK_BLOCK * 2).map(|c| c.iter().fold(0.0f32, |m, s| m.max(s.abs()))).collect();
    Some(AudioData { samples, peaks })
}

/// A clip resolved to sample positions, ready to mix.
#[derive(Clone)]
pub struct MixClip {
    data: Arc<AudioData>,
    /// The clip's own start and length. Fades and keyframes are measured from here.
    start: i64,
    len: i64,
    src_in: i64,
    /// Playback rate. The audio is resampled, so pitch rises and falls with speed.
    speed: f64,
    /// For reversed and ramped clips: the first clip-relative frame covered, the source sample
    /// position at each frame boundary from there on, and samples per frame.
    map: Option<(i64, Vec<f64>, f64)>,
    /// The span actually mixed, which reaches past the clip's edges during a crossfade.
    from: i64,
    to: i64,
    gain: f32,
    /// Volume keyframes as (sample offset from clip start, gain, easing); empty when not animated.
    env: Vec<(i64, f32, Ease)>,
    fade_in: i64,
    fade_out: i64,
    /// Crossfade windows as (first sample, length): fading in at the head, out at the tail.
    xfade_in: Option<(i64, i64)>,
    xfade_out: Option<(i64, i64)>,
}

pub fn build_mix(project: &Project, audio: &HashMap<Id, Arc<AudioData>>) -> Vec<MixClip> {
    let audible = |c: &Clip| project.track(c.track).is_some_and(|t| t.kind == TrackKind::Audio && !t.muted);
    let window = |c: &Clip| {
        project.transition_window(c).map(|(w0, len, a)| (project.frame_to_sample(w0), project.frame_to_sample(w0 + len), a))
    };
    let mut out = vec![];
    for c in project.clips.iter().filter(|c| audible(c)) {
        let Some(data) = audio.get(&c.asset) else { continue };
        let start = project.frame_to_sample(c.start);
        let end = project.frame_to_sample(c.end());
        let src_in = project.frame_to_sample(c.src_in);
        let (mut from, mut to) = (start, end);
        let retimed = c.reverse || c.has_ramp();
        // Fading in: start early, using the media before the clip's in point, as far as it exists.
        let xfade_in = window(c).map(|(w0, w1, _)| {
            from = if retimed { w0 } else { w0.max(start - (src_in as f64 / c.speed as f64) as i64) };
            (w0, w1 - w0)
        });
        // Fading out: the next clip on the track crossfades from this one, so keep playing through its window.
        let next = project.clips.iter().find(|b| b.track == c.track && b.start == c.end() && b.id != c.id);
        let xfade_out = next.and_then(window).filter(|(_, _, a)| *a == Some(c.id)).map(|(w0, w1, _)| {
            to = w1;
            (w0, w1 - w0)
        });
        let spf = AUDIO_RATE as f64 / project.fps;
        let map = retimed.then(|| {
            let first = ((from - start) as f64 / spf).floor() as i64 - 1;
            let last = ((to - start) as f64 / spf).ceil() as i64 + 1;
            let table = (first..=last).map(|rel| c.source_pos(rel) * spf).collect();
            (first, table, spf)
        });
        out.push(MixClip {
            data: data.clone(),
            start,
            len: end - start,
            src_in,
            speed: c.speed as f64,
            map,
            from,
            to,
            gain: c.volume,
            env: c
                .keys
                .iter()
                .filter(|k| k.prop == Prop::Volume)
                .map(|k| (project.frame_to_sample(k.t), k.v, k.ease))
                .collect(),
            fade_in: project.frame_to_sample(c.fade_in),
            fade_out: project.frame_to_sample(c.fade_out),
            xfade_in,
            xfade_out,
        });
    }
    out
}

/// Add the clips' audio for sample frames [pos, pos + out.len()/2) into `out` (interleaved stereo).
pub fn mix_into(clips: &[MixClip], pos: i64, out: &mut [f32]) {
    use std::f32::consts::FRAC_PI_2;
    let n = (out.len() / 2) as i64;
    for c in clips {
        let mut seg = 0usize;
        for t in pos.max(c.from)..(pos + n).min(c.to) {
            let rel = t - c.start;
            let at = match &c.map {
                Some((first, table, spf)) => {
                    let x = rel as f64 / spf - *first as f64;
                    let i = x.max(0.0) as usize;
                    if i + 1 >= table.len() {
                        continue;
                    }
                    table[i] + (table[i + 1] - table[i]) * (x - i as f64)
                }
                None => c.src_in as f64 + rel as f64 * c.speed,
            };
            if at < 0.0 {
                continue;
            }
            let s = at as usize * 2;
            let d = &c.data.samples;
            if s + 3 >= d.len() {
                // Past the end of the media. A reversed clip comes back into range later.
                if c.map.is_some() {
                    continue;
                }
                break;
            }
            let frac = (at - at.floor()) as f32;
            let mut g = c.gain;
            if !c.env.is_empty() {
                while seg + 1 < c.env.len() && c.env[seg + 1].0 <= rel {
                    seg += 1;
                }
                let (t0, v0, ease) = c.env[seg];
                g = match c.env.get(seg + 1) {
                    Some(&(t1, v1, _)) if rel >= t0 && t1 > t0 => {
                        v0 + (v1 - v0) * ease.apply((rel - t0) as f32 / (t1 - t0) as f32)
                    }
                    _ => v0,
                };
            }
            if rel >= 0 && rel < c.fade_in {
                g *= rel as f32 / c.fade_in as f32;
            }
            if rel < c.len && c.len - rel < c.fade_out {
                g *= (c.len - rel) as f32 / c.fade_out as f32;
            }
            // Equal-power curves keep the loudness steady through the crossfade.
            if let Some((w0, wl)) = c.xfade_in.filter(|(w0, wl)| t < w0 + wl) {
                g *= (((t - w0) as f32 / wl as f32).clamp(0.0, 1.0) * FRAC_PI_2).sin();
            }
            if let Some((w0, wl)) = c.xfade_out.filter(|(w0, _)| t >= *w0) {
                g *= (((t - w0) as f32 / wl as f32).clamp(0.0, 1.0) * FRAC_PI_2).cos();
            }
            let o = ((t - pos) * 2) as usize;
            out[o] += (d[s] + (d[s + 2] - d[s]) * frac) * g;
            out[o + 1] += (d[s + 1] + (d[s + 3] - d[s + 1]) * frac) * g;
        }
    }
}

pub struct Shared {
    pub clips: Vec<MixClip>,
    /// Playback position in 48 kHz sample frames.
    pub pos: f64,
    pub playing: bool,
    /// Transport speed; audio is only audible at 1x.
    pub rate: f64,
    /// Output peak level for the meter.
    pub level: f32,
}

pub struct Engine {
    pub shared: Arc<Mutex<Shared>>,
    /// False when no audio device could be opened; the app then drives the clock itself.
    pub has_device: bool,
    _stream: Option<cpal::Stream>,
}

impl Engine {
    pub fn new() -> Self {
        let shared = Arc::new(Mutex::new(Shared { clips: vec![], pos: 0.0, playing: false, rate: 1.0, level: 0.0 }));
        let stream = open_stream(shared.clone());
        Self { shared, has_device: stream.is_some(), _stream: stream }
    }
}

fn open_stream(shared: Arc<Mutex<Shared>>) -> Option<cpal::Stream> {
    let device = cpal::default_host().default_output_device()?;
    let supported = device.default_output_config().ok()?;
    let config: cpal::StreamConfig = supported.config();
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(&device, &config, shared),
        cpal::SampleFormat::I16 => build::<i16>(&device, &config, shared),
        cpal::SampleFormat::U16 => build::<u16>(&device, &config, shared),
        _ => None,
    }?;
    stream.play().ok()?;
    Some(stream)
}

fn build<T>(device: &cpal::Device, config: &cpal::StreamConfig, shared: Arc<Mutex<Shared>>) -> Option<cpal::Stream>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let ch = config.channels as usize;
    // The mix runs at 48 kHz and is resampled to whatever the device wants.
    let step = AUDIO_RATE as f64 / config.sample_rate.0 as f64;
    let mut scratch: Vec<f32> = vec![];
    device
        .build_output_stream(
            config,
            move |out: &mut [T], _| {
                let n = out.len() / ch;
                let silence = T::from_sample(0.0f32);
                let mut sh = shared.lock().unwrap();
                if !sh.playing || sh.rate != 1.0 {
                    out.fill(silence);
                    sh.level *= 0.8;
                    if sh.playing {
                        sh.pos = (sh.pos + n as f64 * step * sh.rate).max(0.0);
                    }
                    return;
                }
                let base = sh.pos.floor() as i64;
                let need = (n as f64 * step).ceil() as usize + 2;
                scratch.clear();
                scratch.resize(need * 2, 0.0);
                mix_into(&sh.clips, base, &mut scratch);
                let frac = sh.pos - base as f64;
                let mut peak = 0.0f32;
                for (i, frame) in out.chunks_mut(ch).enumerate() {
                    let p = frac + i as f64 * step;
                    let k = p as usize;
                    let f = (p - k as f64) as f32;
                    let l = (scratch[2 * k] * (1.0 - f) + scratch[2 * k + 2] * f).clamp(-1.0, 1.0);
                    let r = (scratch[2 * k + 1] * (1.0 - f) + scratch[2 * k + 3] * f).clamp(-1.0, 1.0);
                    peak = peak.max(l.abs()).max(r.abs());
                    if ch == 1 {
                        frame[0] = T::from_sample((l + r) * 0.5);
                    } else {
                        frame.fill(silence);
                        frame[0] = T::from_sample(l);
                        frame[1] = T::from_sample(r);
                    }
                }
                sh.pos += n as f64 * step;
                sh.level = peak.max(sh.level * 0.8);
            },
            |e| eprintln!("audio stream error: {e}"),
            None,
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Asset, Transition, TransitionKind};

    /// A project with one 10 s constant-level audio asset cut into two adjacent clips at frame 150.
    fn two_clips() -> (Project, HashMap<Id, Arc<AudioData>>, Id) {
        let mut p = Project::default();
        let id = p.new_id();
        p.assets.push(Asset {
            id,
            path: "tone.wav".into(),
            name: "tone".into(),
            duration: 10.0,
            width: 0,
            height: 0,
            fps: 0.0,
            has_video: false,
            has_audio: true,
            is_image: false,
        });
        let ids = p.insert_asset(id, 0, None);
        let right = p.split(&ids, 150);
        let data = AudioData { samples: vec![1.0; 48_000 * 10 * 2], peaks: vec![] };
        (p, HashMap::from([(id, Arc::new(data))]), right[0])
    }

    fn level_at(p: &Project, audio: &HashMap<Id, Arc<AudioData>>, frame: f64) -> f32 {
        let mut out = [0f32; 2];
        mix_into(&build_mix(p, audio), (frame * 1600.0) as i64, &mut out);
        out[0]
    }

    #[test]
    fn crossfade_overlaps_both_clips_at_equal_power() {
        let (mut p, audio, right) = two_clips();
        assert_eq!(level_at(&p, &audio, 150.0), 1.0);
        p.clip_mut(right).unwrap().transition = Some(Transition { kind: TransitionKind::Dissolve, len: 20 });
        // Outside the 140..160 window nothing changes.
        assert_eq!(level_at(&p, &audio, 100.0), 1.0);
        assert_eq!(level_at(&p, &audio, 200.0), 1.0);
        // In the middle both clips play at -3 dB each: identical signals sum to sqrt(2).
        assert!((level_at(&p, &audio, 150.0) - std::f32::consts::SQRT_2).abs() < 1e-3);
        // Near the edges one side dominates and the sum returns towards 1.
        assert!((level_at(&p, &audio, 140.0) - 1.0).abs() < 1e-3);
        let late = level_at(&p, &audio, 159.9);
        assert!(late > 1.0 && late < 1.02, "{late}");
    }

    #[test]
    fn crossfade_without_a_neighbour_is_a_fade_in() {
        let (mut p, audio, right) = two_clips();
        let left = p.clips.iter().find(|c| c.end() == 150).unwrap().id;
        p.remove(&[left]);
        p.clip_mut(right).unwrap().transition = Some(Transition { kind: TransitionKind::Dissolve, len: 20 });
        assert_eq!(level_at(&p, &audio, 149.0), 0.0);
        assert!(level_at(&p, &audio, 150.0) < 0.01);
        assert!((level_at(&p, &audio, 160.0) - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
        assert_eq!(level_at(&p, &audio, 171.0), 1.0);
    }

    #[test]
    fn speed_resamples_the_source() {
        let (mut p, _, right) = two_clips();
        // A ramp makes the source position audible: sample n has value n.
        let ramp: Vec<f32> = (0..48_000 * 10).flat_map(|n| [n as f32, n as f32]).collect();
        let asset = p.assets[0].id;
        let audio = HashMap::from([(asset, Arc::new(AudioData { samples: ramp, peaks: vec![] }))]);
        let src_in = p.clip(right).unwrap().src_in;
        assert_eq!(level_at(&p, &audio, 160.0), ((src_in + 10) * 1600) as f32);
        p.set_speed(right, 2.0);
        assert_eq!(level_at(&p, &audio, 160.0), ((src_in + 20) * 1600) as f32);
        p.set_speed(right, 0.5);
        assert_eq!(level_at(&p, &audio, 160.0), ((src_in + 5) * 1600) as f32);
    }

    #[test]
    fn reverse_and_ramps_follow_the_source() {
        let (mut p, _, right) = two_clips();
        // A ramp makes the source position audible: sample n has value n.
        let ramp: Vec<f32> = (0..48_000 * 10).flat_map(|n| [n as f32, n as f32]).collect();
        let asset = p.assets[0].id;
        let audio = HashMap::from([(asset, Arc::new(AudioData { samples: ramp, peaks: vec![] }))]);
        let (start, src_in, len) = p.clip(right).map(|c| (c.start, c.src_in, c.len)).unwrap();
        let at = |p: &Project, rel: i64| level_at(p, &audio, (start + rel) as f64);
        p.clip_mut(right).unwrap().reverse = true;
        assert_eq!(at(&p, 10), ((src_in + len - 10) * 1600) as f32);
        assert_eq!(at(&p, len - 1), ((src_in + 1) * 1600) as f32);
        // Speed rising from 100% to 300% over 20 frames: 14.5 source frames pass in the first 10.
        let c = p.clip_mut(right).unwrap();
        c.reverse = false;
        c.set_key(Prop::Speed, 0, 1.0);
        c.set_key(Prop::Speed, 20, 3.0);
        assert!((at(&p, 10) - (src_in as f32 + 14.5) * 1600.0).abs() < 2.0);
    }

    #[test]
    fn volume_keys_follow_their_easing() {
        let (mut p, audio, right) = two_clips();
        let c = p.clip_mut(right).unwrap();
        c.set_key(Prop::Volume, 0, 0.0);
        c.set_key(Prop::Volume, 100, 1.0);
        assert!((level_at(&p, &audio, 175.0) - 0.25).abs() < 1e-3);
        p.clip_mut(right).unwrap().keys[0].ease = Ease::Hold;
        assert_eq!(level_at(&p, &audio, 249.0), 0.0);
        assert_eq!(level_at(&p, &audio, 250.0), 1.0);
    }
}
