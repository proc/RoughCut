//! RoughCut: a GPU-accelerated non-linear video editor.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod audio;
mod cli;
mod decode;
mod export;
mod gpu;
mod media;
mod model;
mod open_files;
mod theme;
mod timeline;
mod title;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("--render") if args.len() == 3 => cli::render(args[1].as_ref(), args[2].as_ref()),
        Some("--selftest") => cli::selftest(),
        Some("--help" | "-h" | "--render") => {
            println!(
                "RoughCut\n\n  roughcut [project.roughcut]            open the editor\n  roughcut --render <project> <out.mp4>  render without the UI (.mov = ProRes)\n  roughcut --selftest                    check decode, GPU compositing and export"
            );
            0
        }
        other => app::run(other.map(Into::into)),
    };
    std::process::exit(code);
}
