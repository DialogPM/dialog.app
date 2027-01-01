//! What a received message says in the user's language, as translated on this device
//! (crates/translate-text; the mobile app has it). Like the text of a voice message
//! (engine/transcripts.rs) it is only kept here, inside the encrypted database: never sent, never
//! synced to our other devices and not in the backup.
//!
//! One translation a message, the last one, with the language it is in: asked for in another one,
//! it is not there. When the user picked that language for this message alone it says so
//! ([`Translation::picked`]), and the app can find it without knowing the language. It goes with
//! the message, and when the message is edited ([`TRIGGERS`]). In temporary mode it is not kept.

use rusqlite::params;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::Inner;
use crate::error::{CoreError, Result};

const PREFIX: &str = "translation:";

/// Longer than anything that is translated.
const MAX_LEN: usize = 256 * 1024;

pub(crate) const TRIGGERS: &str = "
CREATE TRIGGER IF NOT EXISTS translations_message_gone AFTER DELETE ON messages BEGIN
    DELETE FROM kv WHERE key = 'translation:' || OLD.id;
END;
CREATE TRIGGER IF NOT EXISTS translations_message_changed AFTER UPDATE OF deleted, body ON messages
WHEN NEW.deleted = 1 OR NEW.body IS NOT OLD.body BEGIN
    DELETE FROM kv WHERE key = 'translation:' || OLD.id;
END;";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Translation {
    pub text: String,
    pub from: String,
    pub to: String,
    /// The numbers in it may not be those of the message.
    #[serde(default)]
    pub numbers_differ: bool,
    /// Where the mentions of the message are in it: start and length, in UTF-16 units.
    #[serde(default)]
    pub mentions: Vec<(u32, u32)>,
    /// The user chose the language for this message alone.
    #[serde(default)]
    pub picked: bool,
}

#[derive(Serialize, Deserialize)]
struct Kept {
    #[serde(flatten)]
    translation: Translation,
    /// SHA-256 of the text it was made from: a voice message may be written down again.
    of: String,
}

fn hash(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

impl Inner {
    /// The translation of `source`, the text of this message, into `to`, if it was made before.
    /// Without `to`: the one into a language picked for this message alone.
    pub fn translation(&self, message_id: &str, source: &str, to: Option<&str>) -> Result<Option<Translation>> {
        let kept: Option<Kept> = self.db.borrow().kv_get_json(&format!("{PREFIX}{message_id}"))?;
        let wanted = |t: &Translation| to.map_or(t.picked, |to| t.to == to);
        Ok(kept.filter(|k| wanted(&k.translation) && k.of == hash(source)).map(|k| k.translation))
    }

    /// Keeps the translation of `source`. False when it is not kept: in temporary mode, and for a
    /// message that is gone or may be seen only once.
    pub fn set_translation(&self, message_id: &str, source: &str, translation: Translation) -> Result<bool> {
        if translation.text.len() > MAX_LEN || translation.from.len() > 16 || translation.to.len() > 16 || translation.mentions.len() > 1000 {
            return Err(CoreError::invalid("translation too large"));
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
        db.kv_set_json(&format!("{PREFIX}{message_id}"), &Kept { translation, of: hash(source) })?;
        Ok(true)
    }

    pub(super) fn drop_translation(&self, message_id: &str) -> Result<()> {
        self.db.borrow().kv_delete(&format!("{PREFIX}{message_id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::backup::test_support::{add_chat, core, message, sign_in, uuid};
    use super::*;

    fn to_ro(text: &str) -> Translation {
        Translation { text: text.into(), from: "en".into(), to: "ro".into(), numbers_differ: false, mentions: vec![(0, 3)], picked: false }
    }

    #[tokio::test]
    async fn a_translation_goes_with_its_message() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            add_chat(&i, "peer", "d1")?;
            for n in 1..=4 {
                i.insert_message(message(&uuid(n), "d1", "peer", "hello", vec![]))?;
                assert!(i.set_translation(&uuid(n), "hello", to_ro("salut"))?);
            }
            assert_eq!(i.translation(&uuid(1), "hello", Some("ro"))?, Some(to_ro("salut")));
            // Into another language, or of another text, it was not made.
            assert_eq!(i.translation(&uuid(1), "hello", Some("de"))?, None);
            assert_eq!(i.translation(&uuid(1), "hello!", Some("ro"))?, None);
            let sql = |s: &str, n| i.db.borrow().conn.execute(s, [uuid(n)]);
            sql("UPDATE messages SET deleted = 1 WHERE id = ?1", 1)?;
            sql("DELETE FROM messages WHERE id = ?1", 2)?;
            sql("UPDATE messages SET body = 'edited' WHERE id = ?1", 3)?;
            sql("UPDATE messages SET status = 'read' WHERE id = ?1", 4)?;
            for n in 1..=3 {
                assert_eq!(i.translation(&uuid(n), "hello", Some("ro"))?, None, "{n}");
            }
            assert!(i.translation(&uuid(4), "hello", Some("ro"))?.is_some());
            i.drop_translation(&uuid(4))?;
            assert_eq!(i.translation(&uuid(4), "hello", Some("ro"))?, None);
            // Nothing is kept for a message that is gone, unknown or for one look only.
            sql("UPDATE messages SET view_once = 1 WHERE id = ?1", 4)?;
            for n in [1, 2, 4, 9] {
                assert!(!i.set_translation(&uuid(n), "hello", to_ro("salut"))?, "{n}");
            }
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    #[tokio::test]
    async fn a_language_picked_for_one_message_is_remembered_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            add_chat(&i, "peer", "d1")?;
            i.insert_message(message(&uuid(1), "d1", "peer", "hello", vec![]))?;
            // One kept by a version that had no such choice.
            let old = serde_json::json!({ "text": "salut", "from": "en", "to": "ro", "of": hash("hello") });
            i.db.borrow().kv_set_json(&format!("{PREFIX}{}", uuid(1)), &old)?;
            assert_eq!(i.translation(&uuid(1), "hello", Some("ro"))?.unwrap().text, "salut");
            assert_eq!(i.translation(&uuid(1), "hello", None)?, None);

            let picked = Translation { text: "hallo".into(), to: "de".into(), picked: true, ..to_ro("") };
            assert!(i.set_translation(&uuid(1), "hello", picked.clone())?);
            assert_eq!(i.translation(&uuid(1), "hello", None)?, Some(picked.clone()));
            assert_eq!(i.translation(&uuid(1), "hello", Some("de"))?, Some(picked));
            assert_eq!(i.translation(&uuid(1), "hello", Some("ro"))?, None, "never the wrong language");
            assert_eq!(i.translation(&uuid(1), "hello!", None)?, None);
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
            i.insert_message(message(&uuid(1), "d1", "peer", "hello", vec![]))?;
            assert!(i.set_translation(&uuid(1), "hello", to_ro("salut"))?);
            i.set_temporary_mode(true)?;
            assert_eq!(i.translation(&uuid(1), "hello", Some("ro"))?, None, "what was on disk is gone");
            assert!(!i.set_translation(&uuid(1), "hello", to_ro("salut"))?);
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }
}
