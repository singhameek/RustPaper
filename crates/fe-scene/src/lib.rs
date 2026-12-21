//! RustPaper scene model, CPU reference renderer and wgpu runner.
//!
//! Scope of this first pass:
//! - tolerant `scene.json` parsing from a `.pkg` or a folder,
//! - a per-wallpaper compatibility report for unsupported layers/effects,
//! - textured image layers rendered by a tested CPU compositor and by a wgpu
//!   0.20 pipeline on Windows.
//!
//! Not supported yet: `.tex` textures, text, particles, effects, puppet warp,
//! timelines and SceneScript. Unsupported items never fail the whole scene; they
//! are recorded in [`CompatibilityReport`].

mod cpu;
mod model;
mod wgpu_runner;

pub use model::{CompatibilityReport, LayerKind, SceneDocument, SceneLayer};

use std::path::Path;

use fe_audio::AudioBus;
use fe_core::PlaybackControl;

/// Options for the live scene runner.
#[derive(Debug, Clone)]
pub struct SceneOptions {
    pub fps_cap: u32,
    pub audio_enabled: bool,
}

impl Default for SceneOptions {
    fn default() -> Self {
        Self {
            fps_cap: 60,
            audio_enabled: true,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SceneError {
    #[error("live scene rendering is only available on Windows")]
    UnsupportedPlatform,
    #[error("package error: {0}")]
    Pkg(#[from] fe_pkg::PkgError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid scene JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid scene: {0}")]
    InvalidScene(String),
    #[error("missing scene entry: {0}")]
    MissingEntry(String),
    #[error("texture error: {0}")]
    Texture(String),
    #[error("graphics error: {0}")]
    Gpu(String),
    #[error("surface error: {0}")]
    Surface(String),
    #[error("render error: {0}")]
    Render(String),
}

/// Renders a scene to an RGBA image using the CPU compositor. Works on every
/// platform and genuinely renders textured layers from a parsed `.pkg` or from
/// a folder containing `scene.json` and its textures.
pub fn render_scene_preview(
    content: &Path,
    width: u32,
    height: u32,
    time: f32,
) -> Result<image::RgbaImage, SceneError> {
    cpu::render_preview(content, width, height, time)
}

/// Loads the scene and returns its compatibility report (including texture
/// decoding results). Useful for a CLI check without opening a window.
pub fn scene_compatibility_report(content: &Path) -> Result<CompatibilityReport, SceneError> {
    Ok(cpu::SceneRuntime::load(content)?.report())
}

/// Runs a live scene on the given host window. Blocks until
/// `control.is_stopped()` or a fatal error. On non-Windows platforms this
/// returns [`SceneError::UnsupportedPlatform`].
pub fn run_scene_wallpaper(
    hwnd: isize,
    content: &Path,
    control: PlaybackControl,
    audio: Option<AudioBus>,
    options: SceneOptions,
) -> Result<(), SceneError> {
    wgpu_runner::run(hwnd, content, control, audio, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;

    fn png_bytes(img: &RgbaImage) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img.clone())
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn solid_image(w: u32, h: u32, rgba: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(w, h, Rgba(rgba))
    }

    /// Two-column texture: left half red, right half blue.
    fn left_right_image(w: u32, h: u32) -> RgbaImage {
        let mut img = RgbaImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let color = if x < w / 2 { [255, 0, 0, 255] } else { [0, 0, 255, 255] };
                img.put_pixel(x, y, Rgba(color));
            }
        }
        img
    }

    fn build_pkg(scene_json: &str, textures: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut builder = fe_pkg::PkgBuilder::new();
        builder.add_file("scene.json", scene_json.as_bytes().to_vec()).unwrap();
        for (path, bytes) in textures {
            builder.add_file(path, bytes.clone()).unwrap();
        }
        builder.build_bytes().unwrap()
    }

    fn tmp_pkg(scene_json: &str, textures: &[(&str, Vec<u8>)]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scene.pkg");
        std::fs::write(&path, build_pkg(scene_json, textures)).unwrap();
        (dir, path)
    }

    fn px(img: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
        img.get_pixel(x, y).0
    }

    fn approx(actual: [u8; 4], expected: [u8; 4], tolerance: i32) {
        for c in 0..4 {
            let diff = (actual[c] as i32 - expected[c] as i32).abs();
            assert!(
                diff <= tolerance,
                "channel {c}: actual {actual:?}, expected {expected:?} (tol {tolerance})"
            );
        }
    }

    #[test]
    fn parses_wallpaper_engine_style_scene() {
        let json = r#"{
            "general": {
                "orthogonalprojection": {"width": 1024, "height": 768},
                "clearcolor": "0.1 0.2 0.3 1"
            },
            "objects": [
                {
                    "name": "sky",
                    "image": "textures/sky.png",
                    "origin": "512 384 0",
                    "scale": "2 1.5 1",
                    "angles": "0 0 30",
                    "color": "1 0.5 0.25 0.8",
                    "alpha": 0.5,
                    "parallaxDepth": "0.25 -0.5",
                    "effects": [{"name": "bloom"}, "shimmer"]
                },
                {"name": "caption", "text": "hello"},
                {"name": "snow", "particle": "particles/snow.json"},
                {"name": "mystery", "foo": 1}
            ]
        }"#;
        let doc = SceneDocument::from_json_str(json).unwrap();
        assert_eq!((doc.width, doc.height), (1024.0, 768.0));
        assert!((doc.clear_color[0] - 0.1).abs() < 1e-5);
        assert_eq!(doc.layers.len(), 4);

        let sky = &doc.layers[0];
        assert_eq!(sky.kind, LayerKind::Image);
        assert_eq!(sky.image.as_deref(), Some("textures/sky.png"));
        assert_eq!(sky.origin, [512.0, 384.0]);
        assert_eq!(sky.scale, [2.0, 1.5]);
        assert_eq!(sky.angles_deg, [0.0, 0.0, 30.0]);
        assert_eq!(sky.color, [1.0, 0.5, 0.25]);
        assert!((sky.alpha - 0.4).abs() < 1e-5); // alpha 0.5 * color alpha 0.8
        assert_eq!(sky.parallax, [0.25, -0.5]);
        assert_eq!(sky.effects, vec!["bloom", "shimmer"]);

        assert_eq!(doc.layers[1].kind, LayerKind::Text);
        assert_eq!(doc.layers[2].kind, LayerKind::Particle);
        assert!(matches!(doc.layers[3].kind, LayerKind::Unsupported(_)));
        assert_eq!(doc.unsupported_effects, vec!["bloom", "shimmer"]);
        assert!(doc.warnings.iter().any(|w| w.contains("text")));
        assert!(doc.warnings.iter().any(|w| w.contains("particle")));

        let report = doc.report();
        assert_eq!(report.image_layers, 1);
        assert_eq!(report.rendered_layers, 1);
        assert_eq!(report.unsupported_layers.len(), 3);
        assert_eq!(report.skipped_layers, 3);
        assert_eq!(report.unsupported_effects, vec!["bloom", "shimmer"]);
    }

    #[test]
    fn parses_layers_alias_and_defaults() {
        let json = r#"{
            "ceneral": {"orthogonalprojection": {"width": "800", "height": "600"}},
            "layers": [
                {"image": "a", "scale": 0.5, "color": [0.2, 0.4, 0.6], "visible": false},
                {"image": "b"}
            ]
        }"#;
        let doc = SceneDocument::from_json_str(json).unwrap();
        assert_eq!((doc.width, doc.height), (800.0, 600.0));
        assert_eq!(doc.layers.len(), 2);
        let a = &doc.layers[0];
        assert_eq!(a.origin, [400.0, 300.0]);
        assert_eq!(a.scale, [0.5, 0.5]);
        assert_eq!(a.color, [0.2, 0.4, 0.6]);
        assert!(!a.visible);
        let b = &doc.layers[1];
        assert_eq!(b.scale, [1.0, 1.0]);
        assert!((b.alpha - 1.0).abs() < 1e-6);
        assert_eq!(doc.report().rendered_layers, 1);
    }

