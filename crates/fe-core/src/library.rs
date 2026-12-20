use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::project::is_safe_relative_path;
use crate::{
    library_dir, Config, CoreError, Project, ValidationReport, WallpaperType,
};

/// A wallpaper found in a library folder.
#[derive(Debug, Clone)]
pub struct LibraryEntry {
    pub id: String,
    pub folder: PathBuf,
    pub project: Project,
    pub title: String,
    pub description: String,
    pub wallpaper_type: WallpaperType,
    pub preview: Option<PathBuf>,
    pub content_file: Option<PathBuf>,
    pub report: ValidationReport,
    pub valid: bool,
}

/// Scanned wallpapers, sorted by title.
#[derive(Debug, Clone, Default)]
pub struct Library {
    pub entries: Vec<LibraryEntry>,
}

impl Library {
    /// Scans the default library folder plus any extra folders.
    pub fn scan(extra_folders: &[PathBuf]) -> Self {
        let mut dirs = vec![library_dir()];
        dirs.extend(extra_folders.iter().cloned());
        Self::scan_dirs(&dirs)
    }

    /// Scans only the given library roots.
    pub fn scan_dirs(dirs: &[PathBuf]) -> Self {
        let mut seen_dirs = HashSet::new();
        let mut entries = Vec::new();
        let mut used_ids: HashSet<String> = HashSet::new();

        for dir in dirs {
            if !seen_dirs.insert(dir.clone()) {
                continue;
            }
            let Ok(read_dir) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut children: Vec<PathBuf> = read_dir
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.is_dir() && p.join("project.json").is_file())
                .collect();
            children.sort();
            for folder in children {
                let Ok(project) = Project::load(&folder.join("project.json")) else {
                    continue;
                };
                let raw_id = folder
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("wallpaper");
                let mut id = slugify(raw_id);
                if id.is_empty() {
                    id = "wallpaper".to_string();
                }
                if !used_ids.insert(id.clone()) {
                    let base = id.clone();
                    let mut n = 2;
                    loop {
                        let candidate = format!("{base}-{n}");
                        if used_ids.insert(candidate.clone()) {
                            id = candidate;
                            break;
                        }
                        n += 1;
                    }
                }
                entries.push(build_entry(folder, id, project));
            }
        }

        entries.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.id.cmp(&b.id))
        });
        Library { entries }
    }

    pub fn find(&self, id: &str) -> Option<&LibraryEntry> {
        self.entries.iter().find(|e| e.id == id)
    }
}

fn build_entry(folder: PathBuf, id: String, project: Project) -> LibraryEntry {
    let report = project.validate(&folder);
    let valid = report.is_valid();
    let fallback_title = folder
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Untitled")
        .to_string();
    let title = project
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .unwrap_or(fallback_title);
    let description = project.description.clone().unwrap_or_default();
    let wallpaper_type = project.wallpaper_type.clone();

    let mut preview = None;
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(rel) = project.preview.as_deref() {
        candidates.push(rel);
    }
    if let Some(rel) = project.thumbnail.as_deref() {
        candidates.push(rel);
    }
    candidates.extend(["preview.jpg", "preview.jpeg", "preview.png", "preview.webp"]);
    for rel in candidates {
        if is_safe_relative_path(rel) {
            let path = folder.join(rel);
            if path.is_file() {
                preview = Some(path);
                break;
            }
        }
    }

    let mut content_file = None;
    if wallpaper_type.is_supported() {
        if wallpaper_type == WallpaperType::Scene {
            let pkg = folder.join("scene.pkg");
            if pkg.is_file() {
                content_file = Some(pkg);
            }
        }
        if content_file.is_none() {
            if let Some(file) = project.file.as_deref() {
                if is_safe_relative_path(file) {
                    let path = folder.join(file);
                    if path.is_file() {
                        content_file = Some(path);
                    }
                }
            }
        }
    }

    LibraryEntry {
        id,
        folder,
        project,
        title,
        description,
        wallpaper_type,
        preview,
        content_file,
        report,
        valid,
    }
}

