//! The system snooze: a toast button with `activationType="system"`
//! and `arguments="snooze"`, next to a selection input whose item ids
//! are minutes. Windows hides the toast and shows it again by itself;
//! the app is not activated and never learns of it.
//!
//! What follows from that:
//!
//! * A snoozed toast may wait inside Windows as a scheduled toast of the
//!   same tag and group (not documented either way). Scheduled toasts
//!   this backend armed carry their fire time in the launch arguments
//!   and are due exactly then ([`armed_by_us`]); anything else in the
//!   group is a system snooze and is left alone by `arm` and the
//!   duplicate checks of [`super::marks`].
//! * When the app cancels, replaces or delivers again a notification
//!   whose toast offered the system snooze, a pending snoozed copy would
//!   come back with stale content: [`SnoozableTags`] remembers those
//!   tags so only they pay for the `WinRT` look-up that drops the copy.

use std::collections::HashMap;

/// Id of the selection input holding the snooze intervals (`istmo.`
/// prefixed: action ids cannot use it).
pub(crate) const INPUT_ID: &str = "istmo.snooze";
/// Longest interval shown as a system snooze, in minutes: one day, the
/// longest choice of Windows' own snooze picker. Longer snoozes stay
/// the host's (re-armed as a scheduled toast) until a device shows the
/// system accepts more.
pub(crate) const MAX_MINUTES: u32 = 1_440;
/// Tags remembered at most (twice the notification center's 20, plus
/// snoozed copies of earlier processes).
const MAX_TAGS: usize = 256;

/// The system snooze interval for `ms`: minutes, rounded to the nearest
/// (at least 1, since Windows counts whole minutes); `None` past
/// [`MAX_MINUTES`].
pub(crate) fn minutes(ms: u64) -> Option<u32> {
    let minutes = ms.saturating_add(30_000) / 60_000;
    u32::try_from(minutes.max(1))
        .ok()
        .filter(|&minutes| minutes <= MAX_MINUTES)
}

/// Whether a scheduled toast of the group is one `arm` added: its launch
/// arguments carry a fire time (`args_fire_ms`) and it is due exactly
/// then. A system snooze keeps the toast's arguments but moves the
/// delivery time (or has no fire time at all when the snoozed toast was
/// shown by the host).
pub(crate) const fn armed_by_us(args_fire_ms: Option<i64>, delivery_ms: i64) -> bool {
    matches!(args_fire_ms, Some(fire) if fire == delivery_ms)
}

/// Tags whose toast offered the system snooze, so a snoozed copy may be
/// waiting inside Windows. Bounded: past [`MAX_TAGS`] the oldest is
/// forgotten (its copy, if any, then comes back on its own).
#[derive(Debug, Default)]
pub(crate) struct SnoozableTags {
    tags: HashMap<String, u64>,
    next: u64,
}

impl SnoozableTags {
    /// `tag`'s toast offers the system snooze.
    pub(crate) fn insert(&mut self, tag: &str) {
        self.next += 1;
        if let Some(order) = self.tags.get_mut(tag) {
            *order = self.next;
            return;
        }
        self.tags.insert(tag.to_owned(), self.next);
        if self.tags.len() > MAX_TAGS
            && let Some(oldest) = self
                .tags
                .iter()
                .min_by_key(|(_, order)| **order)
                .map(|(tag, _)| tag.clone())
        {
            self.tags.remove(&oldest);
        }
    }

    /// Forgets `tag`; whether it was known.
    pub(crate) fn remove(&mut self, tag: &str) -> bool {
        self.tags.remove(tag).is_some()
    }

    /// Whether `tag` is known.
    pub(crate) fn contains(&self, tag: &str) -> bool {
        self.tags.contains_key(tag)
    }

    /// Forgets every tag; whether any was known.
    pub(crate) fn clear(&mut self) -> bool {
        let any = !self.tags.is_empty();
        self.tags.clear();
        any
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_round_to_whole_minutes_within_a_day() {
        assert_eq!(minutes(1_000), Some(1));
        assert_eq!(minutes(89_999), Some(1));
        assert_eq!(minutes(90_000), Some(2));
        assert_eq!(minutes(600_000), Some(10));
        assert_eq!(minutes(24 * 3_600_000), Some(MAX_MINUTES));
        assert_eq!(minutes(24 * 3_600_000 + 30_000), None);
        assert_eq!(minutes(u64::MAX), None);
    }

    #[test]
    fn only_toasts_due_at_their_own_fire_time_are_armed() {
        assert!(armed_by_us(Some(42), 42));
        // Snoozed copy of a scheduled toast: same arguments, later time.
        assert!(!armed_by_us(Some(42), 42 + 600_000));
        // Snoozed copy of a toast the host showed: no fire time.
        assert!(!armed_by_us(None, 42));
    }

    #[test]
    fn tags_are_bounded_and_refreshed() {
        let mut tags = SnoozableTags::default();
        tags.insert("first");
        for i in 0..MAX_TAGS - 1 {
            tags.insert(&format!("t{i}"));
        }
        // Touching "first" makes "t0" the oldest.
        tags.insert("first");
        tags.insert("last");
        assert!(tags.contains("first"));
        assert!(!tags.contains("t0"));
        assert_eq!(tags.tags.len(), MAX_TAGS);
        assert!(tags.remove("first"));
        assert!(!tags.remove("first"));
        assert!(tags.clear());
        assert!(!tags.clear());
    }
}
