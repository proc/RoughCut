//! FFmpeg discovery, hardware capability detection, and media probing.

use crate::model::Asset;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

fn find_tool(name: &str) -> PathBuf {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let mut dirs: Vec<PathBuf> = vec![];
    if let Ok(d) = std::env::var("ROUGHCUT_FFMPEG_DIR") {
        dirs.push(d.into());
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())) {
        dirs.push(d.clone());
        dirs.push(d.join("ffmpeg").join("bin"));
    }
    // GUI apps on macOS do not inherit the shell PATH, so check the usual install spots.
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        dirs.push(d.into());
    }
    dirs.into_iter().map(|d| d.join(&exe)).find(|p| p.is_file()).unwrap_or_else(|| exe.into())
}

pub fn ffmpeg() -> &'static Path {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| find_tool("ffmpeg"))
}

pub fn ffprobe() -> &'static Path {
    static P: OnceLock<PathBuf> = OnceLock::new();
    P.get_or_init(|| find_tool("ffprobe"))
}

/// A command with no console window (Windows) and no inherited stdin.
pub fn command(tool: &Path) -> Command {
    let mut c = Command::new(tool);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c.stdin(Stdio::null());
    c
}

fn run_ok(args: &[&str]) -> bool {
    command(ffmpeg())
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn run_text(args: &[&str]) -> Option<String> {
    let out = command(ffmpeg()).args(args).stderr(Stdio::null()).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    ProRes,
}

#[derive(Clone, Debug, Default)]
pub struct HwCaps {
    pub ffmpeg_found: bool,
    /// FFmpeg hwaccel used for decoding: "videotoolbox", "cuda", "d3d11va", ...
    pub decode: Option<String>,
    /// Encoders that were verified to work on this machine.
    pub encoders: Vec<String>,
}

impl HwCaps {
    fn detect() -> Self {
        let Some(accels) = run_text(&["-hide_banner", "-hwaccels"]) else { return Self::default() };
        let listed = run_text(&["-hide_banner", "-encoders"]).unwrap_or_default();

        let candidates: &[&str] = if cfg!(target_os = "macos") {
            &["videotoolbox"]
        } else if cfg!(windows) {
            &["cuda", "d3d11va"]
        } else {
            &["cuda", "vaapi"]
        };
        // An hwaccel being compiled in does not mean the GPU is there, so open the device.
        let decode = candidates
            .iter()
            .find(|a| {
                accels.lines().any(|l| l.trim() == **a)
                    && run_ok(&["-v", "error", "-init_hw_device", a, "-f", "lavfi", "-i", "color=size=64x64:d=0.04", "-f", "null", "-"])
            })
            .map(|s| s.to_string());

        let has = |name: &str| listed.lines().any(|l| l.split_whitespace().nth(1) == Some(name));
        let mut encoders = vec![];
        for hw in ["h264_videotoolbox", "hevc_videotoolbox", "prores_videotoolbox", "h264_nvenc", "hevc_nvenc"] {
            if has(hw)
                && run_ok(&["-v", "error", "-f", "lavfi", "-i", "color=size=320x240:rate=30:d=0.2", "-c:v", hw, "-f", "null", "-"])
            {
                encoders.push(hw.to_string());
            }
        }
        for sw in ["libx264", "libx265", "prores_ks"] {
            if has(sw) {
                encoders.push(sw.to_string());
            }
        }
        Self { ffmpeg_found: true, decode, encoders }
    }

    /// Best encoder for a codec. Returns (ffmpeg encoder name, is hardware).
    pub fn encoder(&self, codec: Codec, allow_hw: bool) -> Option<(&'static str, bool)> {
        let order: &[(&'static str, bool)] = match codec {
            Codec::H264 => &[("h264_videotoolbox", true), ("h264_nvenc", true), ("libx264", false)],
            Codec::Hevc => &[("hevc_videotoolbox", true), ("hevc_nvenc", true), ("libx265", false)],
            Codec::ProRes => &[("prores_videotoolbox", true), ("prores_ks", false)],
        };
        order.iter().copied().find(|(n, hw)| (allow_hw || !hw) && self.encoders.iter().any(|e| e == n))
    }

    pub fn summary(&self) -> String {
        if !self.ffmpeg_found {
            return "FFmpeg not found. Install it or set ROUGHCUT_FFMPEG_DIR".into();
        }
        let dec = match self.decode.as_deref() {
            Some("videotoolbox") => "VideoToolbox",
            Some("cuda") => "CUDA / NVDEC",
            Some("d3d11va") => "D3D11VA",
            Some("vaapi") => "VAAPI",
            Some(other) => other,
            None => "software",
        };
        let enc = match self.encoder(Codec::H264, true) {
            Some(("h264_videotoolbox", _)) => "VideoToolbox",
            Some(("h264_nvenc", _)) => "NVENC",
            Some(_) => "software",
            None => "none",
        };
        format!("Decode: {dec}  |  Encode: {enc}")
    }
}

/// Detected once; the first caller blocks for about a second while FFmpeg is queried.
pub fn caps() -> &'static HwCaps {
    static C: OnceLock<HwCaps> = OnceLock::new();
    C.get_or_init(HwCaps::detect)
}

pub fn caps_ready() -> Option<&'static HwCaps> {
    static STARTED: OnceLock<()> = OnceLock::new();
    static DONE: OnceLock<&'static HwCaps> = OnceLock::new();
    STARTED.get_or_init(|| {
        std::thread::spawn(|| {
            let _ = DONE.set(caps());
        });
    });
    DONE.get().copied()
}