/// Turns a folder or title into a lowercase ASCII id.
pub fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() {
            pending_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

fn unique_destination(root: &Path, slug: &str) -> PathBuf {
    let base = if slug.is_empty() { "wallpaper" } else { slug };
    let mut n = 1;
    loop {
        let name = if n == 1 {
            base.to_string()
        } else {
            format!("{base}-{n}")
        };
        let candidate = root.join(name);
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

fn copy_regular_files(src: &Path, dst: &Path) -> Result<(), CoreError> {
    std::fs::create_dir_all(dst)?;
    let mut children: Vec<PathBuf> = std::fs::read_dir(src)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    children.sort();
    for child in children {
        let meta = std::fs::symlink_metadata(&child)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            let name = child
                .file_name()
                .ok_or_else(|| CoreError::InvalidInput("invalid folder entry".into()))?;
            copy_regular_files(&child, &dst.join(name))?;
        } else if meta.is_file() {
            let name = child
                .file_name()
                .ok_or_else(|| CoreError::InvalidInput("invalid file entry".into()))?;
            std::fs::copy(&child, dst.join(name))?;
        }
    }
    Ok(())
}

/// Imports a wallpaper folder or a bare video/image file into the library.
/// Existing folders are never overwritten.
pub fn import_wallpaper(config: &mut Config, source: &Path) -> Result<LibraryEntry, CoreError> {
    let _ = config;
    let root = library_dir();
    std::fs::create_dir_all(&root)?;

    let meta = std::fs::metadata(source).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            CoreError::NotFound(format!("{}", source.display()))
        } else {
            CoreError::Io(e)
        }
    })?;

    if meta.is_file() {
        let ext = source
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        let kind = match ext.as_str() {
            "mp4" | "webm" | "mov" | "m4v" | "avi" | "wmv" => WallpaperType::Video,
            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" => WallpaperType::Image,
            _ => {
                return Err(CoreError::InvalidInput(format!(
                    "cannot import '{}': expected a wallpaper folder or a video/image file",
                    source.display()
                )))
            }
        };
        let stem = source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("wallpaper");
        let file_name = source
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| CoreError::InvalidInput("source file has no usable name".into()))?
            .to_string();
        let slug = slugify(stem);
        let dest = unique_destination(&root, &slug);
        std::fs::create_dir_all(&dest)?;
        std::fs::copy(source, dest.join(&file_name))?;
        let project = Project {
            title: Some(stem.to_string()),
            wallpaper_type: kind.clone(),
            file: Some(file_name.clone()),
            preview: if kind == WallpaperType::Image {
                Some(file_name)
            } else {
                None
            },
            ..Project::default()
        };
        std::fs::write(
            dest.join("project.json"),
            format!("{}\n", serde_json::to_string_pretty(&project)?),
        )?;
        let id = dest
            .file_name()
            .and_then(|n| n.to_str())
            .map(slugify)
            .unwrap_or_else(|| "wallpaper".into());
        return Ok(build_entry(dest, id, project));
    }

    if !meta.is_dir() {
        return Err(CoreError::InvalidInput(format!(
            "'{}' is not a folder or regular file",
            source.display()
        )));
    }

    let project_path = source.join("project.json");
    if !project_path.is_file() {
        return Err(CoreError::InvalidProject(format!(
            "{} has no project.json",
            source.display()
        )));
    }
    let project = Project::load(&project_path)?;
    let report = project.validate(source);
    if !report.is_valid() {
        let messages: Vec<String> = report
            .errors()
            .map(|i| format!("{}: {}", i.code, i.message))
            .collect();
        return Err(CoreError::Validation(messages.join("; ")));
    }

    let folder_name = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("wallpaper");
    let dest = unique_destination(&root, &slugify(folder_name));
    copy_regular_files(source, &dest)?;
    let id = dest
        .file_name()
        .and_then(|n| n.to_str())
        .map(slugify)
        .unwrap_or_else(|| "wallpaper".into());
    Ok(build_entry(dest, id, project))
}

