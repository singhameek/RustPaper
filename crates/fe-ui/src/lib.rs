#![allow(float_literal_f32_fallback)]
#![allow(dead_code)]

//! RustPaper desktop UI: library, per-monitor assignment, settings, procedural
//! demo artwork and the headless snapshot renderer.
//!
//! The window is drawn with custom-painted egui widgets in `pages` and
//! `widgets`. `snapshot` renders the same UI to PNG without a display server.
//! The unified `rustpaper` executable calls [`app::run`] for both the window
//! and `--snapshot` modes; this crate builds no binaries of its own.

pub mod app;
pub mod art;
pub mod desktop;
pub mod editor;
pub mod pages;
pub mod pages_more;
pub mod snapshot;
pub mod state;
pub mod theme;
pub mod widgets;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// RGBA pixels of the 256×256 app icon, for window and tray icons.
pub fn icon_rgba() -> (Vec<u8>, u32, u32) {
    let bytes = include_bytes!("../../../assets/icon-256.png");
    match image::load_from_memory(bytes) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            (rgba.into_raw(), w, h)
        }
        Err(_) => (vec![255; 256 * 256 * 4], 256, 256),
    }
}
