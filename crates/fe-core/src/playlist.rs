//! Playlists: a named list of wallpapers that rotates on a timer, with
//! optional shuffle and tag/type filters. A monitor assignment that starts
//! with `playlist:` names the playlist instead of a single wallpaper.
//!
//! Rotation is pure: [`Playlist::pick`] maps elapsed seconds to an item, so
//! the host schedules it and tests drive it with a virtual clock.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Library, LibraryEntry};

/// Prefix of an assignment value that names a playlist.
pub const PLAYLIST_PREFIX: &str = "playlist:";
/// Most items kept in one playlist.
pub const MAX_PLAYLIST_ITEMS: usize = 512;
/// Longest rotation interval in seconds (24 hours).
pub const MAX_INTERVAL_SECS: u64 = 86_400;

/// Ordered list of wallpaper ids with rotation settings and optional filters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Playlist {
    /// Wallpaper ids in the order they are listed.
    pub items: Vec<String>,
    /// Seconds each item stays on screen (1..=86400).
    pub interval_secs: u64,
    /// Visit items in a deterministic shuffled order.
    pub shuffle: bool,
    /// When not empty, only wallpapers with at least one of these tags are kept
    /// (case-insensitive).
    pub tags: Vec<String>,
    /// When not empty, only wallpapers of these wallpaper types are kept
    /// (`video`, `web`, `scene`, `image`, `application`).
    pub types: Vec<String>,
}

impl Default for Playlist {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            interval_secs: 300,
            shuffle: false,
            tags: Vec::new(),
            types: Vec::new(),
        }
    }
}

/// `Some(name)` when `assignment` names a playlist.
pub fn playlist_name(assignment: &str) -> Option<&str> {
    let rest = assignment.trim().strip_prefix(PLAYLIST_PREFIX)?;
    let name = rest.trim();
    (!name.is_empty()).then_some(name)
}

impl Playlist {
    /// Builds a playlist with a clamped interval.
    pub fn new(items: Vec<String>, interval_secs: u64, shuffle: bool) -> Self {
        Self {
            items,
            interval_secs: interval_secs.clamp(1, MAX_INTERVAL_SECS),
            shuffle,
            tags: Vec::new(),
            types: Vec::new(),
        }
    }

    /// Effective interval in seconds, clamped to 1..=86400.
    pub fn effective_interval(&self) -> u64 {
        self.interval_secs.clamp(1, MAX_INTERVAL_SECS)
    }

    /// True when `entry` passes the playlist tag and type filters.
    pub fn accepts(&self, entry: &LibraryEntry) -> bool {
        let type_ok = self.types.is_empty()
            || self.types.iter().any(|t| {
                t.trim().eq_ignore_ascii_case(entry.wallpaper_type.as_str())
            });
        if !type_ok {
            return false;
        }
        let tags_ok = self.tags.is_empty()
            || self.tags.iter().any(|wanted| {
                let wanted = wanted.trim().to_ascii_lowercase();
                !wanted.is_empty()
                    && entry
                        .project
                        .tags
                        .iter()
                        .any(|tag| tag.trim().to_ascii_lowercase() == wanted)
            });
        tags_ok
    }

    /// Ids that should actually play: listed items that exist in `library`,
    /// are valid, and pass the filters. When filters are set, ids that are not
    /// in the library are dropped. Without filters, ids missing from the
    /// library are kept so a playlist survives an unplugged library folder.
    pub fn resolve_items(&self, library: &Library) -> Vec<String> {
        let filtered = !self.tags.is_empty() || !self.types.is_empty();
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for item in &self.items {
            if !seen.insert(item.clone()) {
                continue;
            }
            match library.find(item) {
                Some(entry) => {
                    if entry.valid && self.accepts(entry) {
                        out.push(item.clone());
                    }
                }
                None => {
                    if !filtered {
                        out.push(item.clone());
                    }
                }
            }
        }
        out
    }

