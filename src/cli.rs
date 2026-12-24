//! Command-line entry points: headless render and an end-to-end self test.

use crate::audio::{self, AudioData};
use crate::export::{self, ExportSettings};
use crate::media::{self, Codec};
use crate::model::{Id, Project, Prop, Transition, TransitionKind};
use crate::{decode, gpu};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

fn load_audio(project: &Project) -> HashMap<Id, Arc<AudioData>> {
    let mut map = HashMap::new();
    for a in project.assets.iter().filter(|a| a.has_audio) {
        if let Some(d) = audio::decode_audio(&a.path) {
            map.insert(a.id, Arc::new(d));
        }
    }
    map
}

fn render_project(project: &Project, out: &Path) -> Result<f64, String> {
    let caps = media::caps();
    if !caps.ffmpeg_found {
        return Err(caps.summary());
    }
    let (device, queue, gpu_name) = gpu::headless_device()?;
    println!("GPU: {gpu_name}");
    println!("{}", caps.summary());
    let codec = match out.extension().and_then(|e| e.to_str()) {
        Some("mov") => Codec::ProRes,
        _ => Codec::H264,
    };
    let settings = ExportSettings {
        path: out.to_path_buf(),
        codec,
        width: project.width,
        height: project.height,
        bitrate_mbps: 20,
        use_hw: true,
    };
    let done = AtomicU64::new(0);
    let t = std::time::Instant::now();
    export::run(project, &settings, device, queue, &load_audio(project), &done, &AtomicBool::new(false))?;
    let frames = done.load(Ordering::Relaxed) as f64;
    Ok(frames / t.elapsed().as_secs_f64())
}

pub fn render(project_path: &Path, out: &Path) -> i32 {
    let result = Project::load(project_path).and_then(|p| render_project(&p, out));
    match result {
        Ok(fps) => {
            println!("Rendered {} at {fps:.1} fps", out.display());
            0
        }
        Err(e) => {
            eprintln!("Render failed: {e}");
            1
        }
    }
}

fn make_clip(dir: &Path, name: &str, source: &str, tone: u32, secs: u32) -> Result<PathBuf, String> {
    let path = dir.join(name);
    let ok = media::command(media::ffmpeg())
        .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg(format!("{source}=size=1280x720:rate=30:duration={secs}"))
        .args(["-f", "lavfi", "-i"])
        .arg(format!("sine=frequency={tone}:duration={secs}"))
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
        .arg(&path)
        .stderr(Stdio::inherit())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if ok { Ok(path) } else { Err(format!("could not generate {name}")) }
}

