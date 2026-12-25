use std::collections::HashSet;
use std::path::{Path, PathBuf};

use fe_pkg::{canonical_entry_path, Package};

use crate::project::resolve_contained_file;
use crate::{
    library_dir, Config, CoreError, Project, ValidationReport, WallpaperType,
};

/// Deepest folder nesting accepted while copying a wallpaper into the library.
const MAX_COPY_DEPTH: usize = 64;
/// Upper bound for the generated folder name (leaves room for a `-N` suffix).
const MAX_SLUG_LEN: usize = 64;
/// How many `-N` suffixes are tried before giving up.
const MAX_ID_ATTEMPTS: u32 = 100_000;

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
            // Dedup roots by their canonical path so `library` and `library/`
            // (or a relative alias) are not scanned twice.
            let key = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone());
            if !seen_dirs.insert(key) {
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

    // Preview candidates in order: explicit `preview`, `thumbnail`, then the
    // conventional names Wallpaper Engine exports use. Every candidate must
    // resolve to a regular file inside the wallpaper folder (symlinks that
    // escape the folder are ignored).
    let mut preview = None;
    let mut candidates: Vec<&str> = Vec::new();
    if let Some(rel) = project.preview.as_deref() {
        candidates.push(rel);
    }
    if let Some(rel) = project.thumbnail.as_deref() {
        candidates.push(rel);
    }
    candidates.extend([
        "preview.jpg",
        "preview.jpeg",
        "preview.png",
        "preview.webp",
        "preview.gif",
        "preview.bmp",
    ]);
    for rel in candidates {
        if let Some(path) = resolve_contained_file(&folder, rel) {
            preview = Some(path);
            break;
        }
    }

    let mut content_file = None;
    if wallpaper_type.is_supported() {
        if wallpaper_type == WallpaperType::Scene {
            if let Some(pkg) = resolve_contained_file(&folder, "scene.pkg") {
                content_file = Some(pkg);
            }
        }
        if content_file.is_none() {
            if let Some(file) = project.file.as_deref() {
                if let Some(path) = resolve_contained_file(&folder, file) {
                    content_file = Some(path);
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

/// Largest single file accepted inside a share bundle.
const MAX_BUNDLE_ENTRY_BYTES: usize = 64 * 1024 * 1024;
/// Largest total unpacked size accepted from a share bundle.
const MAX_BUNDLE_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

/// Bounded, filesystem-safe version of a slug for use as a folder name.
fn safe_folder_slug(slug: &str) -> String {
    let base = if slug.is_empty() { "wallpaper" } else { slug };
    let mut cut = base.len().min(MAX_SLUG_LEN);
    while cut > 0 && !base.is_char_boundary(cut) {
        cut -= 1;
    }
    let trimmed = base[..cut].trim_end_matches('-');
    if trimmed.is_empty() {
        "wallpaper".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Atomically creates a fresh folder `root/<slug>[-N]`. `create_dir` fails with
/// `AlreadyExists` for existing folders, files and symlinks, so two imports can
/// never pick the same destination.
fn create_unique_destination(root: &Path, slug: &str) -> Result<PathBuf, CoreError> {
    let base = safe_folder_slug(slug);
    for n in 1..=MAX_ID_ATTEMPTS {
        let name = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let candidate = root.join(&name);
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }
    Err(CoreError::InvalidInput(
        "could not find a free folder name in the library".into(),
    ))
}

/// State shared by the recursive copy so cycles and escaping links cannot
/// loop forever or pull in files from outside the source folder.
struct CopyState {
    /// Canonical path of the folder being imported.
    root: PathBuf,
    /// Canonical directories currently on the recursion stack.
    active: HashSet<PathBuf>,
    depth: usize,
}

fn copy_dir_contents(src: &Path, dst: &Path, state: &mut CopyState) -> Result<(), CoreError> {
    if state.depth > MAX_COPY_DEPTH {
        return Err(CoreError::InvalidInput(
            "wallpaper folder is nested too deeply".into(),
        ));
    }
    std::fs::create_dir_all(dst)?;
    let mut children: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(src)? {
        children.push(entry?.path());
    }
    children.sort();
    for child in children {
        let meta = std::fs::symlink_metadata(&child)?;
        let name = child
            .file_name()
            .ok_or_else(|| CoreError::InvalidInput("invalid folder entry".into()))?
            .to_os_string();
        let target = dst.join(&name);

        // Follow symlinks only when they stay inside the imported folder, so
        // a link to C:\Windows or a junction cannot leak files into the
        // library. Special files (pipes, sockets, devices) are skipped.
        let real = if meta.file_type().is_symlink() {
            match std::fs::canonicalize(&child) {
                Ok(real) if real.starts_with(&state.root) => real,
                _ => continue,
            }
        } else {
            child.clone()
        };
        let real_meta = if real == child {
            meta
        } else {
            match std::fs::metadata(&real) {
                Ok(m) => m,
                Err(_) => continue,
            }
        };

        if real_meta.is_dir() {
            let canonical = std::fs::canonicalize(&real)?;
            if !canonical.starts_with(&state.root) || !state.active.insert(canonical.clone()) {
                continue;
            }
            state.depth += 1;
            let result = copy_dir_contents(&real, &target, state);
            state.depth -= 1;
            state.active.remove(&canonical);
            result?;
        } else if real_meta.is_file() {
            std::fs::copy(&real, &target)?;
        }
    }
    Ok(())
}

fn validation_error(report: &ValidationReport) -> CoreError {
    let messages: Vec<String> = report
        .errors()
        .map(|i| format!("{}: {}", i.code, i.message))
        .collect();
    CoreError::Validation(messages.join("; "))
}

/// Imports a wallpaper folder or a bare video/image file into the library.
/// Existing folders are never overwritten; a failed import is rolled back.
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
        if ext == "pkg" {
            return import_scene_package(&root, source);
        }
        if ext == "rpkg" {
            return import_share_bundle_into(&root, source);
        }
        let kind = match ext.as_str() {
            "mp4" | "webm" | "mov" | "m4v" | "avi" | "wmv" => WallpaperType::Video,
            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" => WallpaperType::Image,
            _ => {
                return Err(CoreError::InvalidInput(format!(
                    "cannot import '{}': expected a wallpaper folder, a .pkg/.rpkg bundle, or a video/image file",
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
        let dest = create_unique_destination(&root, &slugify(stem))?;
        let result: Result<(), CoreError> = (|| {
            std::fs::copy(source, dest.join(&file_name))?;
            let project = Project {
                title: Some(stem.to_string()),
                wallpaper_type: kind.clone(),
                file: Some(file_name.clone()),
                preview: if kind == WallpaperType::Image {
                    Some(file_name.clone())
                } else {
                    None
                },
                ..Project::default()
            };
            std::fs::write(
                dest.join("project.json"),
                format!("{}\n", serde_json::to_string_pretty(&project)?),
            )?;
            Ok(())
        })();
        if let Err(err) = result {
            let _ = std::fs::remove_dir_all(&dest);
            return Err(err);
        }
        let id = dest
            .file_name()
            .and_then(|n| n.to_str())
            .map(slugify)
            .unwrap_or_else(|| "wallpaper".into());
        let project = match Project::load(&dest.join("project.json")) {
            Ok(p) => p,
            Err(err) => {
                let _ = std::fs::remove_dir_all(&dest);
                return Err(err);
            }
        };
        let entry = build_entry(dest.clone(), id, project);
        if !entry.valid {
            let _ = std::fs::remove_dir_all(&dest);
            return Err(validation_error(&entry.report));
        }
        return Ok(entry);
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
        return Err(validation_error(&report));
    }

    let src_canon = std::fs::canonicalize(source)?;
    let folder_name = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("wallpaper");
    let dest = create_unique_destination(&root, &slugify(folder_name))?;
    let dest_canon = std::fs::canonicalize(&dest).unwrap_or_else(|_| dest.clone());
    // Importing a folder that contains the library itself (for example the
    // user's home folder) would copy the new destination into itself forever.
    if dest_canon.starts_with(&src_canon) {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(CoreError::InvalidInput(format!(
            "cannot import '{}': it contains the RustPaper library folder",
            source.display()
        )));
    }
    let mut state = CopyState {
        root: src_canon.clone(),
        active: HashSet::new(),
        depth: 0,
    };
    state.active.insert(src_canon.clone());
    if let Err(err) = copy_dir_contents(&src_canon, &dest_canon, &mut state) {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(err);
    }
    let id = dest
        .file_name()
        .and_then(|n| n.to_str())
        .map(slugify)
        .unwrap_or_else(|| "wallpaper".into());
    let entry = build_entry(dest.clone(), id, project);
    if !entry.valid {
        // The copy skipped something the source had (for example a symlinked
        // content file); roll back rather than leaving a broken entry behind.
        let _ = std::fs::remove_dir_all(&dest);
        return Err(validation_error(&entry.report));
    }
    Ok(entry)
}

/// Validates an installed folder and rolls it back when it is not a usable
/// wallpaper.
fn install_entry(dest: PathBuf, project: Project) -> Result<LibraryEntry, CoreError> {
    let id = dest
        .file_name()
        .and_then(|n| n.to_str())
        .map(slugify)
        .unwrap_or_else(|| "wallpaper".into());
    let entry = build_entry(dest.clone(), id, project);
    if !entry.valid {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(validation_error(&entry.report));
    }
    Ok(entry)
}

/// Imports a `.pkg` scene package as a scene wallpaper named after the file.
fn import_scene_package(root: &Path, source: &Path) -> Result<LibraryEntry, CoreError> {
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("scene");
    let dest = create_unique_destination(root, &slugify(stem))?;
    let result: Result<Project, CoreError> = (|| {
        let package = Package::open(source)
            .map_err(|e| CoreError::InvalidInput(format!("cannot import '{}': {e}", source.display())))?;
        if package.entries().is_empty() {
            return Err(CoreError::InvalidInput(format!(
                "'{}' contains no files",
                source.display()
            )));
        }
        drop(package);
        std::fs::copy(source, dest.join("scene.pkg"))?;
        let project = Project {
            title: Some(stem.to_string()),
            wallpaper_type: WallpaperType::Scene,
            file: Some("scene.pkg".into()),
            ..Project::default()
        };
        std::fs::write(
            dest.join("project.json"),
            format!("{}\n", serde_json::to_string_pretty(&project)?),
        )?;
        Ok(project)
    })();
    match result {
        Ok(project) => install_entry(dest, project),
        Err(err) => {
            let _ = std::fs::remove_dir_all(&dest);
            Err(err)
        }
    }
}

/// Packs a wallpaper folder into a shareable `.rpkg` bundle: a PKGV package
/// that holds `project.json` and every content file. The folder must be a valid
/// wallpaper. Returns the number of files packed.
pub fn export_share_bundle(folder: &Path, out: &Path) -> Result<usize, CoreError> {
    let project = Project::load(&folder.join("project.json"))?;
    let report = project.validate(folder);
    if !report.is_valid() {
        return Err(validation_error(&report));
    }
    let count = fe_pkg::pack_directory(folder, out).map_err(|e| {
        CoreError::InvalidInput(format!("cannot write bundle '{}': {e}", out.display()))
    })?;
    Ok(count)
}

/// Imports a `.rpkg` share bundle into the library. Existing wallpapers are
/// never overwritten; a failed import is rolled back.
pub fn import_share_bundle(source: &Path) -> Result<LibraryEntry, CoreError> {
    let root = library_dir();
    std::fs::create_dir_all(&root)?;
    import_share_bundle_into(&root, source)
}

fn import_share_bundle_into(root: &Path, source: &Path) -> Result<LibraryEntry, CoreError> {
    let package = Package::open(source)
        .map_err(|e| CoreError::InvalidInput(format!("cannot import bundle '{}': {e}", source.display())))?;
    let project_bytes = package.read_entry("project.json").map_err(|_| {
        CoreError::InvalidProject(format!(
            "bundle '{}' has no project.json",
            source.display()
        ))
    })?;
    let project_text = String::from_utf8(project_bytes)
        .map_err(|_| CoreError::InvalidProject("bundle project.json is not UTF-8".into()))?;
    let project = Project::from_json_str(&project_text)?;
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("wallpaper");
    let dest = create_unique_destination(root, &slugify(stem))?;
    let result: Result<(), CoreError> = (|| {
        let mut total = 0u64;
        for (index, entry) in package.entries().iter().enumerate() {
            let rel = canonical_entry_path(&entry.path).map_err(|e| {
                CoreError::InvalidInput(format!(
                    "bundle entry '{}' is unsafe: {e}",
                    entry.path
                ))
            })?;
            if entry.size as usize > MAX_BUNDLE_ENTRY_BYTES {
                return Err(CoreError::InvalidInput(format!(
                    "bundle entry '{}' is too large ({} bytes, limit {MAX_BUNDLE_ENTRY_BYTES} bytes)",
                    entry.path, entry.size
                )));
            }
            total = total.saturating_add(entry.size);
            if total > MAX_BUNDLE_TOTAL_BYTES {
                return Err(CoreError::InvalidInput(format!(
                    "bundle is too large to unpack (limit {MAX_BUNDLE_TOTAL_BYTES} bytes)"
                )));
            }
            let data = package.read_entry_by_index(index).map_err(|e| {
                CoreError::InvalidInput(format!(
                    "cannot read bundle entry '{}': {e}",
                    entry.path
                ))
            })?;
            let mut target = dest.clone();
            for part in rel.split('/') {
                target.push(part);
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, data)?;
        }
        Ok(())
    })();
    if let Err(err) = result {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(err);
    }
    install_entry(dest, project)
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
        write_project(&gamma, r#"{"title":"Gamma","type":"application","application":{"process":"app.exe"}}"#);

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
        assert!(gamma_entry.valid, "{:?}", gamma_entry.report.issues);
        assert_eq!(gamma_entry.content_file, None);
        assert_eq!(gamma_entry.wallpaper_type, WallpaperType::Application);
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
        write_project(&app, r#"{"title":"App","type":"application"}"#);
        assert!(matches!(
            import_wallpaper(&mut cfg, &app),
            Err(CoreError::Validation(_))
        ));

        // An application wallpaper with a target window is accepted.
        let app_ok = src_root.path().join("app-ok");
        write_project(&app_ok, r#"{"title":"App Ok","type":"application","application":{"process":"game.exe"}}"#);
        let entry = import_wallpaper(&mut cfg, &app_ok).unwrap();
        assert_eq!(entry.wallpaper_type, WallpaperType::Application);
        assert_eq!(entry.content_file, None);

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

    #[test]
    fn scan_dedups_equivalent_roots_and_picks_gif_preview() {
        let root = tempfile::tempdir().unwrap();
        let wall = root.path().join("walls").join("gif-wall");
        write_project(&wall, r#"{"title":"Gif Wall","type":"image","file":"art.png"}"#);
        fs::write(wall.join("art.png"), "x").unwrap();
        fs::write(wall.join("preview.gif"), "GIF89a").unwrap();
        let walls = root.path().join("walls");
        let lib = Library::scan_dirs(&[walls.clone(), walls.join("."), walls.clone()]);
        assert_eq!(lib.entries.len(), 1);
        assert_eq!(lib.entries[0].preview.as_deref(), Some(wall.join("preview.gif").as_path()));
    }

    #[cfg(unix)]
    #[test]
    fn scan_ignores_preview_and_content_links_outside_the_folder() {
        use std::os::unix::fs::symlink;
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.png"), "x").unwrap();
        let root = tempfile::tempdir().unwrap();
        let wall = root.path().join("linked");
        write_project(&wall, r#"{"title":"Linked","type":"image","file":"art.png"}"#);
        fs::write(wall.join("art.png"), "x").unwrap();
        symlink(outside.path().join("secret.png"), wall.join("preview.png")).unwrap();
        let lib = Library::scan_dirs(&[root.path().to_path_buf()]);
        let entry = lib.find("linked").unwrap();
        assert!(entry.valid, "art.png is a real file; the preview link is ignored");
        assert_eq!(entry.preview, None, "preview symlink outside the folder is never used");
        assert_eq!(entry.content_file.as_deref(), Some(wall.join("art.png").as_path()));
    }

    #[cfg(unix)]
    #[test]
    fn import_follows_internal_links_and_skips_escaping_or_cyclic_ones() {
        use std::os::unix::fs::symlink;
        let _lock = ENV_LOCK.lock().unwrap();
        let (_guard, home) = HomeGuard::new();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret.txt"), "secret").unwrap();
        let src_root = tempfile::tempdir().unwrap();
        let src = src_root.path().join("Links");
        write_project(&src, r#"{"title":"Links","type":"web","file":"index.html"}"#);
        fs::write(src.join("index.html"), "<html></html>").unwrap();
        fs::write(src.join("app.js"), "console.log(1)").unwrap();
        symlink(src.join("app.js"), src.join("alias.js")).unwrap();
        symlink(outside.path().join("secret.txt"), src.join("escape.txt")).unwrap();
        symlink(&src, src.join("loop")).unwrap();

        let mut cfg = Config::default();
        let entry = import_wallpaper(&mut cfg, &src).unwrap();
        assert!(entry.valid, "{:?}", entry.report.issues);
        let dest = home.join("library").join("links");
        assert_eq!(fs::read_to_string(dest.join("alias.js")).unwrap(), "console.log(1)");
        assert!(!dest.join("escape.txt").exists(), "escaping symlink is skipped");
        assert!(!dest.join("loop").exists(), "cyclic symlink is skipped");
        assert_eq!(fs::read_to_string(dest.join("index.html")).unwrap(), "<html></html>");
    }

    #[test]
    fn import_rejects_a_folder_that_contains_the_library() {
        let _lock = ENV_LOCK.lock().unwrap();
        let (_guard, home) = HomeGuard::new();
        // The source folder is the home folder itself; the library lives inside it.
        write_project(&home, r#"{"title":"Whole Home","type":"web","file":"index.html"}"#);
        fs::write(home.join("index.html"), "<html></html>").unwrap();
        let mut cfg = Config::default();
        let err = import_wallpaper(&mut cfg, &home).unwrap_err();
        assert!(err.to_string().contains("contains the RustPaper library folder"), "{err}");
        let leftovers: Vec<_> = fs::read_dir(home.join("library")).unwrap().collect();
        assert!(leftovers.is_empty(), "no partial destination folder is left behind");
    }

    #[test]
    fn import_pkg_and_share_bundle_roundtrip() {
        let _lock = ENV_LOCK.lock().unwrap();
        let (_guard, home) = HomeGuard::new();
        let src_root = tempfile::tempdir().unwrap();

        // A bare .pkg scene package becomes a scene wallpaper.
        let pkg_path = src_root.path().join("Neon City.pkg");
        let mut builder = fe_pkg::PkgBuilder::with_version("PKGV0016");
        builder
            .add_file("scene.json", br#"{"layers":[]}"#.to_vec())
            .unwrap();
        builder.write(&pkg_path).unwrap();
        let mut cfg = Config::default();
        let scene = import_wallpaper(&mut cfg, &pkg_path).unwrap();
        assert_eq!(scene.id, "neon-city");
        assert_eq!(scene.wallpaper_type, WallpaperType::Scene);
        assert_eq!(
            scene.content_file.as_deref(),
            Some(home.join("library/neon-city/scene.pkg").as_path())
        );
        assert!(scene.valid);
        // A broken .pkg is rejected and leaves nothing behind.
        let broken = src_root.path().join("Broken.pkg");
        fs::write(&broken, b"not a pkg").unwrap();
        assert!(matches!(import_wallpaper(&mut cfg, &broken), Err(CoreError::InvalidInput(_))));
        assert!(!home.join("library/broken").exists());

        // Folder -> .rpkg bundle -> import into the library.
        let wall = src_root.path().join("Web Wall");
        write_project(
            &wall,
            r#"{"title":"Web Wall","type":"web","file":"index.html","preview":"preview.png","tags":["calm"]}"#,
        );
        fs::write(wall.join("index.html"), "<html><body>hi</body></html>").unwrap();
        fs::write(wall.join("preview.png"), "x").unwrap();
        fs::create_dir_all(wall.join("js")).unwrap();
        fs::write(wall.join("js/app.js"), "1").unwrap();
        let bundle = src_root.path().join("web-wall.rpkg");
        assert_eq!(export_share_bundle(&wall, &bundle).unwrap(), 4);
        let imported = import_share_bundle(&bundle).unwrap();
        assert_eq!(imported.id, "web-wall");
        assert_eq!(imported.title, "Web Wall");
        assert!(imported.valid, "{:?}", imported.report.issues);
        assert_eq!(
            fs::read_to_string(home.join("library/web-wall/js/app.js")).unwrap(),
            "1"
        );
        // Never overwrites: a second import gets a new folder.
        let again = import_share_bundle(&bundle).unwrap();
        assert_eq!(again.id, "web-wall-2");

        // Invalid sources are rejected without leaving folders behind.
        let garbage = src_root.path().join("garbage.rpkg");
        fs::write(&garbage, b"PKGV-not-really").unwrap();
        assert!(import_share_bundle(&garbage).is_err());
        let no_project = src_root.path().join("noproject.rpkg");
        let mut b = fe_pkg::PkgBuilder::new();
        b.add_file("index.html", b"<html></html>".to_vec()).unwrap();
        b.write(&no_project).unwrap();
        assert!(matches!(
            import_share_bundle(&no_project),
            Err(CoreError::InvalidProject(_))
        ));
        let evil = src_root.path().join("evil.rpkg");
        let mut b = fe_pkg::PkgBuilder::new();
        b.add_file(
            "project.json",
            br#"{"title":"Evil","type":"web","file":"missing.html"}"#.to_vec(),
        )
        .unwrap();
        b.write(&evil).unwrap();
        assert!(matches!(
            import_share_bundle(&evil),
            Err(CoreError::Validation(_))
        ));
        assert!(!home.join("library/evil").exists());
        assert!(!home.join("library/garbage").exists());
        assert!(!home.join("library/noproject").exists());

        // An invalid folder cannot be exported.
        let bad_folder = src_root.path().join("bad-folder");
        write_project(&bad_folder, r#"{"title":"Nope","type":"web","file":"missing.html"}"#);
        assert!(matches!(
            export_share_bundle(&bad_folder, &src_root.path().join("bad.rpkg")),
            Err(CoreError::Validation(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn failed_copy_is_rolled_back() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(1) == 0 {
            return; // root ignores the permission bits used to force a failure
        }
        let _lock = ENV_LOCK.lock().unwrap();
        let (_guard, home) = HomeGuard::new();
        let src_root = tempfile::tempdir().unwrap();
        let src = src_root.path().join("Locked");
        write_project(&src, r#"{"title":"Locked","type":"web","file":"index.html"}"#);
        fs::write(src.join("index.html"), "<html></html>").unwrap();
        let locked = src.join("private");
        fs::create_dir_all(&locked).unwrap();
        fs::write(locked.join("data.bin"), "x").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let mut cfg = Config::default();
        let result = import_wallpaper(&mut cfg, &src);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err(), "unreadable folder makes the import fail");
        let leftovers: Vec<_> = fs::read_dir(home.join("library")).unwrap().collect();
        assert!(leftovers.is_empty(), "partial copy is removed on failure");
    }

    #[cfg(unix)]
    #[test]
    fn bare_file_with_unsafe_name_is_rejected_and_rolled_back() {
        let _lock = ENV_LOCK.lock().unwrap();
        let (_guard, home) = HomeGuard::new();
        let src_root = tempfile::tempdir().unwrap();
        // "NUL.mp4" cannot exist on Windows; importing it on Linux must not
        // produce an entry that Windows would resolve to a device or reject.
        let hostile = src_root.path().join("NUL.mp4");
        fs::write(&hostile, b"x").unwrap();
        let mut cfg = Config::default();
        let err = import_wallpaper(&mut cfg, &hostile).unwrap_err();
        assert!(matches!(err, CoreError::Validation(_)), "{err:?}");
        let leftovers: Vec<_> = fs::read_dir(home.join("library")).unwrap().collect();
        assert!(leftovers.is_empty());

        // A very long file name still produces a short, valid id.
        let long = src_root.path().join(format!("{}.mp4", "a".repeat(180)));
        fs::write(&long, b"x").unwrap();
        let entry = import_wallpaper(&mut cfg, &long).unwrap();
        assert!(entry.id.len() <= MAX_SLUG_LEN + 2);
        assert!(entry.folder.is_dir());
        assert!(entry.valid, "{:?}", entry.report.issues);
    }
}