    #[test]
    fn bad_scene_json_is_an_error() {
        assert!(matches!(SceneDocument::from_json_str("{nope"), Err(SceneError::Json(_))));
        assert!(matches!(SceneDocument::from_json_str("[]"), Err(SceneError::InvalidScene(_))));
        let empty = SceneDocument::from_json_str("{}").unwrap();
        assert_eq!((empty.width, empty.height), (1920.0, 1080.0));
        assert!(empty.layers.is_empty());
    }

    #[test]
    fn cpu_clear_color_and_centered_texture() {
        let tex = solid_image(2, 2, [200, 100, 50, 255]);
        let scene = r#"{
            "general": {"orthogonalprojection": {"width": 2, "height": 2}, "clearcolor": "0.2 0.4 0.6 1"},
            "objects": []
        }"#;
        let pkg = fe_pkg::Package::from_bytes(build_pkg(scene, &[])).unwrap();
        let doc = SceneDocument::from_pkg(&pkg).unwrap();
        let runtime = cpu::SceneRuntime {
            document: doc,
            textures: vec![],
            drawable_layers: 0,
            unsupported_textures: vec![],
            runtime_warnings: vec![],
        };
        let img = cpu::render_runtime(&runtime, 2, 2, 0.0).unwrap();
        approx(px(&img, 0, 0), [51, 102, 153, 255], 1);
        approx(px(&img, 1, 1), [51, 102, 153, 255], 1);

