# RoughCut

A GPU-accelerated non-linear video editor written in Rust.

- **Apple Silicon:** Metal compositing, VideoToolbox decode and encode.
- **Windows:** DX12/Vulkan compositing, CUDA/NVDEC decode and NVENC encode on NVIDIA GPUs
  (falls back to D3D11VA decode and software encode when no NVIDIA GPU is present).

## Requirements

- Rust (stable)
- FFmpeg and ffprobe on the PATH, next to the executable, or in the folder named by `ROUGHCUT_FFMPEG_DIR`. The packaged macOS app carries its own copy.
  On Windows use a build with NVENC/CUDA support (the common "full" builds include it) and a current NVIDIA driver.

## Build and run

```bash
cargo run --release
```

```bash
cargo run --release -- --selftest
```

`--selftest` generates test media, then checks decode, GPU compositing and a hardware-encoded export.
Run it first on a new machine; it prints which decode and encode paths were picked.

Render a saved project without the UI:

```bash
cargo run --release -- --render project.roughcut out.mp4
```

## Package for macOS

```bash
scripts/package-macos.sh
```

Builds `dist/RoughCut.app` and `dist/RoughCut-<version>.dmg`. Options, set as environment variables:

- FFmpeg is bundled automatically: the `ffmpeg` and `ffprobe` on your PATH are copied into the app with every library they load, so the app runs on a Mac with no FFmpeg installed.
- `FFMPEG_DIR`: folder with a different `ffmpeg` and `ffprobe` to bundle (for example an LGPL build; Homebrew's is GPL).
- `BUNDLE_FFMPEG=0`: leave FFmpeg out.
- `SIGN_IDENTITY`: a Developer ID certificate name, to sign for distribution. Without it the app is ad-hoc signed and only opens cleanly on the Mac that built it.
- `BUNDLE_ID`: the bundle identifier (default `com.roughcut.app`).

The icon comes from `assets/icon.png` (1024 px).

The bundle registers `.roughcut` as its project type, so double-clicking a project in Finder opens it in RoughCut. Dropping media files on the Dock icon imports them.

## Package for Windows

On a Windows PC with Rust (MSVC toolchain) and FFmpeg installed:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
```

This builds `dist\RoughCut\` (the app with `ffmpeg.exe` and `ffprobe.exe` beside it), a `.zip` of that folder, and, if [Inno Setup 6](https://jrsoftware.org/isinfo.php) is installed, an installer that adds a Start menu entry, an uninstaller and the `.roughcut` file association.

- `-FfmpegDir <folder>`: the FFmpeg to bundle. Defaults to `FFMPEG_DIR`, then the `ffmpeg.exe` on PATH.
- `-NoFfmpeg`: leave FFmpeg out. `-NoInstaller`: skip the installer.

The executable links the C runtime statically (see `.cargo/config.toml`), so it does not need the Visual C++ redistributable. The script has not been run on Windows yet.

## Features

- Multi-track timeline: move, trim, split, ripple delete, snapping, linked video/audio, track mute and lock
- Two monitors side by side: the source monitor plays a clip from the project bin and marks an in and out point; the program monitor shows the timeline
- Insert (later clips move along) and overwrite edits from the source monitor, onto the tracks patched with the V and A buttons in the track headers
- Razor and selection tools, JKL shuttle, frame stepping, jump to edit points
- Per-clip transform (position, scale, rotation, opacity), colour (brightness, contrast, saturation), volume and fades
- Keyframes for position, scale, rotation, opacity and volume (diamond buttons in the inspector), with linear, ease in, ease out, ease in-out and hold curves
- Transitions into a clip: cross dissolve, dip to black, four wipes and push
- Equal-power audio crossfades, added automatically with a picture transition or set per audio clip
- Titles: text clips with font, size, colour, shadow and backdrop
- Clip speed from 10% to 800%, with linked picture and sound kept in sync (audio pitch follows the speed)
- Reverse playback per clip, and speed ramps by keyframing a clip's speed (with easing)
- Effects: blur, sharpen, pixelate, vignette, temperature, tint, hue, sepia, invert, crop, flip and chroma key
- Drag in the viewer to reposition a clip; adjustable preview resolution
- Audio waveforms, real-time mixing, level meter
- Undo/redo, project files (`.roughcut`, JSON)
- Export to H.264, HEVC or ProRes 422 HQ

## Shortcuts

| Key | Action |
| --- | --- |
| Space | Play / pause |
| J / K / L | Shuttle reverse / stop / forward (press again to go faster) |
| Left / Right | Step one frame (Shift: ten) |
| Up / Down | Previous / next edit point |
| I / O | Mark in / out on the clip in the source monitor |
| , / . | Insert / overwrite the marked range at the playhead |
| Enter, Esc | Add the marked range in free space, hand the transport back to the program monitor |
| S, Cmd/Ctrl + K | Split at playhead |
| T | Add a title at the playhead |
| V / C | Selection tool / razor tool |
| Del, Shift+Del | Delete, ripple delete |
| = / -, `\` or Shift+Z | Zoom in / out, zoom to fit |
| Cmd/Ctrl + Z, Shift+Cmd/Ctrl + Z | Undo, redo |
| Cmd/Ctrl + I / E / S | Import, export, save |

## Layout

| File | Role |
| --- | --- |
| `src/model.rs` | Project, tracks, clips, edit operations, undo history |
| `src/media.rs` | FFmpeg discovery, hardware detection, probing |
| `src/decode.rs` | Hardware decode streams and the preview worker |
| `src/gpu.rs` | wgpu compositor shared by preview and export |
| `src/title.rs` | Title text layout and rasterizing |
| `src/audio.rs` | Audio decode, mixing, playback clock |
| `src/export.rs` | Render and hardware encode |
| `src/app.rs`, `src/timeline.rs` | The editor UI |
