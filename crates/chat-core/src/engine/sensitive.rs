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
        // Stories last a day at most: they go too.
        self.purge_stories();
        let ids: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT id FROM messages WHERE view_once != 0 OR expires_in > 0 OR expires_at IS NOT NULL")?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        // Messages waiting to be sent later that would be view-once or disappearing: their
        // text and their stored files go the same way.
        let scheduled = self.ephemeral_scheduled_ids()?;
        if ids.is_empty() && scheduled.is_empty() {
            return Ok(0);
        }
        // Errors are logged per message; the others still go.
        let _ = self.delete_messages_local(&ids);
        self.delete_scheduled(&scheduled);
        if let Err(e) = self.db.borrow().conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);") {
            log::warn!("wal checkpoint after the purge: {e}");
        }
        Ok(ids.len() + scheduled.len())
    }

    /// The scheduled messages (engine/scheduled.rs) that are view-once, or wait in a chat
    /// whose messages disappear (a scheduled message takes the chat's timer when it goes).
    fn ephemeral_scheduled_ids(&self) -> Result<Vec<String>> {
        let db = self.db.borrow();
        let mut st = db.conn.prepare(
            "SELECT s.id, s.payload_json, COALESCE(c.disappearing_seconds, 0) FROM scheduled_messages s
             LEFT JOIN conversations c ON c.id = s.conversation_id",
        )?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?;
        let mut ids = Vec::new();
        for row in rows {
            let (id, payload, timer) = row?;
            let view_once = serde_json::from_str::<serde_json::Value>(&payload).is_ok_and(|p| p["view_once"] == true);
            if view_once || timer > 0 {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    /// Deletes scheduled messages with their stored attachments (the path a user's own
    /// deletion takes). Errors are logged per message; the others still go.
    fn delete_scheduled(&self, ids: &[String]) {
        for id in ids {
            if let Err(e) = self.delete_scheduled_message(id) {
                log::warn!("purge: a scheduled message could not be deleted: {e}");
            }
        }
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
        self.purge_stories();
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
        // Scheduled messages that were not deleted with their chat: with their files.
        let scheduled: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT id FROM scheduled_messages")?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        self.delete_scheduled(&scheduled);
        // What is left of a kept group: no draft, and no message that slipped past.
        let db = self.db.borrow();
        if let Err(e) = db.conn.execute_batch("UPDATE conversations SET draft = NULL; DELETE FROM messages; DELETE FROM scheduled_messages; PRAGMA wal_checkpoint(TRUNCATE);") {
            log::warn!("purge: cleaning up after the conversations: {e}");
        }
        Ok(ids.len())
    }

    /// What the emergency password deletes in the account that stays open: everything
    /// (`all`), or only the disappearing and view-once messages.
    pub fn purge_for_guard(&self, all: bool) -> Result<usize> {
        self.purge_backups_for_guard();
        if all {
            self.purge_all_history()
        } else {
            self.purge_ephemeral_messages()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::backup::test_support::{add_chat, core, uuid};
    use crate::model::StoredAttachment;

    /// The emergency password also takes the messages waiting to be sent later that would be
    /// view-once or disappearing, with the files stored for them; other scheduled messages
    /// stay. Deleting everything takes every scheduled message and its files.
    #[tokio::test]
    async fn the_purge_takes_scheduled_view_once_and_disappearing_messages_with_their_files() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            add_chat(&i, &uuid(1), "plain")?;
            add_chat(&i, &uuid(2), "timed")?;
            i.db.borrow().conn.execute("UPDATE conversations SET disappearing_seconds = 3600 WHERE id = 'timed'", [])?;
            // (id, chat, view-once): each with a stored file.
            let scheduled = [("once", "plain", true), ("timed", "timed", false), ("kept", "plain", false), ("stray", "gone", false)];
            let file = |id: &str| i.media_dir().join(format!("{id}-0.bin"));
            for (id, conv, view_once) in scheduled {
                std::fs::write(file(id), b"secret bytes").unwrap();
                let a = StoredAttachment { id: format!("{id}-0"), local_path: Some(file(id).to_string_lossy().to_string()), download_state: "done".into(), ..Default::default() };
                i.db.borrow().conn.execute(
                    "INSERT INTO scheduled_messages (id, conversation_id, send_at, payload_json, attachments_json, created_at) VALUES (?1, ?2, 9000000000000, ?3, ?4, 0)",
                    rusqlite::params![id, conv, serde_json::json!({ "text": "secret text", "view_once": view_once }).to_string(), serde_json::to_string(&vec![a])?],
                )?;
            }
            let left = |i: &crate::engine::Inner| -> Vec<String> {
                let db = i.db.borrow();
                let mut st = db.conn.prepare("SELECT id FROM scheduled_messages ORDER BY id").unwrap();
                let rows = st.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
                rows
            };

            assert_eq!(i.purge_ephemeral_messages()?, 2);
            assert_eq!(left(&i), ["kept", "stray"]);
            assert!(!file("once").exists() && !file("timed").exists(), "their files went with them");
            assert!(file("kept").exists() && file("stray").exists());

            // Everything: also the one whose chat is no longer there.
            i.purge_all_history()?;
            assert!(left(&i).is_empty());
            assert!(!file("kept").exists() && !file("stray").exists());
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }
}