fn parse_rate(s: &str) -> f64 {
    let mut it = s.split('/');
    let n: f64 = it.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let d: f64 = it.next().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    if d > 0.0 { n / d } else { 0.0 }
}

/// Read a media file's properties. The returned asset has id 0.
pub fn probe(path: &Path) -> Result<Asset, String> {
    let out = command(ffprobe())
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .output()
        .map_err(|e| format!("could not run ffprobe: {e}"))?;
    if !out.status.success() {
        return Err(format!("{}: {}", path.display(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let streams = v["streams"].as_array().cloned().unwrap_or_default();
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"].as_i64().unwrap_or(0) == 0);
    let has_audio = streams.iter().any(|s| s["codec_type"] == "audio");
    if video.is_none() && !has_audio {
        return Err(format!("{}: no video or audio streams", path.display()));
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let is_image = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp" | "tif" | "tiff" | "tga");
    let num = |val: &serde_json::Value| val.as_str().and_then(|s| s.parse::<f64>().ok()).or(val.as_f64());

    let (mut width, mut height, mut fps) = (0u32, 0u32, 0.0);
    let mut duration = num(&v["format"]["duration"]).unwrap_or(0.0);
    if let Some(s) = video {
        width = s["width"].as_u64().unwrap_or(0) as u32;
        height = s["height"].as_u64().unwrap_or(0) as u32;
        fps = parse_rate(s["avg_frame_rate"].as_str().unwrap_or(""));
        if fps <= 0.0 {
            fps = parse_rate(s["r_frame_rate"].as_str().unwrap_or(""));
        }
        // FFmpeg auto-rotates on decode, so report the displayed orientation.
        let rot = s["side_data_list"]
            .as_array()
            .and_then(|l| l.iter().find_map(|d| d["rotation"].as_f64()))
            .unwrap_or(0.0);
        if (rot.abs() as i64) % 180 == 90 {
            std::mem::swap(&mut width, &mut height);
        }
        if duration <= 0.0 {
            duration = num(&s["duration"]).unwrap_or(0.0);
        }
    }
    Ok(Asset {
        id: 0,
        path: path.to_path_buf(),
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        duration: if is_image { 0.0 } else { duration },
        width,
        height,
        fps,
        has_video: video.is_some() && width > 0 && height > 0,
        has_audio: has_audio && !is_image,
        is_image,
    })
}

/// A small RGBA thumbnail: (width, height, pixels).
pub fn thumbnail(asset: &Asset) -> Option<(u32, u32, Vec<u8>)> {
    if !asset.has_video {
        return None;
    }
    let w = 160u32;
    let h = ((w as f64 * asset.height as f64 / asset.width as f64 / 2.0).round() as u32 * 2).max(2);
    let mut c = command(ffmpeg());
    c.args(["-v", "error"]);
    if !asset.is_image {
        c.args(["-ss", &format!("{:.3}", asset.duration * 0.1)]);
    }
    c.arg("-i").arg(&asset.path).args([
        "-frames:v",
        "1",
        "-vf",
        &format!("scale={w}:{h}"),
        "-pix_fmt",
        "rgba",
        "-f",
        "rawvideo",
        "-",
    ]);
    let out = c.stderr(Stdio::null()).output().ok()?;
    (out.stdout.len() == (w * h * 4) as usize).then_some((w, h, out.stdout))
}
