//! The device's guard against forced or guessed unlocking (crate::profiles keeps it in the
//! profile list, `profiles.json`, under `guard`):
//!
//! - **Emergency password.** An optional second password. Typed where a password is asked to
//!   open an account (start screen, "open another account", app lock), it is answered like the
//!   real one where that is possible, and meanwhile the sensitive data on this device is
//!   destroyed for good: every hidden account (its keys overwritten, then its files deleted,
//!   then its entry in the profile list), and the disappearing and view-once messages of the
//!   account that opens (or, if chosen, `duress_all`, all of its conversations: it opens
//!   empty). Only a salted Argon2id hash of it is stored ([`crypto::duress_hash`]);
//!   it unlocks nothing, so it adds no way into any data. When none is set the same two fields
//!   hold random bytes of the same shape, so the file reads the same with or without one.
//! - **Wipe after wrong passwords.** Optional: after `max_attempts` wrong passwords in a row
//!   (0 = off) the hidden accounts (or, if chosen, every account on this device) are
//!   destroyed the same way. The count is written to disk *before* each password is checked
//!   and cleared only by a right password, so quitting or killing the app does not reset it.
//!
//! What a copy of the disk tells: that the guard exists (every install has one), whether
//! "wipe after wrong passwords" is on, its limit and the current count, and what an emergency
//! password would delete. Not whether an
//! emergency password is set, unless the attacker guesses it (one Argon2id run of 64 MiB per
//! guess). Both features act only through the app: someone who copies the disk first and
//! attacks the copy is not stopped by either.
//!
//! Only the password screens count attempts (crate::profiles: `profile_open`,
//! `profile_open_by_number`, `app_lock_unlock`). Nothing that arrives over the network, and no
//! password check inside an open account (linking a device, settings), touches the count.

use serde::{Deserialize, Serialize};

use crate::crypto;

/// Choices for "wipe after N wrong passwords" (0 = off).
pub const ATTEMPT_CHOICES: &[u32] = &[0, 3, 5, 10, 20];

/// What the wipe after wrong passwords destroys.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WipeScope {
    /// The hidden accounts, plus the disappearing and view-once messages of the open one.
    #[default]
    Hidden,
    /// Every account on this device.
    All,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Guard {
    /// Hex salt (16 bytes) and hash (32 bytes) of the emergency password, or random filler of
    /// the same shape when none is set.
    #[serde(default)]
    pub salt: String,
    #[serde(default)]
    pub hash: String,
    /// Wipe after this many wrong passwords in a row (0: off).
    #[serde(default)]
    pub max_attempts: u32,
    #[serde(default)]
    pub wipe: WipeScope,
    /// Wrong passwords in a row so far.
    #[serde(default)]
    pub failed: u32,
    /// The emergency password also deletes every conversation of the account that stays open
    /// (not only its disappearing and view-once messages). A choice that can be made with or
    /// without an emergency password, so it does not tell whether one is set.
    #[serde(default)]
    pub duress_all: bool,
}

/// What one password attempt amounts to, from the two checks made for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The real password: the count goes back to 0.
    Right,
    /// The emergency password (and not the real one): destroy the sensitive data, then answer
    /// as for the real password where possible. The count goes back to 0.
    Duress,
    /// Neither. `wipe`: the limit was just reached (the count goes back to 0 after the wipe).
    Wrong { wipe: Option<WipeScope> },
}

impl Guard {
    fn filler() -> (String, String) {
        (hex::encode(crypto::random_bytes::<16>()), hex::encode(crypto::random_bytes::<32>()))
    }

    fn well_formed(&self) -> bool {
        let ok = |s: &str, n: usize| s.len() == n * 2 && hex::decode(s).is_ok();
        ok(&self.salt, 16) && ok(&self.hash, 32)
    }

    /// Fills a missing or damaged emergency-password slot with random filler (a profile list
    /// of an older version, or a new install). Returns whether it changed.
    pub fn ensure(&mut self) -> bool {
        let mut changed = false;
        if !self.well_formed() {
            (self.salt, self.hash) = Self::filler();
            changed = true;
        }
        if !ATTEMPT_CHOICES.contains(&self.max_attempts) {
            self.max_attempts = 0;
            changed = true;
        }
        changed
    }

    /// The slot for `password` (slow: one Argon2id run). Off the UI thread.
    pub fn duress_slot(password: &str) -> crate::Result<(String, String)> {
        let salt = crypto::random_bytes::<16>();
        Ok((hex::encode(salt), hex::encode(crypto::duress_hash(password, &salt)?)))
    }

    /// Sets the emergency password (`slot` from [`Guard::duress_slot`]).
    pub fn set_duress(&mut self, slot: (String, String)) {
        (self.salt, self.hash) = slot;
    }

    /// Removes the emergency password: fresh filler, indistinguishable from a set one.
    pub fn clear_duress(&mut self) {
        (self.salt, self.hash) = Self::filler();
    }

    /// Whether `password` is the emergency password. Always one full Argon2id run, whether one
    /// is set or not (same time either way). Slow: off the UI thread.
    pub fn is_duress(&self, password: &str) -> bool {
        if password.is_empty() {
            // Still the same work, so an empty field takes as long as any other.
            let _ = crypto::duress_hash("\u{0}", &[0u8; 16]);
            return false;
        }
        let (Ok(salt), Ok(hash)) = (hex::decode(&self.salt), hex::decode(&self.hash)) else {
            let _ = crypto::duress_hash(password, &[0u8; 16]);
            return false;
        };
        match crypto::duress_hash(password, &salt) {
            Ok(h) => crypto::ct_eq(&h, &hash),
            Err(_) => false,
        }
    }

