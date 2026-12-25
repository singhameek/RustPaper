//! Playlist rotation driven by a virtual clock.
//!
//! The host uses [`PlaylistPlan`] to decide which playlist item is due at a
//! given elapsed time. Keeping the plan pure (no timers, no threads) lets the
//! rotation, wrap-around and shuffle order be unit-tested on every platform.
//!
//! Shuffle order is deterministic: each item is keyed by the 64-bit FNV-1a
//! hash (as 16 lowercase hex digits) of the UTF-8 bytes of
//! `"<original index>\u{1f}<item>"`, and items are sorted by that key. Equal
//! keys keep their original order because the sort is stable. The same item
//! list therefore always produces the same shuffled order, across host
//! restarts and across runs, and duplicates are never lost.

use crate::retry::stable_hash_hex;

/// Rotation plan for one playlist on one monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistPlan {
    /// Items in the order they are shown (already shuffled when requested).
    items: Vec<String>,
    /// Seconds each item stays on screen. At least 1.
    interval_secs: u64,
}

fn shuffled(items: Vec<String>) -> Vec<String> {
    let mut keyed: Vec<(String, String)> = items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let key = stable_hash_hex(&format!("{index}\u{1f}{item}"));
            (key, item)
        })
        .collect();
    // Stable sort: equal keys keep their original order.
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.into_iter().map(|(_, item)| item).collect()
}

impl PlaylistPlan {
    /// Builds a plan. `interval_secs` is clamped to at least 1 second so a
    /// division by zero is impossible. When `shuffle` is true the effective
    /// order is the deterministic shuffle of `items`.
    pub fn new(items: Vec<String>, interval_secs: u64, shuffle: bool) -> Self {
        let items = if shuffle { shuffled(items) } else { items };
        Self {
            items,
            interval_secs: interval_secs.max(1),
        }
    }

    /// The effective order in which items are shown.
    pub fn items(&self) -> &[String] {
        &self.items
    }

    /// Seconds each item stays on screen (at least 1).
    pub fn interval_secs(&self) -> u64 {
        self.interval_secs
    }

    /// Number of items in one cycle; 0 for an empty playlist.
    pub fn cycle_len(&self) -> u64 {
        self.items.len() as u64
    }

    /// Index of the item due at `elapsed_secs` since the playlist started.
    /// Returns 0 for an empty playlist. Uses Euclidean division so the index
    /// is always below [`Self::cycle_len`].
    pub fn index_at(&self, elapsed_secs: u64) -> u64 {
        let len = self.items.len() as u64;
        if len == 0 {
            return 0;
        }
        (elapsed_secs / self.interval_secs) % len
    }

    /// Item at `index`, wrapping around the playlist length. `None` when the
    /// playlist is empty.
    pub fn item_at(&self, index: u64) -> Option<&str> {
        let len = self.items.len();
        if len == 0 {
            return None;
        }
        let slot = (index % len as u64) as usize;
        self.items.get(slot).map(String::as_str)
    }