    /// Deterministic shuffle: sorts `(key, item)` by the 64-bit FNV-1a hash of
    /// `"<index>\u{1f}<item>"`. Equal keys keep their order (stable sort).
    fn order(items: &[String], shuffle: bool) -> Vec<String> {
        if !shuffle {
            return items.to_vec();
        }
        let mut keyed: Vec<(u64, usize, String)> = items
            .iter()
            .enumerate()
            .map(|(i, item)| (fnv1a(format!("{i}\u{1f}{item}").as_bytes()), i, item.clone()))
            .collect();
        keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        keyed.into_iter().map(|(_, _, item)| item).collect()
    }

    /// Item due at `elapsed_secs` since the playlist started. Applies the
    /// deterministic shuffle order when `shuffle` is true.
    pub fn pick(&self, items: &[String], elapsed_secs: u64) -> Option<String> {
        if items.is_empty() {
            return None;
        }
        let ordered = Self::order(items, self.shuffle);
        let len = ordered.len() as u64;
        let index = (elapsed_secs / self.effective_interval()) % len;
        ordered.get(index as usize).cloned()
    }

    /// Resolves the library, then picks the item due at `elapsed_secs`.
    pub fn pick_from_library(&self, library: &Library, elapsed_secs: u64) -> Option<String> {
        let items = self.resolve_items(library);
        self.pick(&items, elapsed_secs)
    }

    /// Clamps and trims the playlist in place.
    pub fn sanitize(&mut self) {
        self.interval_secs = self.effective_interval();
        for item in &mut self.items {
            *item = item.trim().to_string();
        }
        self.items.retain(|i| !i.is_empty() && i.len() <= 256 && !i.chars().any(char::is_control));
        self.items.truncate(MAX_PLAYLIST_ITEMS);
        for tag in &mut self.tags {
            *tag = tag.trim().to_ascii_lowercase();
        }
        self.tags.retain(|t| !t.is_empty() && t.len() <= 64);
        self.tags.sort();
        self.tags.dedup();
        self.tags.truncate(64);
        for kind in &mut self.types {
            *kind = kind.trim().to_ascii_lowercase();
        }
        self.types.retain(|t| {
            matches!(t.as_str(), "video" | "web" | "scene" | "image" | "application")
        });
        self.types.sort();
        self.types.dedup();
    }
}

