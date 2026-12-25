//! `scene.pkg` container reader and writer.
//!
//! Layout (little endian), as documented by the community RePKG and
//! linux-wallpaperengine projects:
//!
//! ```text
//! u32 version_len | version bytes ("PKGV0005") | u32 entry_count
//! repeat entry_count:
//!     u32 path_len | path bytes | u32 offset | u32 size
//! data section: entry bytes, where offset is relative to its start
//! ```
//!
//! The reader is tolerant of newer `PKGV` versions but strict about bounds
//! and unsafe paths.

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const MAGIC_PREFIX: &str = "PKGV";
const DEFAULT_VERSION: &str = "PKGV0005";
const MAX_ENTRIES: u32 = 1_000_000;
const MAX_PATH_LEN: u32 = 4096;
const MAX_VERSION_LEN: u32 = 64;
/// Largest single entry read or packed into memory. Real scene packages hold
/// textures and JSON, so this generous cap only stops hostile or corrupt
/// packages from forcing multi-gigabyte allocations.
const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
/// Deepest directory nesting `pack_directory` follows.
const MAX_PACK_DEPTH: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum PkgError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a PKGV package (bad magic)")]
    InvalidMagic,
    #[error("invalid package version: {0}")]
    InvalidVersion(String),
    #[error("package is truncated")]
    Truncated,
    #[error("package declares too many entries")]
    TooManyEntries,
    #[error("invalid UTF-8 in package")]
    InvalidUtf8,
    #[error("unsafe entry path")]
    UnsafePath,
    #[error("duplicate entry: {0}")]
    DuplicateEntry(String),
    #[error("entry not found: {0}")]
    EntryNotFound(String),
    #[error("entry data lies outside the data section")]
    EntryOutOfBounds,
    #[error("entry index {0} is out of range")]
    InvalidIndex(usize),
    #[error("invalid package data: {0}")]
    InvalidData(String),
}

/// One file inside a package. `offset` is relative to the data section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageEntry {
    pub path: String,
    pub offset: u64,
    pub size: u64,
}

#[derive(Debug, Clone)]
enum Backing {
    Bytes(Arc<[u8]>),
    File { path: PathBuf, len: u64 },
}

/// A parsed `scene.pkg`. File-backed packages keep data on disk and read
/// entries on demand.
#[derive(Debug, Clone)]
pub struct Package {
    version: String,
    entries: Vec<PackageEntry>,
    data_start: u64,
    backing: Backing,
}

impl Package {
    /// Opens and indexes a package file without loading the data section.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, PkgError> {
        let path = path.as_ref().to_path_buf();
        let file = File::open(&path)?;
        let total_len = file.metadata()?.len();
        let mut reader = BufReader::new(file);
        let (version, entries, data_start) = parse_header(&mut reader, total_len)?;
        Ok(Package {
            version,
            entries,
            data_start,
            backing: Backing::File { path, len: total_len },
        })
    }

    /// Parses a package already held in memory.
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Result<Self, PkgError> {
        let bytes: Vec<u8> = bytes.into();
        let total_len = bytes.len() as u64;
        let mut cursor = Cursor::new(bytes.as_slice());
        let (version, entries, data_start) = parse_header(&mut cursor, total_len)?;
        Ok(Package {
            version,
            entries,
            data_start,
            backing: Backing::Bytes(Arc::from(bytes)),
        })
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn entries(&self) -> &[PackageEntry] {
        &self.entries
    }

    pub fn data_start(&self) -> u64 {
        self.data_start
    }

    /// Finds an entry by path. Backslashes are normalized, leading `./` is
    /// ignored, and a case-insensitive match is tried when the exact one fails.
    pub fn resolve_path(&self, path: &str) -> Option<&PackageEntry> {
        let key = normalize_lookup(path);
        if let Some(entry) = self.entries.iter().find(|e| e.path == key) {
            return Some(entry);
        }
        self.entries
            .iter()
            .find(|e| e.path.eq_ignore_ascii_case(&key))
    }

    pub fn contains(&self, path: &str) -> bool {
        self.resolve_path(path).is_some()
    }

    pub fn read_entry(&self, path: &str) -> Result<Vec<u8>, PkgError> {
        let key = normalize_lookup(path);
        let index = self
            .entries
            .iter()
            .position(|e| e.path == key)
            .or_else(|| {
                self.entries
                    .iter()
                    .position(|e| e.path.eq_ignore_ascii_case(&key))
            })
            .ok_or_else(|| PkgError::EntryNotFound(path.to_string()))?;
        self.read_entry_by_index(index)
    }

    pub fn read_entry_by_index(&self, index: usize) -> Result<Vec<u8>, PkgError> {
        let entry = self
            .entries
            .get(index)
            .ok_or(PkgError::InvalidIndex(index))?;
        self.read_range(entry.offset, entry.size)
    }

    fn read_range(&self, offset: u64, size: u64) -> Result<Vec<u8>, PkgError> {
        if size > MAX_ENTRY_BYTES {
            return Err(PkgError::InvalidData(format!(
                "entry is too large to read ({size} bytes, limit {MAX_ENTRY_BYTES})"
            )));
        }
        let size_usize = usize::try_from(size)
            .map_err(|_| PkgError::InvalidData("entry is too large for this machine".into()))?;
        let start = self
            .data_start
            .checked_add(offset)
            .ok_or(PkgError::EntryOutOfBounds)?;
        let end = start.checked_add(size).ok_or(PkgError::EntryOutOfBounds)?;
        match &self.backing {
            Backing::Bytes(bytes) => {
                if end > bytes.len() as u64 {
                    return Err(PkgError::EntryOutOfBounds);
                }
                let start = usize::try_from(start).map_err(|_| PkgError::EntryOutOfBounds)?;
                let end = usize::try_from(end).map_err(|_| PkgError::EntryOutOfBounds)?;
                Ok(bytes[start..end].to_vec())
            }
            Backing::File { path, len } => {
                if end > *len {
                    return Err(PkgError::EntryOutOfBounds);
                }
                // Fallible allocation: a sparse or growing file must not abort
                // the process through an infallible `vec![0; n]`.
                let mut out = Vec::new();
                out.try_reserve_exact(size_usize).map_err(|_| {
                    PkgError::InvalidData("not enough memory to read entry".into())
                })?;
                out.resize(size_usize, 0);
                let mut file = File::open(path)?;
                file.seek(SeekFrom::Start(start))?;
                file.read_exact(&mut out).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        PkgError::Truncated
                    } else {
                        PkgError::Io(e)
                    }
                })?;
                Ok(out)
            }
        }
    }
}

