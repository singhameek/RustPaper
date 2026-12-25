//! Custom scene shader effects (WGSL).
//!
//! A scene layer may name a `shader` file inside the package or scene folder.
//! The shader must follow the fixed RustPaper scene interface, the same one
//! the built-in pipeline uses:
//!
//! ```wgsl
//! struct VsIn {
//!     @location(0) position: vec3<f32>,
//!     @location(1) uv: vec2<f32>,
//!     @location(2) color: vec4<f32>,
//! };
//! struct VsOut {
//!     @builtin(position) clip_position: vec4<f32>,
//!     @location(0) uv: vec2<f32>,
//!     @location(1) color: vec4<f32>,
//! };
//! @group(0) @binding(0) var layer_texture: texture_2d<f32>;
//! @group(0) @binding(1) var layer_sampler: sampler;
//! @fragment
//! fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
//!     return textureSample(layer_texture, layer_sampler, in.uv) * in.color;
//! }
//! ```
//!
//! RustPaper supplies the vertex stage (`vs_main`) and calls the shader's own
//! `fs_main` as the fragment entry point. Validation here is purely textual
//! (size cap, UTF-8, required entry point); the real WGSL compiler runs on the
//! GPU in the wgpu runner, which falls back to the built-in pipeline if the
//! shader fails to compile.

/// Largest shader source accepted from a scene source.
pub const MAX_SHADER_BYTES: usize = 256 * 1024;
/// Longest shader reference name accepted from JSON.
pub const MAX_SHADER_PATH_BYTES: usize = 512;

/// Result of validating a custom shader source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedShader {
    /// Normalised WGSL source.
    pub source: String,
}

/// Checks that `source` can be handed to the wgpu shader compiler as a custom
/// scene fragment shader. Returns a clear reason on failure.
pub fn validate_wgsl(source: &str) -> Result<ValidatedShader, String> {
    if source.len() > MAX_SHADER_BYTES {
        return Err(format!(
            "shader is larger than {MAX_SHADER_BYTES} bytes"
        ));
    }
    if source.contains('\0') {
        return Err("shader contains a NUL byte".into());
    }
    let trimmed = source.trim_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err("shader is empty".into());
    }
    // Strip line comments before looking for the fragment entry point so a
    // commented-out entry point does not count as valid.
    let code: String = trimmed
        .lines()
        .map(|line| match line.find("//") {
            Some(pos) => &line[..pos],
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n");
    if !code.contains("@fragment") {
        return Err("shader has no @fragment entry point".into());
    }
    let has_entry = code.split("fn ").skip(1).any(|rest| {
        let rest = rest.trim_start();
        match rest.strip_prefix("fs_main") {
            Some(after) => !after
                .chars()
                .next()
                .map(|c| c.is_ascii_alphanumeric() || c == '_')
                .unwrap_or(false),
            None => false,
        }
    });
    if !has_entry {
        return Err("shader must define `fn fs_main`".into());
    }
    let opens = code.matches('{').count();
    let closes = code.matches('}').count();
    if opens != closes || opens == 0 {
        return Err("shader braces are unbalanced".into());
    }
    Ok(ValidatedShader {
        source: trimmed.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
        @group(0) @binding(0) var layer_texture: texture_2d<f32>;
        @group(0) @binding(1) var layer_sampler: sampler;
        @fragment
        fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
            return textureSample(layer_texture, layer_sampler, in.uv) * in.color;
        }
    "#;

    #[test]
    fn accepts_a_valid_fragment_shader() {
        let shader = validate_wgsl(VALID).unwrap();
        assert!(shader.source.contains("fn fs_main"));
        // A BOM is stripped.
        let with_bom = format!("\u{feff}{VALID}");
        assert!(validate_wgsl(&with_bom).is_ok());
    }

    #[test]
    fn rejects_empty_oversized_and_nul_sources() {
        assert!(validate_wgsl("").unwrap_err().contains("empty"));
        assert!(validate_wgsl("   \n\t ").unwrap_err().contains("empty"));
        let huge = format!("// {}\n{VALID}", "x".repeat(MAX_SHADER_BYTES));
        assert!(validate_wgsl(&huge).unwrap_err().contains("larger"));
        let nul = format!("{VALID}\0");
        assert!(validate_wgsl(&nul).unwrap_err().contains("NUL"));
    }

    #[test]
    fn requires_a_real_fragment_entry_point() {
        // No fragment stage at all.
        assert!(validate_wgsl("@vertex fn vs_main() {}")
            .unwrap_err()
            .contains("@fragment"));
        // Entry point only inside a comment.
        let commented = "// @fragment\n// fn fs_main() {}\nfn other() {}";
        assert!(validate_wgsl(commented).is_err());
        // Fragment stage with a different entry name.
        let wrong_name = "@fragment\nfn color_main() -> @location(0) vec4<f32> { return vec4(1.0); }";
        assert!(validate_wgsl(wrong_name).unwrap_err().contains("fs_main"));
        // Unbalanced braces.
        let broken = "@fragment\nfn fs_main() -> @location(0) vec4<f32> { return vec4(1.0);";
        assert!(validate_wgsl(broken).unwrap_err().contains("braces"));
        // Entry name must be the whole identifier, not a prefix of another.
        let prefix = "@fragment\nfn fs_main_extra() -> @location(0) vec4<f32> { return vec4(1.0); }";
        assert!(validate_wgsl(prefix).is_err());
    }
}
