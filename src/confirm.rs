//! Pending actions that need `/chunkloader confirm`, one per sender, with an expiry.

use std::collections::BTreeMap;

/// Seconds a pending action stays valid.
pub const CONFIRM_SECS: f64 = 30.0;

#[derive(Debug)]
pub struct Pending<T> {
    slots: BTreeMap<String, (f64, T)>,
}

impl<T> Pending<T> {
    pub const fn new() -> Self {
        Self {
            slots: BTreeMap::new(),
        }
    }

    /// Stores the action for `key`, replacing an earlier one.
    pub fn set(&mut self, key: &str, now: f64, action: T) {
        self.slots.insert(key.to_string(), (now, action));
    }

    /// Takes the action unless it expired. An expired action is dropped.
    pub fn take(&mut self, key: &str, now: f64) -> Option<T> {
        let (at, action) = self.slots.remove(key)?;
        (now - at <= CONFIRM_SECS).then_some(action)
    }
}

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_within_window_once() {
        let mut p = Pending::new();
        p.set("a", 10.0, 1);
        assert_eq!(p.take("a", 39.9), Some(1));
        assert_eq!(p.take("a", 39.9), None);
    }

    #[test]
    fn expired_is_none_and_dropped() {
        let mut p = Pending::new();
        p.set("a", 10.0, 1);
        assert_eq!(p.take("a", 40.5), None);
        assert_eq!(p.take("a", 41.0), None);
    }

    #[test]
    fn senders_are_independent_and_set_replaces() {
        let mut p = Pending::new();
        p.set("a", 0.0, 1);
        p.set("b", 0.0, 2);
        p.set("a", 5.0, 3);
        assert_eq!(p.take("b", 1.0), Some(2));
        assert_eq!(p.take("a", 6.0), Some(3));
    }
}