fn read_exact_truncated<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<(), PkgError> {
    reader.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            PkgError::Truncated
        } else {
            PkgError::Io(e)
        }
    })
}

fn read_u32<R: Read>(reader: &mut R) -> Result<u32, PkgError> {
    let mut buf = [0u8; 4];
    read_exact_truncated(reader, &mut buf)?;
    Ok(u32::from_le_bytes(buf))
}

fn parse_header<R: Read>(
    reader: &mut R,
    total_len: u64,
) -> Result<(String, Vec<PackageEntry>, u64), PkgError> {
    let version_len = read_u32(reader)?;
    if version_len == 0 || version_len > MAX_VERSION_LEN {
        return Err(PkgError::InvalidVersion(format!(
            "version length {version_len} is invalid"
        )));
    }
    let mut version_bytes = vec![0u8; version_len as usize];
    read_exact_truncated(reader, &mut version_bytes)?;
    let version = String::from_utf8(version_bytes).map_err(|_| PkgError::InvalidUtf8)?;
    if !version.starts_with(MAGIC_PREFIX) {
        return Err(PkgError::InvalidMagic);
    }

    let count = read_u32(reader)?;
    if count > MAX_ENTRIES {
        return Err(PkgError::TooManyEntries);
    }
    // Header bytes consumed so far: version_len field + version + count field.
    let mut consumed: u64 = 4 + u64::from(version_len) + 4;
    let remaining = total_len.checked_sub(consumed).ok_or(PkgError::Truncated)?;
    // Every entry needs at least 4 (path_len) + 1 (path) + 8 (offset/size).
    if u64::from(count).saturating_mul(13) > remaining {
        return Err(PkgError::Truncated);
    }

    let mut entries: Vec<PackageEntry> = Vec::with_capacity(count as usize);
    let mut seen: HashSet<String> = HashSet::with_capacity(count as usize);
    for _ in 0..count {
        let path_len = read_u32(reader)?;
        consumed += 4;
        if path_len == 0 || path_len > MAX_PATH_LEN {
            return Err(PkgError::InvalidData(format!(
                "entry path length {path_len} is invalid"
            )));
        }
        let mut path_bytes = vec![0u8; path_len as usize];
        read_exact_truncated(reader, &mut path_bytes)?;
        consumed += u64::from(path_len);
        let raw = String::from_utf8(path_bytes).map_err(|_| PkgError::InvalidUtf8)?;
        let path = canonical_entry_path(&raw)?;
        // Two entries whose names differ only by case would resolve to the same
        // file when extracted on Windows; reject the package instead of picking
        // one silently.
        if !seen.insert(path.to_ascii_lowercase()) {
            return Err(PkgError::DuplicateEntry(path));
        }
        let offset = read_u32(reader)?;
        let size = read_u32(reader)?;
        consumed += 8;
        entries.push(PackageEntry {
            path,
            offset: u64::from(offset),
            size: u64::from(size),
        });
    }

    let data_start = consumed;
    let data_len = total_len.checked_sub(data_start).ok_or(PkgError::Truncated)?;
    for entry in &entries {
        let end = entry.offset.checked_add(entry.size).ok_or(PkgError::EntryOutOfBounds)?;
        if end > data_len {
            return Err(PkgError::EntryOutOfBounds);
        }
    }
    Ok((version, entries, data_start))
}

