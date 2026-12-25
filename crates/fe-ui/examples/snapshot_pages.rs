//! Renders every headless UI snapshot page with the real egui code.
//!
//! Usage: `cargo run -p fe-ui --example snapshot_pages -- [OUT_DIR]`
//! (default: `docs/screenshots`).

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "docs/screenshots".to_string());
    let out = std::path::Path::new(&dir);
    match fe_ui::snapshot::run(out) {
        Ok(()) => println!("snapshots written to {}", out.display()),
        Err(err) => {
            eprintln!("snapshot failed: {err}");
            std::process::exit(1);
        }
    }
}
