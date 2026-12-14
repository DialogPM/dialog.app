//! What the device's guard (crate::guard) needs from an open account:
//!
//! - [`Inner::purge_ephemeral_messages`]: the disappearing and view-once messages not yet
//!   expired are deleted now, as if their timer had run out (files overwritten and removed,
//!   rows deleted with secure_delete, the write-ahead log folded in, vault copies deleted).
//!   Run by the emergency password and by the wipe after wrong passwords on the account that
//!   stays open. Nothing is sent to anyone: the other side keeps its copy until its own timer.
//! - [`Inner::purge_all_history`]: every conversation of the account is deleted from this
//!   device the same way; the account stays, empty. Run by the emergency password when the
//!   user chose "also delete all conversations".
//! - The hidden-account close policy: when an open hidden account goes back to the start
//!   screen by itself (the apps apply it; kept in the account's own encrypted database, so the
//!   disk says nothing about it while the account is closed). Not synced to other devices.

use serde::{Deserialize, Serialize};

use super::Inner;
use crate::error::{CoreError, Result};

const KV_HIDDEN_CLOSE: &str = "hidden_close";

/// When an open hidden account closes by itself: "bg0" / "bg60" / "bg300" (when the app has
/// been in the background that many seconds), "lock" (when the app lock comes on) or
/// "manual" (only with "Switch account").
pub const HIDDEN_CLOSE_CHOICES: &[&str] = &["bg0", "bg60", "bg300", "lock", "manual"];
/// The default: one minute in the background (a photo picker or a call screen puts the app in
/// the background for a moment; a minute covers that and little more).
pub const HIDDEN_CLOSE_DEFAULT: &str = "bg60";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HiddenClose {
    pub policy: String,
    pub options: Vec<String>,
}

impl Inner {
    pub fn get_hidden_close(&self) -> HiddenClose {
        let stored: Option<String> = self.db.borrow().kv_get_json(KV_HIDDEN_CLOSE).ok().flatten();
        let policy = stored.filter(|p| HIDDEN_CLOSE_CHOICES.contains(&p.as_str())).unwrap_or_else(|| HIDDEN_CLOSE_DEFAULT.to_string());
        HiddenClose { policy, options: HIDDEN_CLOSE_CHOICES.iter().map(|s| s.to_string()).collect() }
    }

    pub fn set_hidden_close(&self, policy: &str) -> Result<HiddenClose> {
        if !HIDDEN_CLOSE_CHOICES.contains(&policy) {
            return Err(CoreError::invalid("unknown policy"));
        }
        if self.locked.get() {
            return Err(CoreError::invalid("the local data is locked"));
        }
        self.db.borrow().kv_set_json(KV_HIDDEN_CLOSE, &policy)?;
        Ok(self.get_hidden_close())
    }

    /// Deletes every disappearing and view-once message of this account now (see the module
    /// documentation). Returns how many were deleted.
    pub fn purge_ephemeral_messages(&self) -> Result<usize> {
        if self.locked.get() {
            return Ok(0);
        }
        let ids: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT id FROM messages WHERE view_once != 0 OR expires_in > 0 OR expires_at IS NOT NULL")?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        if ids.is_empty() {
            return Ok(0);
        }
        // Errors are logged per message; the others still go.
        let _ = self.delete_messages_local(&ids);
        if let Err(e) = self.db.borrow().conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);") {
            log::warn!("wal checkpoint after the purge: {e}");
        }
        Ok(ids.len())
    }

    /// Deletes every conversation of this account from this device now: all messages and
    /// their files (as [`Inner::purge_ephemeral_messages`] deletes them), the chats themselves
    /// and the drafts. Groups we are still a member of stay, empty (see
    /// [`Inner::delete_conversation`]); contacts, keys and settings are kept, so the account
    /// opens and works, with nothing in it. Run by the emergency password when the user chose
    /// so (crate::guard, `duress_all`). Nothing is sent to anyone, and the account's other
    /// devices keep their copies. Returns how many conversations were emptied.
    pub fn purge_all_history(&self) -> Result<usize> {
        if self.locked.get() {
            return Ok(0);
        }
        let ids: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT id FROM conversations")?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for id in &ids {
            // Errors are logged per conversation; the others still go.
            if let Err(e) = self.delete_conversation(id) {
                log::warn!("purge: a conversation could not be deleted: {e}");
            }
        }
        // What is left of a kept group: no draft, and no message that slipped past.
        let db = self.db.borrow();
        if let Err(e) = db.conn.execute_batch("UPDATE conversations SET draft = NULL; DELETE FROM messages; PRAGMA wal_checkpoint(TRUNCATE);") {
            log::warn!("purge: cleaning up after the conversations: {e}");
        }
        Ok(ids.len())
    }

    /// What the emergency password deletes in the account that stays open: everything
    /// (`all`), or only the disappearing and view-once messages.
    pub fn purge_for_guard(&self, all: bool) -> Result<usize> {
        if all {
            self.purge_all_history()
        } else {
            self.purge_ephemeral_messages()
        }
    }
}
