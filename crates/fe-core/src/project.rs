use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::CoreError;

/// Wallpaper kinds RustPaper understands. Unknown values from newer
/// Wallpaper Engine releases are preserved, reported, and never crash a scan.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WallpaperType {
    Video,
    Web,
    Scene,
    Image,
    Application,
    Unknown(String),
}

impl Default for WallpaperType {
    fn default() -> Self {
        WallpaperType::Unknown(String::new())
    }
}

impl WallpaperType {
    pub fn as_str(&self) -> &str {
        match self {
            WallpaperType::Video => "video",
            WallpaperType::Web => "web",
            WallpaperType::Scene => "scene",
            WallpaperType::Image => "image",
            WallpaperType::Application => "application",
            WallpaperType::Unknown(s) => s.as_str(),
        }
    }

    /// Application wallpapers are deliberately unsupported.
    pub fn is_supported(&self) -> bool {
        matches!(
            self,
            WallpaperType::Video | WallpaperType::Web | WallpaperType::Scene | WallpaperType::Image
        )
    }

    pub fn supports_audio(&self) -> bool {
        matches!(self, WallpaperType::Web | WallpaperType::Scene)
    }
}

impl fmt::Display for WallpaperType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for WallpaperType {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s.trim().to_ascii_lowercase().as_str() {
            "video" => WallpaperType::Video,
            "web" => WallpaperType::Web,
            "scene" => WallpaperType::Scene,
            "image" => WallpaperType::Image,
            "application" => WallpaperType::Application,
            _ => WallpaperType::Unknown(s.to_string()),
        })
    }
}

impl Serialize for WallpaperType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for WallpaperType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(s.parse().unwrap_or(WallpaperType::Unknown(s)))
    }
}

/// `general` block of a `project.json`. Wallpaper Engine puts per-wallpaper
/// properties here; RustPaper carries them through to web wallpapers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GeneralSettings {
    #[serde(default, rename = "supportsaudioprocessing")]
    pub supportsaudioprocessing: bool,
    #[serde(default)]
    pub properties: BTreeMap<String, serde_json::Value>,
}

/// Parsed `project.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "type", default)]
    pub wallpaper_type: WallpaperType,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub thumbnail: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub general: GeneralSettings,
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default, rename = "contentrating", alias = "content_rating")]
    pub content_rating: Option<String>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            title: None,
            description: None,
            wallpaper_type: WallpaperType::default(),
            file: None,
            preview: None,
            thumbnail: None,
            author: None,
            tags: Vec::new(),
            general: GeneralSettings::default(),
            version: None,
            content_rating: None,
        }
    }
}

impl Project {
    pub fn from_json_str(json: &str) -> Result<Self, CoreError> {
        let value: serde_json::Value = serde_json::from_str(json)?;
        if !value.is_object() {
            return Err(CoreError::InvalidProject(
                "project.json must contain a JSON object".into(),
            ));
        }
        Ok(serde_json::from_value(value)?)
    }

    pub fn load(path: &Path) -> Result<Self, CoreError> {
        let text = std::fs::read_to_string(path)?;
        Self::from_json_str(&text).map_err(|err| match err {
            CoreError::Json(e) => CoreError::InvalidProject(format!("{}: {e}", path.display())),
            CoreError::InvalidProject(e) => CoreError::InvalidProject(format!("{}: {e}", path.display())),
            other => other,
        })
    }

    pub fn validate(&self, dir: &Path) -> ValidationReport {
        validate_project(self, dir)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IssueSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub severity: IssueSeverity,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ValidationReport {
    pub issues: Vec<ValidationIssue>,
}

impl ValidationReport {
    pub fn is_valid(&self) -> bool {
        !self.issues.iter().any(|i| i.severity == IssueSeverity::Error)
    }

    pub fn errors(&self) -> impl Iterator<Item = &ValidationIssue> {
        self.issues.iter().filter(|i| i.severity == IssueSeverity::Error)
    }

    pub fn warnings(&self) -> impl Iterator<Item = &ValidationIssue> {
        self.issues.iter().filter(|i| i.severity == IssueSeverity::Warning)
    }

    fn push(&mut self, severity: IssueSeverity, code: &str, message: impl Into<String>) {
        self.issues.push(ValidationIssue {
            severity,
            code: code.to_string(),
            message: message.into(),
        });
    }

    fn error(&mut self, code: &str, message: impl Into<String>) {
        self.push(IssueSeverity::Error, code, message);
    }

    fn warning(&mut self, code: &str, message: impl Into<String>) {
        self.push(IssueSeverity::Warning, code, message);
    }
}

/// True if `path` is a non-empty relative path that cannot escape its folder
/// on either Unix or Windows.
pub fn is_safe_relative_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return false;
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return false;
    }
    let mut has_normal = false;
    for part in trimmed.split(['/', '\\']) {
        match part {
            ".." => return false,
            "" | "." => {}
            _ => has_normal = true,
        }
    }
    has_normal
}