    /// Counts an attempt before its password is checked (saved by the caller first, so the
    /// count survives the app being killed during the check). Returns the count before.
    pub fn begin_attempt(&mut self) -> u32 {
        let before = self.failed;
        self.failed = self.failed.saturating_add(1);
        before
    }

    /// The result of an attempt counted with [`Guard::begin_attempt`]: `right` (the real
    /// password opened it) and `duress` (it is the emergency password). Updates the count.
    pub fn finish_attempt(&mut self, right: bool, duress: bool) -> Outcome {
        if right {
            self.failed = 0;
            return Outcome::Right;
        }
        if duress {
            self.failed = 0;
            return Outcome::Duress;
        }
        if self.max_attempts > 0 && self.failed >= self.max_attempts {
            self.failed = 0;
            return Outcome::Wrong { wipe: Some(self.wipe) };
        }
        Outcome::Wrong { wipe: None }
    }

    /// The attempt could not be checked (an error other than a wrong password): it does not
    /// count.
    pub fn cancel_attempt(&mut self, before: u32) {
        self.failed = before;
    }

    /// "Wipe after N wrong passwords" as set from the UI. A limit not among
    /// [`ATTEMPT_CHOICES`] is refused. Changing it starts the count again.
    pub fn set_attempts(&mut self, max_attempts: u32, wipe: WipeScope) -> bool {
        if !ATTEMPT_CHOICES.contains(&max_attempts) {
            return false;
        }
        self.max_attempts = max_attempts;
        self.wipe = wipe;
        self.failed = 0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filler_and_set_slot_look_the_same() {
        let mut g = Guard::default();
        assert!(g.ensure());
        assert!(!g.ensure(), "stable");
        let (empty_salt, empty_hash) = (g.salt.clone(), g.hash.clone());
        g.set_duress(Guard::duress_slot("1234 help").unwrap());
        assert_eq!((g.salt.len(), g.hash.len()), (empty_salt.len(), empty_hash.len()));
        assert!(!g.ensure(), "a set slot is well formed too");
        assert!(g.is_duress("1234 help"));
        assert!(!g.is_duress("1234 hel"));
        assert!(!g.is_duress(""));
        // Filler matches nothing, and clearing replaces the slot.
        let set = (g.salt.clone(), g.hash.clone());
        g.clear_duress();
        assert_ne!((g.salt.clone(), g.hash.clone()), set);
        assert!(!g.is_duress("1234 help"));
        // The serialized guard never holds the password.
        g.set_duress(Guard::duress_slot("1234 help").unwrap());
        let raw = serde_json::to_string(&g).unwrap();
        assert!(!raw.contains("1234") && !raw.contains("help"));
        // A damaged slot is replaced by filler instead of failing.
        g.hash = "zz".into();
        assert!(g.ensure());
        assert!(!g.is_duress("1234 help"));
    }

    #[test]
    fn attempts_are_counted_before_the_check() {
        let mut g = Guard::default();
        g.ensure();
        // Off: never wipes, but still counts.
        for _ in 0..30 {
            g.begin_attempt();
            assert_eq!(g.finish_attempt(false, false), Outcome::Wrong { wipe: None });
        }
        assert_eq!(g.failed, 30);
        assert!(!g.set_attempts(4, WipeScope::All), "only the offered choices");
        assert!(g.set_attempts(3, WipeScope::Hidden));
        assert_eq!(g.failed, 0, "changing the setting starts again");
        // Two wrong, then a right one: back to 0.
        for _ in 0..2 {
            g.begin_attempt();
            assert_eq!(g.finish_attempt(false, false), Outcome::Wrong { wipe: None });
        }
        g.begin_attempt();
        assert_eq!(g.finish_attempt(true, false), Outcome::Right);
        assert_eq!(g.failed, 0);
        // Killed during the check: the attempt stays counted (begin_attempt was saved).
        g.begin_attempt();
        g.begin_attempt();
        assert_eq!(g.failed, 2);
        g.begin_attempt();
        assert_eq!(g.finish_attempt(false, false), Outcome::Wrong { wipe: Some(WipeScope::Hidden) });
        assert_eq!(g.failed, 0, "after the wipe the count starts again");
        // An attempt that could not be checked does not count.
        let before = g.begin_attempt();
        g.cancel_attempt(before);
        assert_eq!(g.failed, 0);
        // The emergency password resets the count and is never a wrong attempt; the real
        // password wins if both match.
        g.begin_attempt();
        g.begin_attempt();
        assert_eq!(g.finish_attempt(false, true), Outcome::Duress);
        assert_eq!(g.failed, 0);
        g.begin_attempt();
        assert_eq!(g.finish_attempt(true, true), Outcome::Right);
        g.set_attempts(5, WipeScope::All);
        for i in 1..=5 {
            g.begin_attempt();
            let o = g.finish_attempt(false, false);
            assert_eq!(o, Outcome::Wrong { wipe: (i == 5).then_some(WipeScope::All) });
        }
    }

    #[test]
    fn older_lists_get_a_guard() {
        let g: Guard = serde_json::from_str("{}").unwrap();
        assert_eq!(g.max_attempts, 0);
        assert_eq!(g.wipe, WipeScope::Hidden);
        let mut g: Guard = serde_json::from_str(r#"{"max_attempts":7,"wipe":"all"}"#).unwrap();
        assert!(g.ensure());
        assert_eq!(g.max_attempts, 0, "an unknown limit is off");
        assert_eq!(g.wipe, WipeScope::All);
    }
}