/// Validates and normalizes a package entry path. Returns an error for empty,
/// absolute, drive-prefixed, or parent-traversing paths, as well as for names
/// that are ambiguous or dangerous on Windows (colons, control characters,
/// reserved device names, trailing dots or spaces).
pub fn canonical_entry_path(raw: &str) -> Result<String, PkgError> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(PkgError::UnsafePath);
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(PkgError::UnsafePath);
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(PkgError::UnsafePath);
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return Err(PkgError::UnsafePath);
    }
    let mut parts = Vec::new();
    for part in raw.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return Err(PkgError::UnsafePath),
            other => {
                // A colon creates an alternate data stream on Windows.
                if other.contains(':') {
                    return Err(PkgError::UnsafePath);
                }
                // Windows strips trailing dots/spaces, which aliases names.
                if other.ends_with('.') || other.ends_with(' ') {
                    return Err(PkgError::UnsafePath);
                }
                if is_reserved_windows_name(other) {
                    return Err(PkgError::UnsafePath);
                }
                parts.push(other);
            }
        }
    }
    if parts.is_empty() {
        return Err(PkgError::UnsafePath);
    }
    let joined = parts.join("/");
    if joined.len() > MAX_PATH_LEN as usize {
        return Err(PkgError::UnsafePath);
    }
    Ok(joined)
}

/// Windows device names (`CON`, `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`, ...)
/// are unusable as regular file names, with or without an extension.
fn is_reserved_windows_name(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part);
    let upper = stem.trim_end_matches([' ', '.']).to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return true;
    }
    let bytes = upper.as_bytes();
    bytes.len() == 4
        && (upper.starts_with("COM") || upper.starts_with("LPT"))
        && (b'1'..=b'9').contains(&bytes[3])
}

fn normalize_lookup(path: &str) -> String {
    let mut s = path.replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    s.trim_start_matches('/').to_string()
}

/// Builds PKGV packages.
#[derive(Debug, Clone)]
pub struct PkgBuilder {
    version: String,
    entries: Vec<(String, Vec<u8>)>,
}

impl Default for PkgBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl PkgBuilder {
    pub fn new() -> Self {
        Self {
            version: DEFAULT_VERSION.to_string(),
            entries: Vec::new(),
        }
    }

    pub fn with_version(version: &str) -> Self {
        Self {
            version: version.to_string(),
            entries: Vec::new(),
        }
    }

