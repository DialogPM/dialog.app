//! What a voice message says, as written down by the speech recognition of this device
//! (crates/voice-text; the mobile and desktop apps have it). The core just keeps the text, inside the
//! encrypted database: it is never sent, never synced to our other devices and not in the backup.
//!
//! It goes with what it was made from: with the message ([`TRIGGERS`]) and with the recording,
//! when its keeping time ends (engine/retention.rs). In temporary mode, where nothing of the chats
//! is written to disk, it is not kept.

use rusqlite::params;
use serde::{Deserialize, Serialize};

use super::Inner;
use crate::error::{CoreError, Result};

const PREFIX: &str = "transcript:";

/// Hours of speech fit in it.
const MAX_LEN: usize = 512 * 1024;

/// Deletes the text with its message. Made on every start rather than by a migration: they only
/// concern entries that do without a table of their own.
pub(crate) const TRIGGERS: &str = "
CREATE TRIGGER IF NOT EXISTS transcripts_message_gone AFTER DELETE ON messages BEGIN
    DELETE FROM kv WHERE key = 'transcript:' || OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS transcripts_message_deleted AFTER UPDATE OF deleted ON messages WHEN NEW.deleted = 1 BEGIN
    DELETE FROM kv WHERE key = 'transcript:' || OLD.id;
END;";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transcript {
    pub text: String,
    /// The language it was heard in (a code of the app).
    pub lang: String,
}

impl Inner {
    pub fn transcript(&self, message_id: &str) -> Result<Option<Transcript>> {
        self.db.borrow().kv_get_json(&format!("{PREFIX}{message_id}"))
    }

    /// Keeps the text of a voice message; the one it replaces is gone. False when it is not kept:
    /// in temporary mode, and for a message that is gone or may be played only once.
    pub fn set_transcript(&self, message_id: &str, transcript: &Transcript) -> Result<bool> {
        if transcript.text.len() > MAX_LEN || transcript.lang.len() > 16 {
            return Err(CoreError::invalid("transcript too large"));
        }
        if self.temporary_mode() {
            return Ok(false);
        }
        let db = self.db.borrow();
        let lives: i64 =
            db.conn.query_row("SELECT COUNT(*) FROM messages WHERE id = ?1 AND deleted = 0 AND view_once = 0", params![message_id], |r| r.get(0))?;
        if lives == 0 {
            return Ok(false);
        }
        db.kv_set_json(&format!("{PREFIX}{message_id}"), transcript)?;
        Ok(true)
    }

    pub(super) fn drop_transcript(&self, message_id: &str) -> Result<()> {
        self.db.borrow().kv_delete(&format!("{PREFIX}{message_id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::backup::test_support::{add_chat, core, message, sign_in, uuid};
    use super::*;

    fn said(text: &str) -> Transcript {
        Transcript { text: text.into(), lang: "ro".into() }
    }

    #[tokio::test]
    async fn a_transcript_goes_with_its_message() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            add_chat(&i, "peer", "d1")?;
            for n in 1..=3 {
                i.insert_message(message(&uuid(n), "d1", "peer", "", vec![]))?;
                assert!(i.set_transcript(&uuid(n), &said("Bună."))?);
            }
            assert!(i.set_transcript(&uuid(1), &said("Bună ziua."))?);
            assert_eq!(i.transcript(&uuid(1))?, Some(said("Bună ziua.")));
            i.db.borrow().conn.execute("UPDATE messages SET deleted = 1 WHERE id = ?1", [uuid(1)])?;
            i.db.borrow().conn.execute("DELETE FROM messages WHERE id = ?1", [uuid(2)])?;
            assert_eq!((i.transcript(&uuid(1))?, i.transcript(&uuid(2))?), (None, None));
            assert_eq!(i.transcript(&uuid(3))?, Some(said("Bună.")));
            // Nothing is kept for a message that is gone, unknown or for one look only.
            i.db.borrow().conn.execute("UPDATE messages SET view_once = 1 WHERE id = ?1", [uuid(3)])?;
            for n in [1, 2, 3, 9] {
                assert!(!i.set_transcript(&uuid(n), &said("x"))?, "{n}");
            }
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    #[tokio::test]
    async fn temporary_mode_keeps_none() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            add_chat(&i, "peer", "d1")?;
            i.insert_message(message(&uuid(1), "d1", "peer", "", vec![]))?;
            assert!(i.set_transcript(&uuid(1), &said("Bună."))?);
            i.set_temporary_mode(true)?;
            assert!(i.message_row(&uuid(1))?.is_some(), "the message is still there, in memory");
            assert_eq!(i.transcript(&uuid(1))?, None, "what was on disk is gone");
            assert!(!i.set_transcript(&uuid(1), &said("Bună."))?);
            assert_eq!(i.transcript(&uuid(1))?, None);
            i.set_temporary_mode(false)?;
            assert!(i.set_transcript(&uuid(1), &said("Bună."))?);
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }
}