fn selftest_inner() -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("roughcut-selftest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let a = make_clip(&dir, "a.mp4", "testsrc2", 440, 3)?;
    let b = make_clip(&dir, "b.mp4", "smptebars", 880, 2)?;

    let mut p = Project { width: 1280, height: 720, ..Project::default() };
    let mut ids = vec![];
    for path in [&a, &b] {
        let mut asset = media::probe(path)?;
        asset.id = p.new_id();
        ids.push(asset.id);
        p.assets.push(asset);
    }
    println!("probe: {:?}", p.assets.iter().map(|a| (a.width, a.height, a.fps, a.duration, a.has_audio)).collect::<Vec<_>>());
    if media::thumbnail(&p.assets[0]).is_none() {
        return Err("thumbnail generation failed".into());
    }

    // a (3s) on V1, then b (2s) after it; b also picture-in-picture over a on V2.
    let first = p.insert_asset(ids[0], 0, None);
    let second = p.insert_asset(ids[1], 90, None);
    let v2 = p.tracks[0].id;
    let pip = p.insert_asset(ids[1], 30, Some(v2));
    let pip_video = pip.iter().copied().find(|i| p.clip(*i).unwrap().track == v2).ok_or("pip clip missing")?;
    {
        let c = p.clip_mut(pip_video).unwrap();
        c.scale = 0.4;
        c.pos = [0.25, -0.25];
        c.rotation = 10.0;
        c.opacity = 0.9;
        c.fade_in = 10;
    }
    p.split(&first, 45);
    let total = p.duration();
    if total != 150 {
        return Err(format!("unexpected timeline length {total}"));
    }

    // Decode + composite one frame and check the picture-in-picture is really there.
    let (device, queue, _) = gpu::headless_device()?;
    let mut provider = decode::Provider::new();
    let mut comp = gpu::Compositor::new(device, queue, 1280, 720);
    let layers = provider.layers(&p, 60, (1280, 720));
    if layers.len() != 2 {
        return Err(format!("expected 2 layers at frame 60, got {}", layers.len()));
    }
    let draw: Vec<_> = layers.into_iter().map(|(c, f)| gpu::draw_layer(1280, 720, &c, 60, f)).collect();
    comp.render(&draw);
    let mut with_pip = vec![];
    comp.read_pixels(&mut with_pip)?;
    comp.render(&draw[..1]);
    let mut without = vec![];
    comp.read_pixels(&mut without)?;
    let px = |buf: &[u8], x: usize, y: usize| -> [u8; 4] { buf[(y * 1280 + x) * 4..][..4].try_into().unwrap() };
    // Centre of the inset is at (0.75, 0.25) of the frame; the bottom-left corner is outside it.
    let (inside_a, inside_b) = (px(&with_pip, 960, 180), px(&without, 960, 180));
    let (outside_a, outside_b) = (px(&with_pip, 100, 650), px(&without, 100, 650));
    println!("composite: inset {inside_a:?} vs base {inside_b:?}; outside {outside_a:?} vs {outside_b:?}");
    if inside_a == inside_b || outside_a != outside_b || with_pip.iter().all(|v| *v == 0) {
        return Err("compositor output is wrong".into());
    }

    // Title with keyframed opacity: invisible at its first frame, visible later.
    let title = p.add_title(0);
    {
        let c = p.clip_mut(title).unwrap();
        (c.fade_in, c.fade_out) = (0, 0);
        c.set_key(Prop::Opacity, 0, 0.0);
        c.set_key(Prop::Opacity, 60, 1.0);
    }
    let mut shot = |p: &Project, frame: i64, keep: &dyn Fn(&crate::model::Layer) -> bool| -> Result<Vec<u8>, String> {
        let layers = provider.layers(p, frame, (1280, 720));
        let draw: Vec<_> =
            layers.into_iter().filter(|(l, _)| keep(l)).map(|(l, f)| gpu::draw_layer(1280, 720, &l, frame, f)).collect();
        comp.render(&draw);
        let mut out = vec![];
        comp.read_pixels(&mut out)?;
        Ok(out)
    };
    let differing = |a: &[u8], b: &[u8]| a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(x, y)| x != y).count();
    let no_title = |l: &crate::model::Layer| l.clip.title.is_none();
    let all = |_: &crate::model::Layer| true;
    let hidden = differing(&shot(&p, 0, &all)?, &shot(&p, 0, &no_title)?);
    let shown = differing(&shot(&p, 100, &all)?, &shot(&p, 100, &no_title)?);
    println!("title: {hidden} px at frame 0 (opacity key 0), {shown} px at frame 100");
    if hidden != 0 || shown < 2_000 || shown > 1280 * 720 / 3 {
        return Err("title or keyframe rendering is wrong".into());
    }

    // Cross dissolve on the cut at frame 90: the middle frame is a blend of both sides.
    let incoming = second[0];
    let outgoing = p.clips.iter().find(|c| c.track == p.clip(incoming).unwrap().track && c.end() == 90).map(|c| c.id).ok_or("no outgoing clip")?;
    p.clip_mut(incoming).unwrap().transition = Some(Transition { kind: TransitionKind::Dissolve, len: 20 });
    let blend = shot(&p, 90, &no_title)?;
    let only_a = shot(&p, 90, &|l| l.clip.id == outgoing)?;
    p.clip_mut(incoming).unwrap().transition = None;
    let only_b = shot(&p, 90, &no_title)?;
    p.clip_mut(incoming).unwrap().transition = Some(Transition { kind: TransitionKind::Dissolve, len: 20 });
    let (mut between, mut compared) = (0usize, 0usize);
    for ((m, a), b) in blend.chunks_exact(4).zip(only_a.chunks_exact(4)).zip(only_b.chunks_exact(4)).step_by(97) {
        for ch in 0..3 {
            if (a[ch] as i32 - b[ch] as i32).abs() > 40 {
                compared += 1;
                if m[ch] > a[ch].min(b[ch]) && m[ch] < a[ch].max(b[ch]) {
                    between += 1;
                }
            }
        }
    }
    println!("dissolve: {between} of {compared} sampled values lie between the two clips");
    if compared < 500 || between * 10 < compared * 9 {
        return Err("transition rendering is wrong".into());
    }

    // Speed: a clip at 200% shows, 20 frames in, what the same clip at 100% shows 40 frames in.
    let mut q = Project { width: 1280, height: 720, assets: p.assets.clone(), next_id: p.next_id, ..Project::default() };
    let v = q.insert_asset(ids[0], 0, None)[0];
    let any = |_: &crate::model::Layer| true;
    let distance = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(x, y)| (*x as i64 - *y as i64).abs()).sum::<i64>() as f64 / a.len() as f64;
    let (normal_20, normal_40) = (shot(&q, 20, &any)?, shot(&q, 40, &any)?);
    q.set_speed(v, 2.0);
    let fast_20 = shot(&q, 20, &any)?;
    let (same, other) = (distance(&fast_20, &normal_40), distance(&fast_20, &normal_20));
    println!("speed: 200% frame 20 differs from 100% frame 40 by {same:.2}, from 100% frame 20 by {other:.2}");
    if q.clip(v).unwrap().len != 45 || other < 1.0 || same > other * 0.5 {
        return Err("speed change is wrong".into());
    }
    q.set_speed(v, 1.0);

    // Reverse: frame 20 of the 90-frame clip played backwards is frame 69 played forwards.
    let normal_69 = shot(&q, 69, &any)?;
    q.clip_mut(v).unwrap().reverse = true;
    let reversed_20 = shot(&q, 20, &any)?;
    q.clip_mut(v).unwrap().reverse = false;
    let (same, other) = (distance(&reversed_20, &normal_69), distance(&reversed_20, &normal_20));
    println!("reverse: frame 20 differs from forward frame 69 by {same:.2}, from forward frame 20 by {other:.2}");
    if other < 1.0 || same > other * 0.5 {
        return Err("reverse playback is wrong".into());
    }
    // Speed ramp from 100% to 300% over 20 frames: frame 30 has played 69 source frames.
    let c = q.clip_mut(v).unwrap();
    c.set_key(crate::model::Prop::Speed, 0, 1.0);
    c.set_key(crate::model::Prop::Speed, 20, 3.0);
    let ramped_30 = shot(&q, 30, &any)?;
    let ramped_10 = shot(&q, 10, &any)?;
    q.clip_mut(v).unwrap().keys.clear();
    let near = shot(&q, 15, &any)?;
    let (same, other) = (distance(&ramped_30, &normal_69), distance(&ramped_30, &shot(&q, 30, &any)?));
    println!("ramp: frame 30 differs from source frame 69 by {same:.2}, from source frame 30 by {other:.2}; frame 10 vs source 15: {:.2}", distance(&ramped_10, &near));
    if other < 1.0 || same > other * 0.5 || distance(&ramped_10, &near) > other * 0.5 {
        return Err("speed ramp is wrong".into());
    }

    // Effects, each checked on the picture it produces.
    let plain = shot(&q, 20, &any)?;
    let at = |buf: &[u8], x: usize, y: usize| -> [i32; 3] { [0, 1, 2].map(|c| buf[(y * 1280 + x) * 4 + c] as i32) };
    let mut with = |q: &mut Project, set: &dyn Fn(&mut crate::model::Effects)| -> Result<Vec<u8>, String> {
        let c = q.clip_mut(v).unwrap();
        c.effects = Default::default();
        set(&mut c.effects);
        shot(q, 20, &any)
    };
    let inverted = with(&mut q, &|e| e.invert = true)?;
    let (o, i) = (at(&plain, 100, 650), at(&inverted, 100, 650));
    let invert_ok = (0..3).all(|c| (o[c] + i[c] - 255).abs() < 12);
    let cropped = with(&mut q, &|e| e.crop = [0.5, 0.0, 0.0, 0.0])?;
    let crop_ok = at(&cropped, 100, 650) == [0, 0, 0] && at(&cropped, 1000, 650) == at(&plain, 1000, 650);
    let flipped = with(&mut q, &|e| e.flip_h = true)?;
    let flip_ok = (0..3).all(|c| (at(&flipped, 100, 650)[c] - at(&plain, 1279 - 100, 650)[c]).abs() < 12);
    let keyed = with(&mut q, &|e| {
        e.key = true;
        e.key_color = [o[0] as u8, o[1] as u8, o[2] as u8];
        e.key_tolerance = 0.1;
    })?;
    let key_ok = at(&keyed, 100, 650) == [0, 0, 0] && at(&keyed, 700, 100) == at(&plain, 700, 100);
    // Blur turns hard edges into ramps; pixelate leaves far fewer places where neighbours differ.
    let steps = |buf: &[u8], min: i64| {
        buf.chunks_exact(4).zip(buf[4..].chunks_exact(4)).filter(|(a, b)| (a[1] as i64 - b[1] as i64).abs() >= min).count()
    };
    let blurred = with(&mut q, &|e| e.blur = 0.5)?;
    let pixelated = with(&mut q, &|e| e.pixelate = 0.6)?;
    let soft_ok = steps(&blurred, 40) * 4 < steps(&plain, 40) && steps(&pixelated, 1) * 2 < steps(&plain, 1);
    println!(
        "blur: {} hard edges (was {}); pixelate: {} changes (was {})",
        steps(&blurred, 40), steps(&plain, 40), steps(&pixelated, 1), steps(&plain, 1)
    );
    let graded = with(&mut q, &|e| {
        e.sharpen = 1.0;
        e.vignette = 0.8;
        e.temperature = 0.5;
        e.tint = -0.3;
        e.hue = 90.0;
        e.sepia = 0.5;
    })?;
    let grade_ok = distance(&graded, &plain) > 5.0 && graded.iter().any(|v| *v > 40);
    println!("effects: invert {invert_ok}, crop {crop_ok}, flip {flip_ok}, chroma key {key_ok}, blur/pixelate {soft_ok}, grade {grade_ok}");
    if !(invert_ok && crop_ok && flip_ok && key_ok && soft_ok && grade_ok) {
        return Err("effect rendering is wrong".into());
    }
    drop(with);
    drop(shot);

    // Reversed playback at normal pace: how long each frame takes to fetch.
    let c = q.clip_mut(v).unwrap();
    c.effects = Default::default();
    c.reverse = true;
    let pace = std::time::Duration::from_secs_f64(1.0 / q.fps);
    let mut times = vec![];
    for f in 0..q.clip(v).unwrap().len {
        let t = std::time::Instant::now();
        if provider.layers(&q, f, (1280, 720)).is_empty() {
            return Err("reversed frame missing".into());
        }
        times.push(t.elapsed());
        std::thread::sleep(pace.saturating_sub(t.elapsed()));
    }
    let slowest = times[1..].iter().max().copied().unwrap_or_default();
    println!("reverse playback: first frame {:.0} ms, slowest later frame {:.1} ms (frame time {:.1} ms)", times[0].as_secs_f64() * 1e3, slowest.as_secs_f64() * 1e3, pace.as_secs_f64() * 1e3);

    // Jumping backwards on a forward clip restarts its decoder: the preview's software start
    // against the hardware start, which must give the same picture.
    q.clip_mut(v).unwrap().reverse = false;
    let mut quick = decode::Provider::for_preview();
    let jumps = |p: &mut decode::Provider| -> Result<(f64, std::sync::Arc<decode::Frame>), String> {
        let (mut worst, mut last) = (0.0f64, None);
        for f in [70, 40, 10] {
            let t = std::time::Instant::now();
            last = p.layers(&q, f, (1280, 720)).pop().map(|(_, frame)| frame);
            worst = worst.max(t.elapsed().as_secs_f64() * 1e3);
        }
        Ok((worst, last.ok_or("jump frame missing")?))
    };
    let ((hw_ms, hw_frame), (sw_ms, sw_frame)) = (jumps(&mut provider)?, jumps(&mut quick)?);
    let differ = distance(&hw_frame.data, &sw_frame.data);
    println!("backward jumps on a forward clip: slowest {hw_ms:.0} ms starting in hardware, {sw_ms:.0} ms starting in software (pictures differ by {differ:.2})");
    if differ > 1.0 {
        return Err("software and hardware decoding disagree".into());
    }

    // Playing on from a cold start: the clip begins in software and switches to a hardware
    // stream part-way, without a wait and without the picture changing.
    let mut player = decode::Provider::for_preview();
    let mut times = vec![];
    let mut shown = None;
    for f in 0..70 {
        let t = std::time::Instant::now();
        shown = player.layers(&q, f, (1280, 720)).pop().map(|(_, frame)| frame);
        times.push(t.elapsed());
        std::thread::sleep(pace.saturating_sub(t.elapsed()));
    }
    let reference = provider.layers(&q, 69, (1280, 720)).pop().map(|(_, frame)| frame).ok_or("reference frame missing")?;
    let differ = distance(&shown.ok_or("played frame missing")?.data, &reference.data);
    let slowest = times[1..].iter().max().copied().unwrap_or_default().as_secs_f64() * 1e3;
    println!("hand-over: {} switch to hardware in 70 frames, slowest frame after the first {slowest:.1} ms, frame 69 differs from reference by {differ:.2}", player.handovers);
    if differ > 1.0 || (media::caps().decode.is_some() && player.handovers != 1) {
        return Err("hardware hand-over is wrong".into());
    }
    drop(provider);

    let project_file = dir.join("test.roughcut");
    p.save(&project_file)?;
    let p = Project::load(&project_file)?;
    let out = dir.join("out.mp4");
    let fps = render_project(&p, &out)?;
    let probed = media::probe(&out)?;
    println!(
        "export: {}x{} {:.2} fps, {:.2}s, audio: {} ({fps:.0} fps render speed)",
        probed.width, probed.height, probed.fps, probed.duration, probed.has_audio
    );
    if (probed.width, probed.height) != (1280, 720) || !probed.has_audio || (probed.duration - 5.0).abs() > 0.15 {
        return Err("exported file does not match the timeline".into());
    }
    if std::env::var_os("ROUGHCUT_KEEP").is_some() {
        println!("kept: {}", project_file.display());
    } else {
        let _ = std::fs::remove_dir_all(&dir);
    }
    Ok(())
}

pub fn selftest() -> i32 {
    match selftest_inner() {
        Ok(()) => {
            println!("SELFTEST PASS");
            0
        }
        Err(e) => {
            eprintln!("SELFTEST FAIL: {e}");
            1
        }
    }
}