    pub fn add_file(&mut self, path: &str, data: impl Into<Vec<u8>>) -> Result<(), PkgError> {
        let path = canonical_entry_path(path)?;
        if self.entries.len() >= MAX_ENTRIES as usize {
            return Err(PkgError::TooManyEntries);
        }
        if self.entries.iter().any(|(p, _)| p.eq_ignore_ascii_case(&path)) {
            return Err(PkgError::DuplicateEntry(path));
        }
        let data = data.into();
        if data.len() as u64 > MAX_ENTRY_BYTES {
            return Err(PkgError::InvalidData(format!(
                "entry '{path}' is too large to pack ({} bytes, limit {MAX_ENTRY_BYTES})",
                data.len()
            )));
        }
        self.entries.push((path, data));
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn validate_version(&self) -> Result<(), PkgError> {
        if !self.version.starts_with(MAGIC_PREFIX)
            || self.version.len() < MAGIC_PREFIX.len()
            || self.version.len() > MAX_VERSION_LEN as usize
            || self.version.chars().any(|c| c.is_control())
        {
            return Err(PkgError::InvalidVersion(self.version.clone()));
        }
        Ok(())
    }

    pub fn build_bytes(&self) -> Result<Vec<u8>, PkgError> {
        self.validate_version()?;
        if self.entries.len() > MAX_ENTRIES as usize {
            return Err(PkgError::TooManyEntries);
        }
        // Validate every entry and compute the final data size before
        // allocating the output buffer, so an oversized package fails fast.
        let mut data_size: u64 = 0;
        let mut header_size: u64 = 8 + self.version.len() as u64;
        for (path, data) in &self.entries {
            if path.len() > MAX_PATH_LEN as usize {
                return Err(PkgError::UnsafePath);
            }
            let size = u32::try_from(data.len())
                .map_err(|_| PkgError::InvalidData(format!("entry '{path}' is larger than 4 GiB")))?;
            if data.len() as u64 > MAX_ENTRY_BYTES {
                return Err(PkgError::InvalidData(format!(
                    "entry '{path}' is too large to pack"
                )));
            }
            data_size = data_size
                .checked_add(u64::from(size))
                .ok_or_else(|| PkgError::InvalidData("package data exceeds 4 GiB".into()))?;
            header_size = header_size
                .checked_add(12 + path.len() as u64)
                .ok_or_else(|| PkgError::InvalidData("package header is too large".into()))?;
        }
        let total = header_size
            .checked_add(data_size)
            .ok_or_else(|| PkgError::InvalidData("package is too large".into()))?;
        if data_size > u64::from(u32::MAX) || total > u64::from(u32::MAX) {
            return Err(PkgError::InvalidData("package is too large (4 GiB limit)".into()));
        }
        let mut out: Vec<u8> = Vec::new();
        out.try_reserve_exact(total as usize)
            .map_err(|_| PkgError::InvalidData("not enough memory to build the package".into()))?;
        out.extend_from_slice(&(self.version.len() as u32).to_le_bytes());
        out.extend_from_slice(self.version.as_bytes());
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        let mut offset: u32 = 0;
        for (path, data) in &self.entries {
            out.extend_from_slice(&(path.len() as u32).to_le_bytes());
            out.extend_from_slice(path.as_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            offset = offset
                .checked_add(data.len() as u32)
                .ok_or_else(|| PkgError::InvalidData("package data exceeds 4 GiB".into()))?;
        }
        for (_, data) in &self.entries {
            out.extend_from_slice(data);
        }
        Ok(out)
    }

    /// Writes the package atomically: temp file next to `path`, sync, rename.
    pub fn write(&self, path: impl AsRef<Path>) -> Result<(), PkgError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let bytes = self.build_bytes()?;
        let path = path.as_ref();
        if path.is_dir() {
            return Err(PkgError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{} is a directory", path.display()),
            )));
        }
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(parent) = parent {
            std::fs::create_dir_all(parent)?;
        }
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "scene.pkg".to_string());
        let mut created = None;
        for attempt in 0..64u32 {
            let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
            let tmp = path.with_file_name(format!(
                ".{file_name}.{}.{}.{}.tmp",
                std::process::id(),
                nonce,
                attempt
            ));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
            {
                Ok(file) => {
                    created = Some((tmp, file));
                    break;
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err.into()),
            }
        }
        let Some((tmp, mut file)) = created else {
            return Err(PkgError::InvalidData("could not create a temporary file".into()));
        };
        let write_result: std::io::Result<()> = (|| {
            use std::io::Write;
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        drop(file);
        if let Err(err) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        if let Err(err) = std::fs::rename(&tmp, path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }
}

/// Packs every regular file under `dir` into a PKGV0005 package at `out`.
/// Returns the number of files packed. Symlinks and links that leave `dir`
/// are skipped, and an output file inside `dir` is never packed into itself.
pub fn pack_directory(dir: impl AsRef<Path>, out: impl AsRef<Path>) -> Result<usize, PkgError> {
    let dir = dir.as_ref();
    let out = out.as_ref();
    let root = std::fs::canonicalize(dir)?;
    if !root.is_dir() {
        return Err(PkgError::InvalidData(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    let exclude = canonical_target(out);
    let mut builder = PkgBuilder::new();
    let mut state = CollectState {
        root: root.clone(),
        active: HashSet::new(),
        exclude,
        depth: 0,
    };
    state.active.insert(root.clone());
    collect_into_builder(&root, "", &mut builder, &mut state)?;
    let count = builder.len();
    builder.write(out)?;
    Ok(count)
}

/// Best-effort canonical path for an output file that may not exist yet.
fn canonical_target(out: &Path) -> Option<PathBuf> {
    if let Ok(canon) = std::fs::canonicalize(out) {
        return Some(canon);
    }
    let file = out.file_name()?;
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Some(std::fs::canonicalize(parent).ok()?.join(file))
}

struct CollectState {
    root: PathBuf,
    active: HashSet<PathBuf>,
    exclude: Option<PathBuf>,
    depth: usize,
}

fn collect_into_builder(
    dir: &Path,
    prefix: &str,
    builder: &mut PkgBuilder,
    state: &mut CollectState,
) -> Result<(), PkgError> {
    if state.depth > MAX_PACK_DEPTH {
        return Err(PkgError::InvalidData(
            "folder is nested too deeply to pack".into(),
        ));
    }
    let mut children: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        children.push(entry?.path());
    }
    children.sort();
    for child in children {
        let meta = std::fs::symlink_metadata(&child)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if let Some(exclude) = &state.exclude {
            let candidate = std::fs::canonicalize(&child).unwrap_or_else(|_| child.clone());
            if &candidate == exclude {
                continue;
            }
        }
        let name = child
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| PkgError::InvalidData("non-UTF-8 file name".into()))?;
        let rel = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        if meta.is_dir() {
            // Junctions and mount points are not symlinks, so check that the
            // directory really lives under the folder being packed.
            let canonical = std::fs::canonicalize(&child)?;
            if !canonical.starts_with(&state.root) || !state.active.insert(canonical.clone()) {
                continue;
            }
            state.depth += 1;
            let result = collect_into_builder(&child, &rel, builder, state);
            state.depth -= 1;
            state.active.remove(&canonical);
            result?;
        } else if meta.is_file() {
            if meta.len() > MAX_ENTRY_BYTES {
                return Err(PkgError::InvalidData(format!(
                    "file '{rel}' is too large to pack ({} bytes, limit {MAX_ENTRY_BYTES})",
                    meta.len()
                )));
            }
            let file = File::open(&child)?;
            let mut data = Vec::new();
            (&file)
                .take(MAX_ENTRY_BYTES + 1)
                .read_to_end(&mut data)
                .map_err(PkgError::Io)?;
            if data.len() as u64 > MAX_ENTRY_BYTES {
                return Err(PkgError::InvalidData(format!(
                    "file '{rel}' is too large to pack"
                )));
            }
            builder.add_file(&rel, data)?;
        }
    }
    Ok(())
}

/// Writes the raw `out` package contents only if `path` is a safe entry name.
pub fn is_safe_entry(path: &str) -> bool {
    canonical_entry_path(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn raw_pkg(version: &str, entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(version.len() as u32).to_le_bytes());
        out.extend_from_slice(version.as_bytes());
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        let mut offset = 0u32;
        for (path, data) in entries {
            out.extend_from_slice(&(path.len() as u32).to_le_bytes());
            out.extend_from_slice(path.as_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            offset += data.len() as u32;
        }
        for (_, data) in entries {
            out.extend_from_slice(data);
        }
        out
    }

    #[test]
    fn empty_package_is_valid() {
        let bytes = PkgBuilder::new().build_bytes().unwrap();
        let pkg = Package::from_bytes(bytes).unwrap();
        assert_eq!(pkg.version(), "PKGV0005");
        assert!(pkg.entries().is_empty());
        assert_eq!(pkg.data_start(), 16);
        assert!(!pkg.contains("anything"));
        assert!(matches!(pkg.read_entry("x"), Err(PkgError::EntryNotFound(_))));
    }

    #[test]
    fn in_memory_roundtrip() {
        let mut b = PkgBuilder::new();
        b.add_file("scene.json", br#"{"objects":[]}"#.to_vec()).unwrap();
        b.add_file("textures\\sky.png", vec![1, 2, 3, 4, 5]).unwrap();
        b.add_file("./empty.bin", Vec::new()).unwrap();
        assert_eq!(b.len(), 3);
        assert!(!b.is_empty());
        let bytes = b.build_bytes().unwrap();
        let pkg = Package::from_bytes(bytes).unwrap();
        assert_eq!(pkg.version(), "PKGV0005");
        assert_eq!(
            pkg.entries().iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
            vec!["scene.json", "textures/sky.png", "empty.bin"]
        );
        assert_eq!(pkg.read_entry("scene.json").unwrap(), br#"{"objects":[]}"#);
        assert_eq!(pkg.read_entry("textures/sky.png").unwrap(), vec![1, 2, 3, 4, 5]);
        assert_eq!(pkg.read_entry("empty.bin").unwrap(), Vec::<u8>::new());
        assert_eq!(pkg.read_entry_by_index(1).unwrap(), vec![1, 2, 3, 4, 5]);
        assert_eq!(pkg.resolve_path("textures/sky.png").unwrap().offset, 14);
        assert_eq!(pkg.resolve_path("textures/sky.png").unwrap().size, 5);
        assert_eq!(pkg.data_start(), 16 + (4 + 10 + 8) + (4 + 16 + 8) + (4 + 9 + 8));
        assert!(matches!(pkg.read_entry_by_index(3), Err(PkgError::InvalidIndex(3))));
    }

    #[test]
    fn file_roundtrip_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scene.pkg");
        let mut b = PkgBuilder::new();
        let big: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        b.add_file("a.txt", b"alpha".to_vec()).unwrap();
        b.add_file("textures/big.bin", big.clone()).unwrap();
        b.write(&path).unwrap();

        let pkg = Package::open(&path).unwrap();
        assert_eq!(pkg.version(), "PKGV0005");
        assert_eq!(pkg.read_entry("a.txt").unwrap(), b"alpha");
        assert_eq!(pkg.read_entry("textures/big.bin").unwrap(), big);
        // Metadata-only open: backing file is read on demand.
        assert!(matches!(pkg.backing, Backing::File { .. }));
        assert_eq!(pkg.entries().len(), 2);
    }

    #[test]
    fn tolerant_newer_version_and_lookup_rules() {
        let bytes = raw_pkg("PKGV0009", &[("Textures/Sky.PNG", b"img")]);
        let pkg = Package::from_bytes(bytes).unwrap();
        assert_eq!(pkg.version(), "PKGV0009");
        assert!(pkg.contains("Textures/Sky.PNG"));
        assert!(pkg.contains("textures/sky.png")); // case-insensitive
        assert!(pkg.contains("./Textures/Sky.PNG"));
        assert!(pkg.contains("Textures\\Sky.PNG"));
        assert!(pkg.contains("/Textures/Sky.PNG"));
        assert!(!pkg.contains("missing.png"));
        assert!(matches!(pkg.read_entry("textures/SKY.png"), Ok(v) if v == b"img"));
        assert!(matches!(pkg.read_entry("nope"), Err(PkgError::EntryNotFound(_))));
    }

    #[test]
    fn rejects_bad_magic_and_version() {
        assert!(matches!(
            Package::from_bytes(raw_pkg("XXXX0005", &[])),
            Err(PkgError::InvalidMagic)
        ));
        let mut bytes = raw_pkg("PKGV0005", &[]);
        bytes[0] = 0;
        // zero length, followed by the version bytes interpreted as count
        assert!(matches!(Package::from_bytes(bytes), Err(PkgError::InvalidVersion(_))));
        let bytes = [65u8, 0, 0, 0, b'P', b'K', b'G', b'V', 0, 0, 0, 0];
        assert!(matches!(Package::from_bytes(bytes.to_vec()), Err(PkgError::InvalidVersion(_))));
        assert!(matches!(
            PkgBuilder::with_version("BAD1").build_bytes(),
            Err(PkgError::InvalidVersion(_))
        ));
    }

    #[test]
    fn rejects_truncated_inputs() {
        assert!(matches!(Package::from_bytes(Vec::new()), Err(PkgError::Truncated)));
        assert!(matches!(Package::from_bytes(vec![1, 0, 0, 0]), Err(PkgError::Truncated)));
        let full = raw_pkg("PKGV0005", &[("a.txt", b"hello")]);
        for cut in [8, 15, 17, 20, full.len() - 1] {
            let res = Package::from_bytes(full[..cut].to_vec());
            assert!(res.is_err(), "cut at {cut} unexpectedly parsed");
        }
        // Header says 2 entries, only 1 present.
        let mut b = raw_pkg("PKGV0005", &[("a.txt", b"hello")]);
        b[12..16].copy_from_slice(&2u32.to_le_bytes());
        assert!(matches!(Package::from_bytes(b), Err(PkgError::Truncated)));
    }

    #[test]
    fn rejects_too_many_entries_and_long_paths() {
        let mut bytes = raw_pkg("PKGV0005", &[]);
        bytes[12..16].copy_from_slice(&(MAX_ENTRIES + 1).to_le_bytes());
        assert!(matches!(Package::from_bytes(bytes), Err(PkgError::TooManyEntries)));

        let huge_count = raw_pkg("PKGV0005", &[]);
        let mut c = huge_count.clone();
        c[12..16].copy_from_slice(&1000u32.to_le_bytes());
        assert!(matches!(Package::from_bytes(c), Err(PkgError::Truncated)));

        // path length 0
        let mut bytes = raw_pkg("PKGV0005", &[]);
        bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.push(0); // keep the minimum-size check from triggering first
        assert!(matches!(Package::from_bytes(bytes), Err(PkgError::InvalidData(_))));

        // path length > 4096
        let mut bytes = raw_pkg("PKGV0005", &[]);
        bytes[12..16].copy_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&4097u32.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 16]);
        assert!(matches!(Package::from_bytes(bytes), Err(PkgError::InvalidData(_))));
    }

    #[test]
    fn rejects_out_of_bounds_entry() {
        let mut b = raw_pkg("PKGV0005", &[("a.txt", b"hello")]);
        // size field is the last 4 bytes of the table
        let size_pos = b.len() - 5 - 4;
        b[size_pos..size_pos + 4].copy_from_slice(&6u32.to_le_bytes());
        assert!(matches!(Package::from_bytes(b), Err(PkgError::EntryOutOfBounds)));

        let mut b = raw_pkg("PKGV0005", &[("a.txt", b"hello")]);
        let off_pos = size_pos - 4;
        b[off_pos..off_pos + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(Package::from_bytes(b), Err(PkgError::EntryOutOfBounds)));
    }

    #[test]
    fn rejects_unsafe_entry_paths() {
        assert!(matches!(canonical_entry_path(""), Err(PkgError::UnsafePath)));
        for bad in ["../secret.txt", "a/../../b", "/abs.txt", "\\abs.txt", "C:\\x.txt", "d:b", "a\\..\\b"] {
            let raw = raw_pkg("PKGV0005", &[(bad, b"x")]);
            let res = Package::from_bytes(raw);
            assert!(matches!(res, Err(PkgError::UnsafePath)), "{bad:?} -> {res:?}");
        }
        assert_eq!(canonical_entry_path("a\\b/./c.txt").unwrap(), "a/b/c.txt");
        for good in ["a.txt", "a/b.txt", "./a.txt", "a\\b.txt"] {
            assert!(is_safe_entry(good));
        }
        for bad in ["", "a/../b", "/a"] {
            assert!(!is_safe_entry(bad));
        }
    }

    #[test]
    fn invalid_utf8_is_rejected() {
        // invalid path bytes
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(b"PKGV0005");
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&[0xff, 0xfe]);
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        assert!(matches!(Package::from_bytes(bytes), Err(PkgError::InvalidUtf8)));
    }

    #[test]
    fn builder_rejects_duplicates_and_unsafe_paths() {
        let mut b = PkgBuilder::new();
        b.add_file("a.txt", b"one".to_vec()).unwrap();
        assert!(matches!(b.add_file("a.txt", b"two".to_vec()), Err(PkgError::DuplicateEntry(_))));
        assert!(matches!(b.add_file("A.TXT", b"two".to_vec()), Err(PkgError::DuplicateEntry(_))));
        assert!(matches!(b.add_file("../x", b"x".to_vec()), Err(PkgError::UnsafePath)));
        assert_eq!(b.len(), 1);
        let pkg = Package::from_bytes(b.build_bytes().unwrap()).unwrap();
        assert_eq!(pkg.read_entry("a.txt").unwrap(), b"one");
    }

    #[test]
    fn pack_directory_recurses_and_sorts() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("wall");
        fs::create_dir_all(src.join("textures").join("sub")).unwrap();
        fs::write(src.join("scene.json"), b"{}").unwrap();
        fs::write(src.join("textures").join("b.png"), b"bbb").unwrap();
        fs::write(src.join("textures").join("a.txt"), b"aaa").unwrap();
        fs::write(src.join("textures").join("sub").join("c.bin"), [1u8, 2, 3]).unwrap();
        fs::write(dir.path().join("outside.txt"), b"do not pack").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("outside.txt"), src.join("link.txt")).unwrap();

        let out = dir.path().join("out").join("wall.pkg");
        let count = pack_directory(&src, &out).unwrap();
        assert_eq!(count, 4);
        let pkg = Package::open(&out).unwrap();
        let paths: Vec<_> = pkg.entries().iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["scene.json", "textures/a.txt", "textures/b.png", "textures/sub/c.bin"]
        );
        assert_eq!(pkg.read_entry("textures/sub/c.bin").unwrap(), vec![1, 2, 3]);
        assert!(!pkg.contains("link.txt"));
        assert!(!pkg.contains("outside.txt"));
    }

    #[test]
    fn pack_empty_directory() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("empty");
        fs::create_dir_all(&src).unwrap();
        let out = dir.path().join("empty.pkg");
        assert_eq!(pack_directory(&src, &out).unwrap(), 0);
        let pkg = Package::open(&out).unwrap();
        assert!(pkg.entries().is_empty());
    }

    #[test]
    fn rejects_duplicate_entries() {
        let raw = raw_pkg("PKGV0005", &[("a.txt", b"one"), ("a.txt", b"two")]);
        assert!(matches!(
            Package::from_bytes(raw),
            Err(PkgError::DuplicateEntry(p)) if p == "a.txt"
        ));
        let raw = raw_pkg("PKGV0005", &[("Textures/Sky.PNG", b"one"), ("textures/sky.png", b"two")]);
        assert!(matches!(Package::from_bytes(raw), Err(PkgError::DuplicateEntry(_))));
        // Normalization happens before the duplicate check.
        let raw = raw_pkg("PKGV0005", &[("a/b.txt", b"one"), (r"a\.\b.txt", b"two")]);
        assert!(matches!(Package::from_bytes(raw), Err(PkgError::DuplicateEntry(_))));
    }

    #[test]
    fn canonical_paths_reject_windows_ambiguous_names() {
        for bad in [
            "a:b",
            "textures/a:b.png",
            "dir./file.txt",
            "file.txt ",
            "a/.../b",
            "CON",
            "nul.txt",
            "COM1",
            "lpt9.json",
            "bad\u{1}name.txt",
            "bad\u{7f}name.txt",
        ] {
            assert!(
                matches!(canonical_entry_path(bad), Err(PkgError::UnsafePath)),
                "{bad:?} should be rejected"
            );
        }
        // COM0 is not a reserved device name.
        assert!(canonical_entry_path("com0.txt").is_ok());
        let long = "a".repeat(MAX_PATH_LEN as usize + 1);
        assert!(matches!(canonical_entry_path(&long), Err(PkgError::UnsafePath)));
        let mut b = PkgBuilder::new();
        assert!(matches!(b.add_file(&long, Vec::new()), Err(PkgError::UnsafePath)));
        assert!(b.is_empty());
    }

    #[test]
    fn oversized_entries_are_rejected_without_allocating() {
        // Hand-build a package header for one 600 MiB entry backed by a sparse
        // file. Opening must succeed (the entry is in bounds), but reading it
        // must fail cleanly instead of trying to allocate 600 MiB.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sparse.pkg");
        let size: u32 = 600 * 1024 * 1024;
        let mut header = Vec::new();
        header.extend_from_slice(&8u32.to_le_bytes());
        header.extend_from_slice(b"PKGV0005");
        header.extend_from_slice(&1u32.to_le_bytes());
        header.extend_from_slice(&5u32.to_le_bytes());
        header.extend_from_slice(b"a.bin");
        header.extend_from_slice(&0u32.to_le_bytes());
        header.extend_from_slice(&size.to_le_bytes());
        {
            use std::io::Write;
            let mut file = fs::File::create(&path).unwrap();
            file.write_all(&header).unwrap();
            file.set_len(header.len() as u64 + u64::from(size)).unwrap();
        }
        let pkg = Package::open(&path).unwrap();
        assert_eq!(pkg.entries().len(), 1);
        assert_eq!(pkg.entries()[0].size, u64::from(size));
        assert!(matches!(pkg.read_entry("a.bin"), Err(PkgError::InvalidData(_))));
        assert!(matches!(pkg.read_entry_by_index(0), Err(PkgError::InvalidData(_))));
        // Metadata access stays cheap and safe for the oversized entry.
        assert_eq!(pkg.resolve_path("a.bin").unwrap().size, u64::from(size));
    }

    #[test]
    fn builder_rejects_control_characters_in_version() {
        assert!(matches!(
            PkgBuilder::with_version("PKGV0005\n").build_bytes(),
            Err(PkgError::InvalidVersion(_))
        ));
        assert!(PkgBuilder::with_version("PKGV0005").build_bytes().is_ok());
        // A 64-byte version is accepted; 65 bytes is not.
        let v64 = format!("PKGV{}", "0".repeat(60));
        assert_eq!(v64.len(), 64);
        assert!(PkgBuilder::with_version(&v64).build_bytes().is_ok());
        let v65 = format!("PKGV{}", "0".repeat(61));
        assert!(matches!(
            PkgBuilder::with_version(&v65).build_bytes(),
            Err(PkgError::InvalidVersion(_))
        ));
    }

    #[test]
    fn pack_directory_never_packs_its_own_output() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("wall");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("scene.json"), b"{}").unwrap();
        fs::write(src.join("tex.png"), b"png").unwrap();
        let out = src.join("scene.pkg");
        // First pack writes scene.pkg inside the source folder.
        assert_eq!(pack_directory(&src, &out).unwrap(), 2);
        // Re-packing to the same place must not include the previous output.
        assert_eq!(pack_directory(&src, &out).unwrap(), 2);
        let pkg = Package::open(&out).unwrap();
        let paths: Vec<_> = pkg.entries().iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["scene.json", "tex.png"]);
        assert!(!pkg.contains("scene.pkg"));
        // No temp files remain in the source folder.
        let mut names: Vec<_> = fs::read_dir(&src)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        // Directory order is file-system dependent; compare the sorted set.
        names.sort();
        assert_eq!(names, vec!["scene.json", "scene.pkg", "tex.png"]);
    }

    #[test]
    fn pack_directory_rejects_oversized_files_and_bad_targets() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("wall");
        fs::create_dir_all(&src).unwrap();
        let huge = src.join("huge.bin");
        {
            let file = fs::File::create(&huge).unwrap();
            file.set_len(MAX_ENTRY_BYTES + 1).unwrap();
        }
        let out = dir.path().join("out.pkg");
        assert!(matches!(pack_directory(&src, &out), Err(PkgError::InvalidData(_))));
        assert!(!out.exists());
        assert!(!dir.path().join(".out.pkg.tmp").exists());
        // A missing input directory and a directory as output are errors.
        assert!(pack_directory(dir.path().join("missing"), &out).is_err());
        let src2 = dir.path().join("ok");
        fs::create_dir_all(&src2).unwrap();
        fs::write(src2.join("a.txt"), b"a").unwrap();
        assert!(pack_directory(&src2, dir.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn pack_directory_skips_escaping_links_and_loops() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, b"secret").unwrap();
        let src = dir.path().join("wall");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("a.txt"), b"a").unwrap();
        symlink(&outside, src.join("escape.txt")).unwrap();
        symlink(&src, src.join("loop")).unwrap();
        symlink(src.join("sub"), src.join("sub-link")).unwrap();
        let out = dir.path().join("wall.pkg");
        assert_eq!(pack_directory(&src, &out).unwrap(), 1);
        let pkg = Package::open(&out).unwrap();
        assert_eq!(pkg.entries().len(), 1);
        assert_eq!(pkg.entries()[0].path, "a.txt");
    }

    #[test]
    fn clone_and_errors_are_well_behaved() {
        let mut b = PkgBuilder::new();
        b.add_file("a.txt", b"hello".to_vec()).unwrap();
        let pkg = Package::from_bytes(b.build_bytes().unwrap()).unwrap();
        let copy = pkg.clone();
        assert_eq!(copy.read_entry("A.TXT").unwrap(), b"hello");
        assert!(matches!(copy.read_entry_by_index(usize::MAX), Err(PkgError::InvalidIndex(_))));
        assert!(copy.resolve_path("").is_none());
        assert!(copy.resolve_path("../a.txt").is_none());
        assert!(copy.resolve_path("a/../a.txt").is_none());
    }
}
