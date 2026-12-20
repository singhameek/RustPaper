#![allow(float_literal_f32_fallback)]

//! Headless screenshot renderer: `rustpaper-snapshot <output-dir>`.

use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let out = match args.next() {
        Some(dir) if dir == "--help" || dir == "-h" => {
            println!("Usage: rustpaper-snapshot <output-dir>");
            println!("Renders library.png, monitors.png and settings.png (1440x900) with the real egui UI.");
            return;
        }
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from("docs/screenshots"),
    };
    if let Err(err) = fe_ui::snapshot::run(&out) {
        eprintln!("snapshot failed: {err}");
        std::process::exit(1);
    }
}
