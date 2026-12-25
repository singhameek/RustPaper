//! Path normalisation for Media Foundation URL-based source readers.
//!
//! `std::fs::canonicalize` on Windows returns verbatim paths such as
//! `\\?\C:\Users\...` or `\\?\UNC\server\share\...`. Media Foundation's
//! `MFCreateSourceReaderFromURL` does not understand the `\\?\` prefix and
//! treats it as a UNC network name, failing with 0x80070035 ("The network
//! path was not found") or 0x80070040. [`media_foundation_path`] converts a
//! verbatim path back to the plain form that Media Foundation accepts.

use std::path::{Path, PathBuf};

/// Return `path` in the plain form accepted by
/// `MFCreateSourceReaderFromURL`.
///
/// * `\\?\C:\...` becomes `C:\...`.
/// * `\\?\UNC\server\share\...` becomes `\\server\share\...`.
/// * Plain drive paths, relative paths and non-verbatim UNC paths are
///   returned unchanged.
///
/// The function works on the path text only, so it behaves the same on every
/// platform and is unit-tested on Linux.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn media_foundation_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let Some(rest) = text.strip_prefix(r"\\?\") else {
        return path.to_path_buf();
    };
    if rest.is_empty() {
        return path.to_path_buf();
    }
    let bytes = rest.as_bytes();
    if bytes.len() >= 4 && rest[..4].eq_ignore_ascii_case("UNC\\") {
        PathBuf::from(format!(r"\\{}", &rest[4..]))
    } else {
        PathBuf::from(rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_drive_path_is_unchanged() {
        let path = Path::new(r"C:\Users\singh\AppData\Roaming\RustPaper\library\clip.mp4");
        assert_eq!(media_foundation_path(path), PathBuf::from(path));
    }

    #[test]
    fn verbatim_drive_path_loses_prefix() {
        let path = Path::new(r"\\?\C:\Users\singh\AppData\Roaming\RustPaper\library\clip.mp4");
        assert_eq!(
            media_foundation_path(path),
            PathBuf::from(r"C:\Users\singh\AppData\Roaming\RustPaper\library\clip.mp4")
        );
    }

    #[test]
    fn verbatim_unc_path_becomes_plain_unc() {
        let path = Path::new(r"\\?\UNC\server\share\wallpapers\clip.mp4");
        assert_eq!(
            media_foundation_path(path),
            PathBuf::from(r"\\server\share\wallpapers\clip.mp4")
        );
        let lower = Path::new(r"\\?\unc\server\share\clip.mp4");
        assert_eq!(
            media_foundation_path(lower),
            PathBuf::from(r"\\server\share\clip.mp4")
        );
    }

    #[test]
    fn non_verbatim_unc_and_relative_paths_are_unchanged() {
        let unc = Path::new(r"\\server\share\wallpapers\clip.mp4");
        assert_eq!(media_foundation_path(unc), PathBuf::from(unc));
        let relative = Path::new(r"wallpapers\clip.mp4");
        assert_eq!(media_foundation_path(relative), PathBuf::from(relative));
        let forward = Path::new("wallpapers/clip.mp4");
        assert_eq!(media_foundation_path(forward), PathBuf::from(forward));
    }
}