        let scene = r#"{
            "general": {"orthogonalprojection": {"width": 2, "height": 2}, "clearcolor": "0 0 0 1"},
            "objects": [{"image": "tex.png", "origin": "1 1 0"}]
        }"#;
        let (_dir, path) = tmp_pkg(scene, &[("tex.png", png_bytes(&tex))]);
        let img = render_scene_preview(&path, 2, 2, 0.0).unwrap();
        assert_eq!(px(&img, 0, 0), [200, 100, 50, 255]);
        assert_eq!(px(&img, 1, 1), [200, 100, 50, 255]);
    }

    #[test]
    fn cpu_scale_alpha_tint_hidden_and_order() {
        let scene = r#"{
            "general": {"orthogonalprojection": {"width": 4, "height": 4}, "clearcolor": "0 0 0 1"},
            "objects": [
                {"name": "bg", "image": "bg.png", "origin": "2 2 0"},
                {"name": "top", "image": "top.png", "origin": "2 2 0", "color": "1 0.5 0.5", "alpha": 0.5},
                {"name": "hidden", "image": "hidden.png", "origin": "2 2 0", "visible": false}
            ]
        }"#;
        let bg = solid_image(4, 4, [0, 255, 0, 255]);
        let top = solid_image(4, 4, [255, 255, 255, 255]);
        let hidden = solid_image(4, 4, [255, 0, 255, 255]);
        let (_dir, path) = tmp_pkg(
            scene,
            &[
                ("bg.png", png_bytes(&bg)),
                ("top.png", png_bytes(&top)),
                ("hidden.png", png_bytes(&hidden)),
            ],
        );
        let img = render_scene_preview(&path, 4, 4, 0.0).unwrap();
        // src = white * (1, 0.5, 0.5) * 0.5 = (0.5, 0.25, 0.25) over green (0,1,0)
        // -> (0.5, 0.75, 0.25)
        approx(px(&img, 1, 1), [128, 191, 64, 255], 2);
        approx(px(&img, 3, 3), [128, 191, 64, 255], 2);
    }

    #[test]
    fn cpu_full_scale_covers_canvas_and_half_scale_only_center() {
        // 4x4 canvas, 4x4 texture at scale 0.5 -> 2x2 patch centered at (1,1) covers [0..2]x[0..2].
        let tex = solid_image(4, 4, [10, 20, 30, 255]);
        let scene = r#"{
            "general": {"orthogonalprojection": {"width": 4, "height": 4}, "clearcolor": "1 0 0 1"},
            "objects": [{"image": "a.png", "origin": "1 1 0", "scale": "0.5 0.5 1"}]
        }"#;
        let (_dir, path) = tmp_pkg(scene, &[("a.png", png_bytes(&tex))]);
        let img = render_scene_preview(&path, 4, 4, 0.0).unwrap();
        assert_eq!(px(&img, 0, 0), [10, 20, 30, 255]);
        assert_eq!(px(&img, 1, 1), [10, 20, 30, 255]);
        assert_eq!(px(&img, 2, 2), [255, 0, 0, 255]);
        assert_eq!(px(&img, 3, 0), [255, 0, 0, 255]);

        // A 2:1 scene canvas fitted into a 4x4 output is center-cropped (cover).
        let wide = solid_image(4, 2, [1, 2, 3, 255]);
        let scene = r#"{
            "general": {"orthogonalprojection": {"width": 4, "height": 2}, "clearcolor": "0 0 0 1"},
            "objects": [{"image": "wide.png", "origin": "2 1 0"}]
        }"#;
        let (_dir, path) = tmp_pkg(scene, &[("wide.png", png_bytes(&wide))]);
        let img = render_scene_preview(&path, 4, 4, 0.0).unwrap();
        assert_eq!(px(&img, 1, 1), [1, 2, 3, 255]);
    }

    #[test]
    fn cpu_rotation_90_degrees_clockwise() {
        // 4x2 texture (left red, right blue) rotated 90° clockwise around (2,2)
        // occupies 2x4 centered on a 4x4 canvas: red top half, blue bottom half.
        let tex = left_right_image(4, 2);
        let scene = r#"{
            "general": {"orthogonalprojection": {"width": 4, "height": 4}, "clearcolor": "0 0 0 1"},
            "objects": [{"image": "lr.png", "origin": "2 2 0", "angles": "0 0 90"}]
        }"#;
        let (_dir, path) = tmp_pkg(scene, &[("lr.png", png_bytes(&tex))]);
        let img = render_scene_preview(&path, 4, 4, 0.0).unwrap();
        approx(px(&img, 2, 1), [255, 0, 0, 255], 1);
        approx(px(&img, 2, 2), [0, 0, 255, 255], 1);
        approx(px(&img, 0, 0), [0, 0, 0, 255], 1);
        approx(px(&img, 3, 3), [0, 0, 0, 255], 1);
    }

    #[test]
    fn cpu_parallax_is_deterministic_and_time_driven() {
        let tex = solid_image(4, 4, [0, 255, 0, 255]);
        let scene = r#"{
            "general": {"orthogonalprojection": {"width": 16, "height": 16}, "clearcolor": "0 0 0 1"},
            "objects": [{"image": "p.png", "origin": "8 8 0", "parallaxDepth": "1 0"}]
        }"#;
        let (_dir, path) = tmp_pkg(scene, &[("p.png", png_bytes(&tex))]);
        let t0 = render_scene_preview(&path, 16, 16, 0.0).unwrap();
        let again = render_scene_preview(&path, 16, 16, 0.0).unwrap();
        assert_eq!(px(&t0, 7, 8), [0, 255, 0, 255]); // covers x 6..10 at rest
        assert_eq!(px(&t0, 11, 8), [0, 0, 0, 255]);
        assert_eq!(px(&again, 7, 8), px(&t0, 7, 8));

        // At phase = 1 rad the layer shifts right by 3 output pixels: x 9..13.
        let shifted = render_scene_preview(&path, 16, 16, 1.0 / 0.7).unwrap();
        assert_eq!(px(&shifted, 7, 8), [0, 0, 0, 255]);
        assert_eq!(px(&shifted, 11, 8), [0, 255, 0, 255]);
        let off = cpu::parallax_offset([1.0, 0.0], 0.0);
        assert_eq!(off, [0.0, 0.0]);
    }

    #[test]
    fn directory_scene_with_missing_and_tex_textures_is_tolerated() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("textures")).unwrap();
        let tex = solid_image(2, 2, [90, 180, 240, 255]);
        std::fs::write(dir.path().join("textures/ok.png"), png_bytes(&tex)).unwrap();
        let scene = r#"{
            "general": {"orthogonalprojection": {"width": 2, "height": 2}, "clearcolor": "0 0 0 1"},
            "objects": [
                {"name": "ok", "image": "textures/ok.png", "origin": "1 1 0"},
                {"name": "legacy", "image": "textures/legacy.tex", "origin": "1 1 0"},
                {"name": "missing", "image": "textures/nope.png", "origin": "1 1 0"},
                {"name": "escape", "image": "../secret.png", "origin": "1 1 0"}
            ]
        }"#;
        std::fs::write(dir.path().join("scene.json"), scene).unwrap();
        let img = render_scene_preview(dir.path(), 2, 2, 0.0).unwrap();
        assert_eq!(px(&img, 0, 0), [90, 180, 240, 255]);

        let report = scene_compatibility_report(dir.path()).unwrap();
        assert_eq!(report.image_layers, 4);
        assert_eq!(report.rendered_layers, 1);
        assert_eq!(report.skipped_layers, 3);
        assert!(report.unsupported_textures.iter().any(|t| t.contains("legacy.tex")));
        assert!(report.unsupported_textures.iter().any(|t| t.contains("nope.png")));
        assert!(report.warnings.iter().any(|w| w.contains("textures/legacy.tex")));

        // Also works when passed scene.json directly.
        let img2 = render_scene_preview(&dir.path().join("scene.json"), 2, 2, 0.0).unwrap();
        assert_eq!(img2.as_raw(), img.as_raw());

        // Missing entry is a clean error.
        let empty_pkg = fe_pkg::Package::from_bytes(build_pkg("{}", &[])).unwrap();
        assert!(empty_pkg.contains("scene.json"));
        let missing = fe_pkg::Package::from_bytes({
            let mut b = fe_pkg::PkgBuilder::new();
            b.add_file("readme.txt", b"x".to_vec()).unwrap();
            b.build_bytes().unwrap()
        })
        .unwrap();
        assert!(matches!(SceneDocument::from_pkg(&missing), Err(SceneError::MissingEntry(_))));
    }

    #[test]
    fn package_directory_prefers_scene_pkg_and_report_matches() {
        let dir = tempfile::tempdir().unwrap();
        let tex = solid_image(2, 2, [5, 6, 7, 255]);
        let scene = r#"{
            "general": {"orthogonalprojection": {"width": 2, "height": 2}},
            "objects": [{"image": "t.jpg", "origin": "1 1 0"}]
        }"#;
        let bytes = build_pkg(scene, &[("t.jpg", png_bytes(&tex))]);
        std::fs::write(dir.path().join("scene.pkg"), bytes).unwrap();
        let img = render_scene_preview(dir.path(), 2, 2, 0.0).unwrap();
        assert_eq!(px(&img, 1, 1), [5, 6, 7, 255]);
        let report = scene_compatibility_report(dir.path()).unwrap();
        assert_eq!(report.rendered_layers, 1);
        assert!(report.unsupported_textures.is_empty());
    }

    #[test]
    fn non_windows_runner_and_invalid_sizes_are_clean_errors() {
        #[cfg(not(windows))]
        {
            let control = PlaybackControl::new(60);
            let err = run_scene_wallpaper(
                0,
                Path::new("nonexistent.pkg"),
                control,
                None,
                SceneOptions::default(),
            );
            assert!(matches!(err, Err(SceneError::UnsupportedPlatform)));
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("scene.json"), "{}").unwrap();
        assert!(matches!(render_scene_preview(dir.path(), 0, 10, 0.0), Err(SceneError::InvalidScene(_))));
        assert!(matches!(
            render_scene_preview(dir.path(), 9000, 10, 0.0),
            Err(SceneError::InvalidScene(_))
        ));
        // Within the per-side limit, but above the total pixel budget.
        assert!(matches!(
            render_scene_preview(dir.path(), 6000, 6000, 0.0),
            Err(SceneError::InvalidScene(_))
        ));
    }

    #[test]
    fn scalar_angle_rotates_in_the_screen_plane_only() {
        let json = r#"{"objects":[
            {"image":"a","angles":30},
            {"image":"b","angles":"45"},
            {"image":"c","angles":[60]},
            {"image":"d","angles":[10, 20, 30]}
        ]}"#;
        let doc = SceneDocument::from_json_str(json).unwrap();
        assert_eq!(doc.layers[0].angles_deg, [0.0, 0.0, 30.0]);
        assert_eq!(doc.layers[1].angles_deg, [0.0, 0.0, 45.0]);
        assert_eq!(doc.layers[2].angles_deg, [0.0, 0.0, 60.0]);
        assert_eq!(doc.layers[3].angles_deg, [10.0, 20.0, 30.0]);
    }

    #[test]
    fn hostile_numbers_are_sanitized_before_rendering() {
        let tex = solid_image(2, 2, [10, 20, 30, 255]);
        let scene = r#"{
            "general": {
                "orthogonalprojection": {"width": 2, "height": 2},
                "clearcolor": "NaN inf -inf 1"
            },
            "objects": [
                {"image": "bad.png", "origin": "inf NaN 0", "scale": "NaN 1 1", "angles": "0 0 inf", "color": "NaN 1 1", "alpha": 1},
                {"image": "nan-alpha.png", "origin": "1 1 0", "alpha": "NaN"},
                {"image": "ok.png", "origin": "1 1 0", "color": "NaN 1 1", "alpha": 1}
            ]
        }"#;
        let (_dir, path) = tmp_pkg(
            scene,
            &[
                ("bad.png", png_bytes(&tex)),
                ("nan-alpha.png", png_bytes(&tex)),
                ("ok.png", png_bytes(&tex)),
            ],
        );
        let doc = SceneDocument::from_pkg(&fe_pkg::Package::open(&path).unwrap()).unwrap();
        assert!(doc.clear_color.iter().all(|v| v.is_finite()));
        for layer in &doc.layers {
            assert!(layer.origin.iter().all(|v| v.is_finite()));
            assert!(layer.scale.iter().all(|v| v.is_finite()));
            assert!(layer.angles_deg.iter().all(|v| v.is_finite()));
            assert!(layer.color.iter().all(|v| v.is_finite()));
            assert!(layer.alpha.is_finite());
            assert!(layer.parallax.iter().all(|v| v.is_finite()));
        }
        // Malformed numbers fall back to each field's default instead of NaN.
        assert_eq!(doc.layers[0].color, [1.0, 1.0, 1.0]);
        assert_eq!(doc.layers[0].alpha, 1.0);
        assert_eq!(doc.layers[0].angles_deg, [0.0, 0.0, 0.0]);
        assert_eq!(doc.layers[1].alpha, 1.0);
        let img = render_scene_preview(&path, 2, 2, f32::NAN).unwrap();
        assert_eq!(img.dimensions(), (2, 2));
        assert_eq!(px(&img, 0, 0), [10, 20, 30, 255]);
    }

    #[test]
    fn projection_falls_back_for_invalid_document_sizes() {
        let mut doc = SceneDocument::from_json_str("{}").unwrap();
        doc.width = 0.0;
        doc.height = f32::NAN;
        let (fit, off_x, off_y) = cpu::scene_projection(&doc, 192, 108);
        assert!(fit.is_finite() && fit > 0.0);
        assert!(off_x.is_finite() && off_y.is_finite());

        // Out-of-range projection sizes in JSON fall back to 1920x1080.
        let tiny = SceneDocument::from_json_str(
            r#"{"general":{"orthogonalprojection":{"width":0.0001,"height":1e30}}}"#,
        )
        .unwrap();
        assert_eq!((tiny.width, tiny.height), (1920.0, 1080.0));

        // A doc with a zero-sized layer scale renders just the clear colour.
        let mut runtime_doc = SceneDocument::from_json_str(
            r#"{"general":{"orthogonalprojection":{"width":2,"height":2},"clearcolor":"1 0 0 1"}}"#,
        )
        .unwrap();
        runtime_doc.layers.push(crate::SceneLayer {
            name: None,
            kind: crate::LayerKind::Image,
            image: Some("x".into()),
            origin: [1.0, 1.0],
            scale: [0.0, 0.0],
            angles_deg: [0.0; 3],
            color: [1.0; 3],
            alpha: 1.0,
            visible: true,
            parallax: [0.0, 0.0],
            effects: vec![],
        });
        let runtime = cpu::SceneRuntime {
            document: runtime_doc,
            textures: vec![Some(cpu::solid(2, 2, [0, 255, 0, 255]))],
            drawable_layers: 1,
            unsupported_textures: vec![],
            runtime_warnings: vec![],
        };
        let img = cpu::render_runtime(&runtime, 2, 2, 0.0).unwrap();
        assert_eq!(px(&img, 0, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn oversized_and_undecodable_textures_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        // Real 9000x1 PNG: wider than the per-side texture limit.
        let wide = solid_image(9000, 1, [1, 2, 3, 255]);
        std::fs::write(dir.path().join("wide.png"), png_bytes(&wide)).unwrap();
        std::fs::write(dir.path().join("garbage.png"), b"not a png at all").unwrap();
        let scene = r#"{
            "general": {"orthogonalprojection": {"width": 2, "height": 2}, "clearcolor": "0 0 0 1"},
            "objects": [
                {"name": "wide", "image": "wide.png", "origin": "1 1 0"},
                {"name": "garbage", "image": "garbage.png", "origin": "1 1 0"}
            ]
        }"#;
        std::fs::write(dir.path().join("scene.json"), scene).unwrap();
        let img = render_scene_preview(dir.path(), 2, 2, 0.0).unwrap();
        assert_eq!(px(&img, 0, 0), [0, 0, 0, 255]);
        let report = scene_compatibility_report(dir.path()).unwrap();
        assert_eq!(report.rendered_layers, 0);
        assert!(
            report.warnings.iter().any(|w| w.contains("larger than")),
            "warnings: {:?}",
            report.warnings
        );
        assert!(report.warnings.iter().any(|w| w.contains("garbage.png")));
    }

    #[cfg(unix)]
    #[test]
    fn folder_texture_symlink_cannot_escape_the_scene_folder() {
        let outside = tempfile::tempdir().unwrap();
        let secret = solid_image(2, 2, [250, 0, 0, 255]);
        let secret_path = outside.path().join("secret.png");
        std::fs::write(&secret_path, png_bytes(&secret)).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let scene = r#"{
            "general": {"orthogonalprojection": {"width": 2, "height": 2}, "clearcolor": "0 0 0 1"},
            "objects": [{"name": "escape", "image": "link.png", "origin": "1 1 0"}]
        }"#;
        std::fs::write(dir.path().join("scene.json"), scene).unwrap();
        std::os::unix::fs::symlink(&secret_path, dir.path().join("link.png")).unwrap();
        let img = render_scene_preview(dir.path(), 2, 2, 0.0).unwrap();
        assert_eq!(px(&img, 0, 0), [0, 0, 0, 255]);
        let report = scene_compatibility_report(dir.path()).unwrap();
        assert_eq!(report.rendered_layers, 0);
        assert!(report.warnings.iter().any(|w| w.contains("link.png")));
    }

    #[test]
    fn oversized_scene_json_and_layer_lists_are_bounded() {
        let too_big = " ".repeat(crate::model::MAX_SCENE_JSON_BYTES + 1);
        assert!(matches!(
            SceneDocument::from_json_str(&too_big),
            Err(SceneError::InvalidScene(_))
        ));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("scene.json"), &too_big).unwrap();
        assert!(matches!(
            SceneDocument::load(dir.path()),
            Err(SceneError::InvalidScene(_))
        ));

        let mut json = String::from("{\"objects\":[");
        let total = crate::model::MAX_LAYERS + 10;
        for i in 0..total {
            if i > 0 {
                json.push(',');
            }
            json.push_str(r#"{"image":"a.png"}"#);
        }
        json.push_str("]}");
        let doc = SceneDocument::from_json_str(&json).unwrap();
        assert_eq!(doc.layers.len(), crate::model::MAX_LAYERS);
        assert!(doc.warnings.iter().any(|w| w.contains("only the first")));

        // A single number for origin/scale/parallax still fills both axes.
        let doc = SceneDocument::from_json_str(
            r#"{"objects":[{"image":"a","scale":2,"parallaxDepth":"0.5"}]}"#,
        )
        .unwrap();
        assert_eq!(doc.layers[0].scale, [2.0, 2.0]);
        assert_eq!(doc.layers[0].parallax, [0.5, 0.5]);
    }
}
