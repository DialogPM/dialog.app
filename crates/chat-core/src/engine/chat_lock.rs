//! Locking a single chat.
//!
//! The apps ask for the account password (or, on phones, the fingerprint or face the user
//! allowed for the app lock) before they show a locked chat, and close it again when it is left
//! or the app goes to the background. It hides the chat from someone who holds the unlocked
//! device; it is not a second layer of encryption: the messages stay in the same database, under
//! the same key as all the others.
//!
//! The core keeps the setting and leaves the chat's words out of what is shown outside of it:
//! the preview in the chat list, the search over all chats and the list of starred messages.
//! The setting reaches our other devices with the chat's vault record, like the mute.

use super::Inner;
use crate::error::Result;
use crate::model::MessagePreview;

const KEY: &str = "chat_lock:";

/// An SQL condition: the chat with this id (an expression) is locked.
pub(super) fn sql_locked(conv_id: &str) -> String {
    format!("EXISTS (SELECT 1 FROM kv WHERE kv.key = '{KEY}' || {conv_id})")
}

/// The last message of a locked chat as the chat list gets it: when it came and whether it
/// arrived, not what it says or who wrote it.
pub(super) fn redacted(m: MessagePreview) -> MessagePreview {
    MessagePreview { text: None, sender_name: None, system: None, ..m }
}

impl Inner {
    pub fn chat_locked(&self, conv_id: &str) -> bool {
        self.db.borrow().kv_get_json::<bool>(&format!("{KEY}{conv_id}")).ok().flatten().unwrap_or(false)
    }

    pub(super) fn set_chat_locked(&self, conv_id: &str, on: bool) -> Result<()> {
        let db = self.db.borrow();
        let key = format!("{KEY}{conv_id}");
        if on {
            db.kv_set_json(&key, &true)
        } else {
            db.kv_delete(&key)
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::engine::backup::test_support::{add_chat, core, message, sign_in, uuid};
    use crate::model::ConversationSettingsPatch;

    fn patch(id: &str, locked: bool) -> ConversationSettingsPatch {
        serde_json::from_value(serde_json::json!({ "conversation_id": id, "locked": locked })).unwrap()
    }

    #[tokio::test]
    async fn a_locked_chat_shows_its_words_only_inside() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            add_chat(&i, &uuid(1), "a")?;
            add_chat(&i, &uuid(2), "b")?;
            i.insert_message(message(&uuid(11), "a", &uuid(1), "secret plan", vec![]))?;
            i.insert_message(message(&uuid(12), "b", &uuid(2), "plan for lunch", vec![]))?;
            i.star_message(&uuid(11), true)?;
            i.star_message(&uuid(12), true)?;
            let found = |q: &str, conv: Option<&str>| -> crate::error::Result<Vec<String>> {
                Ok(i.search_messages(q, conv, None)?.into_iter().map(|m| m.conversation_id).collect())
            };
            assert!(!i.get_conversation("a")?.locked);
            assert_eq!(found("plan", None)?.len(), 2);

            let c = i.set_conversation_settings(patch("a", true)).await?;
            assert!(c.locked && i.chat_locked("a") && !i.chat_locked("b"));
            let last = c.last_message.unwrap();
            assert!(last.text.is_none() && last.sender_name.is_none() && last.sent_at > 0);
            assert_eq!(found("plan", None)?, ["b"]);
            assert_eq!(found("plan", Some("a"))?, ["a"], "searching inside the chat still works");
            assert_eq!(i.starred_messages()?.len(), 1);
            // Another setting leaves the lock as it is.
            let other = serde_json::from_value(serde_json::json!({ "conversation_id": "a", "pinned": true }))?;
            assert!(i.set_conversation_settings(other).await?.locked);

            let c = i.set_conversation_settings(patch("a", false)).await?;
            assert!(!c.locked);
            assert_eq!(c.last_message.unwrap().text.as_deref(), Some("secret plan"));
            assert_eq!(found("plan", None)?.len(), 2);
            assert_eq!(i.starred_messages()?.len(), 2);
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }
}
