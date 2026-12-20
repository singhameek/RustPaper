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

use std::fs::File;
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAGIC_PREFIX: &str = "PKGV";
const DEFAULT_VERSION: &str = "PKGV0005";
const MAX_ENTRIES: u32 = 1_000_000;
const MAX_PATH_LEN: u32 = 4096;
const MAX_VERSION_LEN: u32 = 64;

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
        let index = self
            .entries
            .iter()
            .position(|e| e.path == normalize_lookup(path))
            .or_else(|| {
                let key = normalize_lookup(path);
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
            .ok_or(PkgError::InvalidIndex(index))?
            .clone();
        self.read_range(entry.offset, entry.size)
    }

    fn read_range(&self, offset: u64, size: u64) -> Result<Vec<u8>, PkgError> {
        let size_usize = usize::try_from(size)
            .map_err(|_| PkgError::InvalidData("entry is too large for this machine".into()))?;
        let mut out = vec![0u8; size_usize];
        match &self.backing {
            Backing::Bytes(bytes) => {
                let start = usize::try_from(self.data_start + offset)
                    .map_err(|_| PkgError::EntryOutOfBounds)?;
                let end = start.checked_add(size_usize).ok_or(PkgError::EntryOutOfBounds)?;
                if end > bytes.len() {
                    return Err(PkgError::EntryOutOfBounds);
                }
                out.copy_from_slice(&bytes[start..end]);
            }
            Backing::File { path, len } => {
                let start = self
                    .data_start
                    .checked_add(offset)
                    .ok_or(PkgError::EntryOutOfBounds)?;
                let end = start.checked_add(size).ok_or(PkgError::EntryOutOfBounds)?;
                if end > *len {
                    return Err(PkgError::EntryOutOfBounds);
                }
                let mut file = File::open(path)?;
                file.seek(SeekFrom::Start(start))?;
                file.read_exact(&mut out).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        PkgError::Truncated
                    } else {
                        PkgError::Io(e)
                    }
                })?;
            }
        }
        Ok(out)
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
/// absolute, drive-prefixed, or parent-traversing paths.
pub fn canonical_entry_path(raw: &str) -> Result<String, PkgError> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(PkgError::UnsafePath);
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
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
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err(PkgError::UnsafePath);
    }
    Ok(parts.join("/"))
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
        if self.entries.iter().any(|(p, _)| p.eq_ignore_ascii_case(&path)) {
            return Err(PkgError::DuplicateEntry(path));
        }
        self.entries.push((path, data.into()));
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
        let mut out = Vec::new();
        out.extend_from_slice(&(self.version.len() as u32).to_le_bytes());
        out.extend_from_slice(self.version.as_bytes());
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        let mut offset: u32 = 0;
        for (path, data) in &self.entries {
            let size = u32::try_from(data.len())
                .map_err(|_| PkgError::InvalidData(format!("entry '{path}' is larger than 4 GiB")))?;
            if path.len() > MAX_PATH_LEN as usize {
                return Err(PkgError::UnsafePath);
            }
            out.extend_from_slice(&(path.len() as u32).to_le_bytes());
            out.extend_from_slice(path.as_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            offset = offset
                .checked_add(size)
                .ok_or_else(|| PkgError::InvalidData("package data exceeds 4 GiB".into()))?;
        }
        for (_, data) in &self.entries {
            out.extend_from_slice(data);
        }
        Ok(out)
    }

    pub fn write(&self, path: impl AsRef<Path>) -> Result<(), PkgError> {
        let bytes = self.build_bytes()?;
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::write(path, bytes)?;
        Ok(())
    }
}

/// Packs every regular file under `dir` into a PKGV0005 package at `out`.
/// Returns the number of files packed. Symlinks are skipped.
pub fn pack_directory(dir: impl AsRef<Path>, out: impl AsRef<Path>) -> Result<usize, PkgError> {
    let dir = dir.as_ref();
    let mut builder = PkgBuilder::new();
    collect_into_builder(dir, "", &mut builder)?;
    let count = builder.len();
    builder.write(out)?;
    Ok(count)
}

fn collect_into_builder(dir: &Path, prefix: &str, builder: &mut PkgBuilder) -> Result<(), PkgError> {
    let mut children: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    children.sort();
    for child in children {
        let meta = std::fs::symlink_metadata(&child)?;
        if meta.file_type().is_symlink() {
            continue;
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
            collect_into_builder(&child, &rel, builder)?;
        } else if meta.is_file() {
            let data = std::fs::read(&child)?;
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
}
