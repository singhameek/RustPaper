# Contributing to RustPaper

Thanks for helping make RustPaper better. This project is a small Rust workspace that aims to be a dependable, local-only live wallpaper host for Windows 10/11.

## Ground rules

- Be respectful and constructive. Assume good intent.
- Keep the app local-only: no telemetry, no accounts, no network calls at runtime, and no bundled third-party wallpaper content.
- Application wallpapers are intentionally unsupported. Do not add a path that executes wallpaper-supplied binaries.
- Never commit secrets, signing certificates or personal paths.

## Getting set up

You need Rust 1.80 or newer. On Windows use the MSVC toolchain; on Linux you can build the library window and CLI and run all platform-independent tests.

```bash
git clone https://github.com/singhameek/RustPaper.git
cd RustPaper
cargo test -p fe-core -p fe-pkg
cargo test -p fe-audio -p fe-video -p fe-scene -p fe-web -p fe-host -p fe-ui -p fe-cli
```

Useful commands:

```bash
# Run the UI on Linux with built-in demo data (single `rustpaper` executable)
cargo run -p fe-cli

# Regenerate the screenshots with the headless renderer
cargo run -p fe-cli -- --snapshot docs/screenshots

# Build the executable in release mode
cargo build --release -p fe-cli

# Cross-check Windows code from Linux
rustup target add x86_64-pc-windows-msvc
cargo check --target x86_64-pc-windows-msvc -p fe-audio -p fe-video -p fe-web -p fe-scene -p fe-host -p fe-ui -p fe-cli
```

## Where things live

| Area | Crate | Notes |
| --- | --- | --- |
| Wallpaper folders, config, library | `crates/fe-core` | Platform independent. Start here. |
| `.pkg` reader/writer | `crates/fe-pkg` | Pure Rust, strict path safety. |
| Audio capture and spectrum | `crates/fe-audio` | WASAPI on Windows; DSP is tested everywhere. |
| Video and image engines | `crates/fe-video` | Media Foundation + wgpu, `#[cfg(windows)]` gated. |
| Web engine | `crates/fe-web` | Built-in pure-Rust engine (Boa JS, tiny-skia canvas, fontdue text); HTML/CSS/layout/canvas/bridge tests are pure, the Win32 + wgpu presenter is `#[cfg(windows)]`. |
| Scene engine | `crates/fe-scene` | Model + CPU renderer everywhere, wgpu runner for Windows. |
| Desktop host | `crates/fe-host` | WorkerW/Progman/layered windows, daemon loop, probes. |
| Window UI | `crates/fe-ui` | Custom-painted egui app library, demo art, snapshot rasterizer. |
| Executable | `crates/fe-cli` | clap-based `rustpaper` binary: window, CLI commands and host daemon in one executable. |

Design notes and per-crate contracts live in `docs/CONTRACTS.md` and `docs/contracts/`.

## Code style

- Run `cargo fmt --all` and `cargo clippy --workspace --all-targets` before opening a pull request if you have those components installed.
- Keep platform-specific code behind `#[cfg(windows)]` and provide stubs on other targets so Linux tests keep building.
- Never panic on untrusted input: wallpaper folders, `project.json`, `scene.json` and `.pkg` files are data. Return errors or warnings instead.
- Validate all paths before joining or writing. Use the existing helpers (`is_safe_relative_path`, `canonical_entry_path`, `safe_join` pattern).
- New behaviour needs a focused unit test. Pure logic belongs in testable functions, not inside Win32 callbacks.
- UI changes should keep the "obsidian and ember" visual language in `crates/fe-ui/src/theme.rs` and must keep the 1440×900 screenshots tidy (`cargo run -p fe-cli -- --snapshot docs/screenshots`).

## Windows changes

If you touch Windows-only code, say in your pull request:

- which Windows version(s) you ran it on,
- what you tested manually (video file, web folder, scene package, multiple monitors, Explorer restart, fullscreen pause),
- whether `cargo check --target x86_64-pc-windows-msvc` passes for the affected crates.

Do not claim runtime verification you did not do.

## Commits and pull requests

1. Fork the repository and create a topic branch.
2. Keep commits focused and write a short imperative subject (for example: `fe-host: rebuild worker after Explorer restart`).
3. Fill in what changed, why, and how you tested it.
4. Make sure the tests that cover your change pass. Screenshots or short recordings help for UI changes.
5. `main` is protected: pull requests need review, conversation resolution and passing checks.

## Reporting bugs

Open an issue with your Windows version, GPU/driver, wallpaper type, steps to reproduce and any `rustpaper validate` output. For security problems follow [SECURITY.md](SECURITY.md) instead of opening a public issue.

## License

By contributing you agree that your contributions are licensed under the MIT License (see `LICENSE`).