/// 64-bit FNV-1a hash.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Project;

    fn entry(id: &str, kind: crate::WallpaperType, tags: &[&str], valid: bool) -> LibraryEntry {
        let project = Project {
            wallpaper_type: kind,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            ..Project::default()
        };
        LibraryEntry {
            id: id.to_string(),
            folder: std::path::PathBuf::from(id),
            title: id.to_string(),
            description: String::new(),
            wallpaper_type: project.wallpaper_type.clone(),
            preview: None,
            content_file: None,
            report: Default::default(),
            valid,
            project,
        }
    }

    fn items(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn playlist_prefix_parsing() {
        assert_eq!(playlist_name("playlist:night"), Some("night"));
        assert_eq!(playlist_name("  playlist: night "), Some("night"));
        assert_eq!(playlist_name("playlist:"), None);
        assert_eq!(playlist_name("playlist:   "), None);
        assert_eq!(playlist_name("aurora"), None);
    }

    #[test]
    fn default_interval_and_clamps() {
        let p = Playlist::default();
        assert_eq!(p.interval_secs, 300);
        assert_eq!(Playlist::new(vec![], 0, false).interval_secs, 1);
        assert_eq!(Playlist::new(vec![], u64::MAX, false).interval_secs, MAX_INTERVAL_SECS);
        let mut p = Playlist { interval_secs: 0, ..Playlist::default() };
        p.sanitize();
        assert_eq!(p.interval_secs, 1);
    }

    #[test]
    fn pick_rotates_and_wraps() {
        let p = Playlist::new(items(&["a", "b", "c"]), 10, false);
        let list = items(&["a", "b", "c"]);
        assert_eq!(p.pick(&list, 0).as_deref(), Some("a"));
        assert_eq!(p.pick(&list, 9).as_deref(), Some("a"));
        assert_eq!(p.pick(&list, 10).as_deref(), Some("b"));
        assert_eq!(p.pick(&list, 25).as_deref(), Some("c"));
        assert_eq!(p.pick(&list, 30).as_deref(), Some("a"));
        assert_eq!(p.pick(&list, u64::MAX).as_deref(), Some("b"));
        assert_eq!(p.pick(&[], 5), None);
    }

    #[test]
    fn shuffle_is_deterministic_permutation() {
        let list = items(&["aurora", "dunes", "glass", "circuit", "moon", "bloom"]);
        let p = Playlist::new(list.clone(), 30, true);
        let first = p.pick(&list, 0).unwrap();
        let mut order = Vec::new();
        for i in 0..list.len() as u64 {
            order.push(p.pick(&list, i * 30).unwrap());
        }
        let mut sorted = order.clone();
        sorted.sort();
        let mut expected = list.clone();
        expected.sort();
        assert_eq!(sorted, expected);
        assert_eq!(p.pick(&list, 0).unwrap(), first, "stable across calls");
        assert_eq!(p.pick(&list, list.len() as u64 * 30).unwrap(), first, "wraps");
        // Duplicate ids are kept.
        let dupes = items(&["same", "same", "other"]);
        let mut seen = Vec::new();
        for i in 0..3u64 {
            seen.push(p.pick(&dupes, i * 30).unwrap());
        }
        seen.sort();
        assert_eq!(seen, items(&["other", "same", "same"]));
    }

    #[test]
    fn filters_by_tag_and_type() {
        let library = Library {
            entries: vec![
                entry("rain", crate::WallpaperType::Video, &["Nature", "Rain"], true),
                entry("aurora", crate::WallpaperType::Scene, &["Nature"], true),
                entry("clock", crate::WallpaperType::Web, &["Utility"], true),
                entry("broken", crate::WallpaperType::Video, &["Nature"], false),
            ],
        };
        let mut p = Playlist::new(items(&["rain", "aurora", "clock", "broken", "ghost"]), 60, false);
        // No filters: invalid entries are dropped, ids missing from the library are kept.
        assert_eq!(p.resolve_items(&library), items(&["rain", "aurora", "clock", "ghost"]));

        p.tags = vec!["nature".into()];
        assert_eq!(p.resolve_items(&library), items(&["rain", "aurora"]));

        p.types = vec!["scene".into()];
        assert_eq!(p.resolve_items(&library), items(&["aurora"]));

        p.tags.clear();
        p.types = vec!["video".into()];
        assert_eq!(p.resolve_items(&library), items(&["rain"]), "invalid entries are dropped");

        // Pick follows the filtered list and interval.
        let p = Playlist {
            items: items(&["rain", "aurora", "clock"]),
            interval_secs: 10,
            shuffle: false,
            tags: vec!["nature".into()],
            types: vec![],
        };
        assert_eq!(p.pick_from_library(&library, 0).as_deref(), Some("rain"));
        assert_eq!(p.pick_from_library(&library, 10).as_deref(), Some("aurora"));
        assert_eq!(p.pick_from_library(&library, 20).as_deref(), Some("rain"));
    }

    #[test]
    fn sanitize_trims_and_dedups() {
        let mut p = Playlist {
            items: vec![" wall ".into(), "".into(), "wall".into(), "bad\u{1}".into()],
            interval_secs: 0,
            shuffle: true,
            tags: vec![" Nature ".into(), "NATURE".into(), "".into()],
            types: vec![" SCENE ".into(), "bogus".into(), "video".into()],
        };
        p.sanitize();
        assert_eq!(p.items, items(&["wall", "wall"]));
        assert_eq!(p.interval_secs, 1);
        assert_eq!(p.tags, items(&["nature"]));
        assert_eq!(p.types, items(&["scene", "video"]));
    }

    #[test]
    fn serde_defaults_and_roundtrip() {
        let partial: Playlist = serde_json::from_str(r#"{"items":["a","b"]}"#).unwrap();
        assert_eq!(partial.interval_secs, 300);
        assert!(!partial.shuffle);
        assert!(partial.tags.is_empty());
        let full = Playlist {
            items: items(&["a"]),
            interval_secs: 45,
            shuffle: true,
            tags: vec!["calm".into()],
            types: vec!["web".into()],
        };
        let back: Playlist = serde_json::from_str(&serde_json::to_string(&full).unwrap()).unwrap();
        assert_eq!(back, full);
    }
}