pub fn has_allowed_extension(kind: &WallpaperType, file: &str) -> bool {
    let ext = Path::new(file)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match kind {
        WallpaperType::Video => matches!(ext.as_str(), "mp4" | "webm" | "mov" | "m4v" | "avi" | "wmv"),
        WallpaperType::Web => matches!(ext.as_str(), "html" | "htm"),
        WallpaperType::Image => matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif"),
        WallpaperType::Scene => ext == "json",
        WallpaperType::Application | WallpaperType::Unknown(_) => false,
    }
}

/// Validate a project against the directory that holds it.
pub fn validate_project(project: &Project, dir: &Path) -> ValidationReport {
    let mut report = ValidationReport::default();

    match &project.wallpaper_type {
        WallpaperType::Application => report.error(
            "application_not_supported",
            "application wallpapers are not supported on purpose for security",
        ),
        WallpaperType::Unknown(kind) => report.error(
            "unsupported_type",
            format!("unsupported wallpaper type '{kind}'"),
        ),
        _ => {}
    }

    if project
        .title
        .as_deref()
        .map(|t| t.trim().is_empty())
        .unwrap_or(true)
    {
        report.warning("missing_title", "project has no title; the folder name is used");
    }

    match project.file.as_deref() {
        None => report.error("missing_file", "project.json has no 'file' entry"),
        Some(file) if file.trim().is_empty() => {
            report.error("missing_file", "project.json has an empty 'file' entry")
        }
        Some(file) if !is_safe_relative_path(file) => report.error(
            "path_escape",
            format!("content file '{file}' must be a relative path inside the wallpaper folder"),
        ),
        Some(file) => {
            if project.wallpaper_type.is_supported() && !has_allowed_extension(&project.wallpaper_type, file) {
                report.error(
                    "unsupported_extension",
                    format!(
                        "file '{file}' is not a supported {} file",
                        project.wallpaper_type
                    ),
                );
            }
            let content = dir.join(file);
            let exists = content.is_file()
                || (project.wallpaper_type == WallpaperType::Scene
                    && dir.join("scene.pkg").is_file());
            if !exists {
                report.error(
                    "missing_file",
                    format!("content file '{file}' was not found in {}", dir.display()),
                );
            }
        }
    }

    let preview_field = project.preview.as_deref().or(project.thumbnail.as_deref());
    if let Some(preview) = preview_field {
        if !is_safe_relative_path(preview) {
            report.error(
                "path_escape",
                format!("preview '{preview}' must be a relative path inside the wallpaper folder"),
            );
        } else if !dir.join(preview).is_file() {
            report.warning(
                "missing_preview",
                format!("preview '{preview}' was not found; a generated card is used"),
            );
        }
    } else {
        report.warning("missing_preview", "project has no preview image");
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn parses_wallpaper_engine_style_project() {
        let json = r#"{
            "contentrating": "Everyone",
            "description": "A quiet test scene",
            "file": "scene.json",
            "general": {"properties": {"glow": {"value": 3, "type": "slider"}}, "supportsaudioprocessing": true},
            "preview": "preview.jpg",
            "tags": ["Relaxing", "Test"],
            "title": "Test Scene",
            "type": "scene",
            "version": 1,
            "workshopid": "123456"
        }"#;
        let p = Project::from_json_str(json).unwrap();
        assert_eq!(p.title.as_deref(), Some("Test Scene"));
        assert_eq!(p.wallpaper_type, WallpaperType::Scene);
        assert_eq!(p.content_rating.as_deref(), Some("Everyone"));
        assert!(p.general.supportsaudioprocessing);
        assert!(p.general.properties.contains_key("glow"));
        assert_eq!(p.file.as_deref(), Some("scene.json"));
    }

    #[test]
    fn parses_simple_project_and_unknown_fields() {
        let p = Project::from_json_str(r#"{"title":"Loop","type":"video","file":"loop.mp4","extra":42}"#).unwrap();
        assert_eq!(p.wallpaper_type, WallpaperType::Video);
        assert!(p.general.properties.is_empty());
        assert_eq!(p.version, None);
    }

    #[test]
    fn unknown_and_application_types() {
        let p = Project::from_json_str(r#"{"title":"Future","type":"hologram","file":"a.bin"}"#).unwrap();
        assert_eq!(p.wallpaper_type, WallpaperType::Unknown("hologram".into()));
        assert_eq!(serde_json::to_string(&p.wallpaper_type).unwrap(), "\"hologram\"");
        let app = Project::from_json_str(r#"{"type":"application","file":"x.exe"}"#).unwrap();
        assert_eq!(app.wallpaper_type, WallpaperType::Application);
        assert!(!app.wallpaper_type.is_supported());
        let empty = Project::from_json_str(r#"{"title":"No type"}"#).unwrap();
        assert_eq!(empty.wallpaper_type, WallpaperType::Unknown(String::new()));
    }

    #[test]
    fn malformed_json_is_an_error_not_a_panic() {
        assert!(Project::from_json_str("{not json").is_err());
        assert!(Project::from_json_str("[1,2,3]").is_err());
        assert!(Project::from_json_str("null").is_err());
        assert!(Project::from_json_str(r#"{"type": 7}"#).is_err());
    }

    #[test]
    fn wall_type_strings() {
        for (s, t) in [
            ("video", WallpaperType::Video),
            ("web", WallpaperType::Web),
            ("scene", WallpaperType::Scene),
            ("image", WallpaperType::Image),
            ("application", WallpaperType::Application),
            ("Weird", WallpaperType::Unknown("Weird".into())),
        ] {
            let parsed: WallpaperType = s.parse().unwrap();
            assert_eq!(parsed, t);
            assert_eq!(t.to_string(), s);
        }
    }

    #[test]
    fn validation_accepts_video_with_preview() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("loop.mp4"), b"x").unwrap();
        fs::write(dir.path().join("preview.jpg"), b"x").unwrap();
        let p = Project::from_json_str(r#"{"title":"Loop","type":"video","file":"loop.mp4","preview":"preview.jpg"}"#).unwrap();
        let r = p.validate(dir.path());
        assert!(r.is_valid(), "{:?}", r.issues);
        assert_eq!(r.issues.len(), 0);
    }

    #[test]
    fn validation_reports_application_unknown_and_extensions() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("x.exe"), b"x").unwrap();
        let app = Project::from_json_str(r#"{"title":"App","type":"application","file":"x.exe","preview":"p.jpg"}"#).unwrap();
        let r = app.validate(dir.path());
        assert!(!r.is_valid());
        assert!(r.errors().any(|i| i.code == "application_not_supported"));

        let unknown = Project::from_json_str(r#"{"title":"?","type":"mystery","file":"x.bin","preview":"p.jpg"}"#).unwrap();
        let r = unknown.validate(dir.path());
        assert!(r.errors().any(|i| i.code == "unsupported_type"));

        fs::write(dir.path().join("clip.avi.txt"), b"x").unwrap();
        let bad = Project::from_json_str(r#"{"title":"Bad","type":"video","file":"clip.avi.txt","preview":"p.jpg"}"#).unwrap();
        let r = bad.validate(dir.path());
        assert!(r.errors().any(|i| i.code == "unsupported_extension"));
    }

    #[test]
    fn validation_path_escape_and_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        for (file, code) in [
            ("../secret.mp4", "path_escape"),
            ("/etc/passwd", "path_escape"),
            ("C:\\Windows\\win.ini", "path_escape"),
            ("sub/../../x.mp4", "path_escape"),
            ("missing.mp4", "missing_file"),
        ] {
            let p = Project::from_json_str(&format!(r#"{{"title":"X","type":"video","file":"{}","preview":"p.jpg"}}"#, file.replace('\\', "\\\\"))).unwrap();
            let r = p.validate(dir.path());
            assert!(!r.is_valid(), "{file}");
            assert!(r.errors().any(|i| i.code == code), "{file}: {:?}", r.issues);
        }
        let p = Project::from_json_str(r#"{"title":"X","type":"video"}"#).unwrap();
        assert!(p.validate(dir.path()).errors().any(|i| i.code == "missing_file"));
    }

    #[test]
    fn scene_pkg_counts_as_scene_content() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("scene.pkg"), b"PKGV").unwrap();
        let p = Project::from_json_str(r#"{"title":"Packed","type":"scene","file":"scene.json","preview":"preview.jpg"}"#).unwrap();
        let r = p.validate(dir.path());
        assert!(r.is_valid(), "{:?}", r.issues);
        let codes: Vec<_> = r.issues.iter().map(|i| i.code.as_str()).collect();
        assert_eq!(codes, vec!["missing_preview"]);
        // Some Wallpaper Engine exports keep scene.json unpacked next to scene.pkg.
        fs::write(dir.path().join("scene.json"), b"{}").unwrap();
        assert!(p.validate(dir.path()).is_valid());
    }

    #[test]
    fn validation_warns_missing_title_preview_and_bad_preview_path() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("index.html"), b"<html>").unwrap();
        let p = Project::from_json_str(r#"{"type":"web","file":"index.html"}"#).unwrap();
        let r = p.validate(dir.path());
        assert!(r.is_valid());
        assert!(r.warnings().any(|i| i.code == "missing_title"));
        assert!(r.warnings().any(|i| i.code == "missing_preview"));

        let p = Project::from_json_str(r#"{"title":"Web","type":"web","file":"index.html","preview":"../p.png"}"#).unwrap();
        let r = p.validate(dir.path());
        assert!(!r.is_valid());
        assert!(r.errors().any(|i| i.code == "path_escape"));
    }

    #[test]
    fn all_extensions() {
        for (kind, files) in [
            (WallpaperType::Video, vec!["a.mp4", "a.webm", "a.mov", "a.m4v", "a.avi", "a.wmv"]),
            (WallpaperType::Web, vec!["a.html", "a.htm"]),
            (WallpaperType::Image, vec!["a.png", "a.jpg", "a.jpeg", "a.webp", "a.bmp", "a.gif"]),
            (WallpaperType::Scene, vec!["scene.json"]),
        ] {
            for f in files {
                assert!(has_allowed_extension(&kind, f), "{kind} {f}");
            }
            assert!(!has_allowed_extension(&kind, "a.exe"));
        }
    }
}