    /// Item due at `elapsed_secs` since the playlist started. `None` when the
    /// playlist is empty.
    pub fn item_at_time(&self, elapsed_secs: u64) -> Option<&str> {
        if self.items.is_empty() {
            return None;
        }
        self.item_at(self.index_at(elapsed_secs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn rotates_on_interval_boundaries_and_wraps() {
        let plan = PlaylistPlan::new(items(&["a", "b", "c"]), 10, false);
        assert_eq!(plan.cycle_len(), 3);
        assert_eq!(plan.interval_secs(), 10);
        assert_eq!(plan.items(), items(&["a", "b", "c"]).as_slice());
        assert_eq!(plan.index_at(0), 0);
        assert_eq!(plan.index_at(9), 0);
        assert_eq!(plan.index_at(10), 1);
        assert_eq!(plan.index_at(19), 1);
        assert_eq!(plan.index_at(20), 2);
        assert_eq!(plan.index_at(29), 2);
        assert_eq!(plan.index_at(30), 0, "wraps after one full cycle");
        assert_eq!(plan.index_at(31), 0);
        assert_eq!(plan.index_at(u64::MAX), 1, "very large times never overflow");
        assert_eq!(plan.item_at_time(0), Some("a"));
        assert_eq!(plan.item_at_time(10), Some("b"));
        assert_eq!(plan.item_at_time(25), Some("c"));
        assert_eq!(plan.item_at_time(30), Some("a"));
    }

    #[test]
    fn item_at_wraps_indices() {
        let plan = PlaylistPlan::new(items(&["a", "b"]), 5, false);
        assert_eq!(plan.item_at(0), Some("a"));
        assert_eq!(plan.item_at(1), Some("b"));
        assert_eq!(plan.item_at(2), Some("a"));
        assert_eq!(plan.item_at(999), Some("b"));
        assert_eq!(plan.item_at(u64::MAX), Some("b"));
    }

    #[test]
    fn single_item_playlist_always_returns_that_item() {
        let plan = PlaylistPlan::new(items(&["only"]), 3, true);
        assert_eq!(plan.cycle_len(), 1);
        for t in [0, 1, 2, 3, 4, 100, u64::MAX] {
            assert_eq!(plan.item_at_time(t), Some("only"));
            assert_eq!(plan.index_at(t), 0);
        }
        assert_eq!(plan.item_at(42), Some("only"));
    }

    #[test]
    fn empty_playlist_has_no_items() {
        let plan = PlaylistPlan::new(Vec::new(), 10, true);
        assert_eq!(plan.cycle_len(), 0);
        assert!(plan.items().is_empty());
        assert_eq!(plan.index_at(0), 0);
        assert_eq!(plan.index_at(12345), 0);
        assert_eq!(plan.item_at(0), None);
        assert_eq!(plan.item_at(7), None);
        assert_eq!(plan.item_at_time(0), None);
        assert_eq!(plan.item_at_time(99), None);
        assert_eq!(plan.interval_secs(), 10);
    }

    #[test]
    fn zero_interval_is_clamped_to_one_second() {
        let plan = PlaylistPlan::new(items(&["a", "b", "c"]), 0, false);
        assert_eq!(plan.interval_secs(), 1);
        assert_eq!(plan.item_at_time(0), Some("a"));
        assert_eq!(plan.item_at_time(1), Some("b"));
        assert_eq!(plan.item_at_time(2), Some("c"));
        assert_eq!(plan.item_at_time(3), Some("a"));
        // u64::MAX % 3 == 0, so the largest timestamp wraps to the first item.
        assert_eq!(plan.item_at_time(u64::MAX), Some("a"));
    }

    #[test]
    fn shuffle_is_deterministic_permutation_and_keeps_duplicates() {
        let input = items(&["aurora", "dunes", "glass", "circuit", "moon", "bloom"]);
        let a = PlaylistPlan::new(input.clone(), 30, true);
        let b = PlaylistPlan::new(input.clone(), 30, true);
        assert_eq!(a.items(), b.items(), "same input gives the same order");
        assert_eq!(a.items().len(), input.len());

        let mut sorted: Vec<&String> = a.items().iter().collect();
        sorted.sort();
        let mut expected: Vec<&String> = input.iter().collect();
        expected.sort();
        assert_eq!(sorted, expected, "shuffle is a true permutation");

        // Unshuffled order is exactly the input order.
        let plain = PlaylistPlan::new(input.clone(), 30, false);
        assert_eq!(plain.items(), input.as_slice());

        // Time lookup follows the shuffled order, not the input order.
        for (i, expected_item) in a.items().iter().enumerate() {
            assert_eq!(a.item_at_time(i as u64 * 30), Some(expected_item.as_str()));
        }

        // Duplicate ids are kept, never collapsed.
        let dupes = items(&["same", "same", "same", "other"]);
        let plan = PlaylistPlan::new(dupes.clone(), 5, true);
        let mut sorted: Vec<&String> = plan.items().iter().collect();
        sorted.sort();
        assert_eq!(sorted, vec!["other", "same", "same", "same"]);
        // And deterministic with duplicates too.
        assert_eq!(plan, PlaylistPlan::new(dupes, 5, true));
    }

    #[test]
    fn shuffle_differs_from_plain_order_for_a_typical_list() {
        // Not a correctness requirement, but a list of six distinct ids should
        // not accidentally stay in input order under the hash sort.
        let input = items(&["a", "b", "c", "d", "e", "f"]);
        let shuffled = PlaylistPlan::new(input.clone(), 10, true);
        assert_ne!(shuffled.items(), input.as_slice());
    }
}