#[allow(dead_code)]
fn _assert_entry_paths_are_safe(entry: &LibraryEntry) -> bool {
    entry
        .preview
        .as_ref()
        .map(|p| p.starts_with(&entry.folder))
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Mutex;

    // Tests that change RUSTPAPER_HOME must not run in parallel with each other.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct HomeGuard {
        old: Option<String>,
        _dir: tempfile::TempDir,
    }

    impl HomeGuard {
        fn new() -> (Self, PathBuf) {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().to_path_buf();
            let old = std::env::var("RUSTPAPER_HOME").ok();
            std::env::set_var("RUSTPAPER_HOME", &home);
            (
                Self {
                    old,
                    _dir: dir,
                },
                home,
            )
        }
    }

    impl Drop for HomeGuard {
        fn drop(&mut self) {
            match &self.old {
                Some(v) => std::env::set_var("RUSTPAPER_HOME", v),
                None => std::env::remove_var("RUSTPAPER_HOME"),
            }
        }
    }

    fn write_project(dir: &Path, json: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("project.json"), json).unwrap();
    }

    #[test]
    fn slugify_examples() {
        assert_eq!(slugify("Aurora Drift!"), "aurora-drift");
        assert_eq!(slugify("  __Hello---World__  "), "hello-world");
        assert_eq!(slugify("???"), "");
        assert_eq!(slugify("MiXeD 123"), "mixed-123");
    }

    #[test]
    fn scan_dirs_builds_entries_and_resolves_preview_and_content() {
        let root = tempfile::tempdir().unwrap();
        let scenes = root.path().join("scenes");
        let videos = root.path().join("videos");

        let alpha = scenes.join("alpha");
        write_project(&alpha, r#"{"title":"Alpha","type":"scene","file":"scene.json"}"#);
        fs::write(alpha.join("scene.json"), "{}").unwrap();
        fs::write(alpha.join("scene.pkg"), "PKGV").unwrap();
        fs::write(alpha.join("preview.png"), "x").unwrap();

        let beta = scenes.join("beta");
        write_project(&beta, r#"{"title":"Beta","type":"video","file":"clip.mp4","thumbnail":"thumb.jpg"}"#);
        fs::write(beta.join("clip.mp4"), "x").unwrap();
        fs::write(beta.join("thumb.jpg"), "x").unwrap();

        // malformed project.json is skipped
        let broken = scenes.join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("project.json"), "{not json").unwrap();

        // folder without project.json is skipped
        fs::create_dir_all(scenes.join("empty")).unwrap();

        let gamma = videos.join("Gamma");
        write_project(&gamma, r#"{"title":"Gamma","type":"application","file":"app.exe"}"#);
        fs::write(gamma.join("app.exe"), "x").unwrap();

        let lib = Library::scan_dirs(&[scenes.clone(), videos.clone(), scenes.clone()]);
        let titles: Vec<_> = lib.entries.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, vec!["Alpha", "Beta", "Gamma"]);

        let alpha_entry = lib.find("alpha").unwrap();
        assert!(alpha_entry.valid);
        assert_eq!(alpha_entry.content_file.as_deref(), Some(alpha.join("scene.pkg").as_path()));
        assert_eq!(alpha_entry.preview.as_deref(), Some(alpha.join("preview.png").as_path()));
        assert_eq!(alpha_entry.description, "");

        let beta_entry = lib.find("beta").unwrap();
        assert!(beta_entry.valid);
        assert_eq!(beta_entry.content_file.as_deref(), Some(beta.join("clip.mp4").as_path()));
        assert_eq!(beta_entry.preview.as_deref(), Some(beta.join("thumb.jpg").as_path()));
        assert!(beta_entry.report.warnings().any(|i| i.code == "missing_title" || i.code == "missing_preview") || beta_entry.valid);

        let gamma_entry = lib.find("gamma").unwrap();
        assert!(!gamma_entry.valid);
        assert!(gamma_entry.report.errors().any(|i| i.code == "application_not_supported"));
        assert_eq!(gamma_entry.content_file, None);
    }

    #[test]
    fn scan_enforces_unique_ids_and_title_fallback() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("one").join("My Wall");
        let b = root.path().join("two").join("my-wall");
        write_project(&a, r#"{"type":"video","file":"v.mp4"}"#);
        write_project(&b, r#"{"type":"video","file":"v.mp4"}"#);
        fs::write(a.join("v.mp4"), "x").unwrap();
        fs::write(b.join("v.mp4"), "x").unwrap();
        let lib = Library::scan_dirs(&[root.path().join("one"), root.path().join("two")]);
        assert_eq!(lib.entries.len(), 2);
        let mut ids: Vec<_> = lib.entries.iter().map(|e| e.id.clone()).collect();
        ids.sort();
        assert_eq!(ids, vec!["my-wall", "my-wall-2"]);
        // Titles fall back to folder names (case differs between the two roots).
        assert!(lib.entries.iter().any(|e| e.title == "My Wall"));
        assert_eq!(lib.find("my-wall-2").unwrap().title, "my-wall");
    }

    #[test]
    fn scan_uses_default_library_and_extras() {
        let _lock = ENV_LOCK.lock().unwrap();
        let (_guard, home) = HomeGuard::new();
        let lib_dir = home.join("library");
        write_project(&lib_dir.join("aurora"), r#"{"title":"Aurora","type":"video","file":"a.mp4"}"#);
        fs::write(lib_dir.join("aurora").join("a.mp4"), "x").unwrap();
        let extra = home.join("extra");
        write_project(&extra.join("extra-wall"), r#"{"title":"Extra","type":"video","file":"e.mp4"}"#);
        fs::write(extra.join("extra-wall").join("e.mp4"), "x").unwrap();

        let mut cfg = Config::default();
        cfg.library_folders.push(extra.clone());
        let lib = cfg.list_wallpapers();
        let ids: Vec<_> = lib.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["aurora", "extra-wall"]);
    }

    #[test]
    fn import_folder_copies_and_validates() {
        let _lock = ENV_LOCK.lock().unwrap();
        let (_guard, home) = HomeGuard::new();
        let src_root = tempfile::tempdir().unwrap();
        let src = src_root.path().join("My Scene");
        write_project(&src, r#"{"title":"My Scene","type":"web","file":"index.html","preview":"preview.jpg"}"#);
        fs::write(src.join("index.html"), "<html></html>").unwrap();
        fs::write(src.join("preview.jpg"), "x").unwrap();
        fs::create_dir_all(src.join("js")).unwrap();
        fs::write(src.join("js/app.js"), "console.log(1)").unwrap();

        let mut cfg = Config::default();
        let entry = import_wallpaper(&mut cfg, &src).unwrap();
        assert_eq!(entry.id, "my-scene");
        assert_eq!(entry.title, "My Scene");
        assert!(entry.valid);
        let dest = home.join("library").join("my-scene");
        assert_eq!(entry.folder, dest);
        assert_eq!(fs::read_to_string(dest.join("js/app.js")).unwrap(), "console.log(1)");

        // importing again never overwrites: creates -2
        let second = import_wallpaper(&mut cfg, &src).unwrap();
        assert_eq!(second.id, "my-scene-2");
        assert!(home.join("library").join("my-scene-2").is_dir());
        assert_eq!(cfg.list_wallpapers().entries.len(), 2);
    }

    #[test]
    fn import_rejects_invalid_folder() {
        let _lock = ENV_LOCK.lock().unwrap();
        let (_guard, _home) = HomeGuard::new();
        let src_root = tempfile::tempdir().unwrap();
        let no_project = src_root.path().join("plain");
        fs::create_dir_all(&no_project).unwrap();
        let mut cfg = Config::default();
        assert!(matches!(
            import_wallpaper(&mut cfg, &no_project),
            Err(CoreError::InvalidProject(_))
        ));

        let app = src_root.path().join("app");
        write_project(&app, r#"{"title":"App","type":"application","file":"x.exe"}"#);
        fs::write(app.join("x.exe"), "x").unwrap();
        assert!(matches!(
            import_wallpaper(&mut cfg, &app),
            Err(CoreError::Validation(_))
        ));

        let missing = src_root.path().join("nope");
        assert!(matches!(
            import_wallpaper(&mut cfg, &missing),
            Err(CoreError::NotFound(_))
        ));
    }

    #[test]
    fn import_bare_video_and_image() {
        let _lock = ENV_LOCK.lock().unwrap();
        let (_guard, home) = HomeGuard::new();
        let src_root = tempfile::tempdir().unwrap();
        let video = src_root.path().join("Ocean Loop.mp4");
        fs::write(&video, b"fake mp4").unwrap();
        let image = src_root.path().join("paper_moon.png");
        fs::write(&image, b"fake png").unwrap();
        let junk = src_root.path().join("notes.txt");
        fs::write(&junk, b"x").unwrap();

        let mut cfg = Config::default();
        let v = import_wallpaper(&mut cfg, &video).unwrap();
        assert_eq!(v.id, "ocean-loop");
        assert_eq!(v.title, "Ocean Loop");
        assert_eq!(v.wallpaper_type, WallpaperType::Video);
        assert!(v.valid);
        assert_eq!(v.preview, None);
        assert_eq!(v.content_file.as_deref(), Some(home.join("library/ocean-loop/Ocean Loop.mp4").as_path()));

        let i = import_wallpaper(&mut cfg, &image).unwrap();
        assert_eq!(i.id, "paper-moon");
        assert_eq!(i.wallpaper_type, WallpaperType::Image);
        assert!(i.valid);
        assert_eq!(i.preview, i.content_file);
        assert!(i.report.is_valid());

        assert!(matches!(import_wallpaper(&mut cfg, &junk), Err(CoreError::InvalidInput(_))));
        // imported project.json is loadable
        let p = Project::load(&home.join("library/ocean-loop/project.json")).unwrap();
        assert_eq!(p.title.as_deref(), Some("Ocean Loop"));
    }
}
