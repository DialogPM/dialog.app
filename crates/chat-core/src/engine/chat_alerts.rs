//! Per-chat notification exceptions and reading without receipts.
//!
//! Exceptions apply while a chat is muted: @mentions of us still notify (on unless turned
//! off, as before), replies to our messages notify (off unless turned on), and calls ring or
//! not (unless chosen: direct calls ring, group calls do not, as before). The apps decide the
//! message notifications from the chat's fields; the core decides the calls (engine/calls.rs,
//! engine/group_calls.rs). They reach our other devices with the chat's vault record.
//!
//! Reading without receipts ("incognito") is a mode of one chat on this device: while it is on,
//! opening the chat marks nothing read, so no read receipt goes out and the chat stays unread on
//! our other devices. It ends when turned off or when we send a message there; the apps then
//! mark the chat read as usual. Peeking at a chat from the list is the same mode, turned off
//! again when the chat is left.

use serde::{Deserialize, Serialize};

use super::conversations::ConversationRow;
use super::Inner;
use crate::error::Result;
use crate::util::now_ms;

fn yes() -> bool {
    true
}

/// A chat's exceptions while it is muted (stored and synced).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatNotify {
    /// @mentions of us notify.
    #[serde(default = "yes")]
    pub mentions: bool,
    /// Replies to our messages notify.
    #[serde(default)]
    pub replies: bool,
    /// Calls ring; None = as before (direct calls ring, group calls do not).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calls: Option<bool>,
}

impl Default for ChatNotify {
    fn default() -> Self {
        Self { mentions: true, replies: false, calls: None }
    }
}

fn notify_key(conv_id: &str) -> String {
    format!("chat_notify:{conv_id}")
}

fn incognito_key(conv_id: &str) -> String {
    format!("read_incognito:{conv_id}")
}

/// Whether a chat is muted right now.
pub fn row_muted(row: &ConversationRow) -> bool {
    row.muted_until.is_some_and(|m| m == -1 || m > now_ms())
}

impl Inner {
    pub fn chat_notify(&self, conv_id: &str) -> ChatNotify {
        self.db.borrow().kv_get_json(&notify_key(conv_id)).ok().flatten().unwrap_or_default()
    }

    pub(super) fn set_chat_notify(&self, conv_id: &str, n: ChatNotify) -> Result<()> {
        let db = self.db.borrow();
        if n == ChatNotify::default() {
            db.kv_delete(&notify_key(conv_id))
        } else {
            db.kv_set_json(&notify_key(conv_id), &n)
        }
    }

    /// Whether calls in this chat may ring as far as its mute goes.
    pub(super) fn chat_call_rings(&self, row: &ConversationRow) -> bool {
        !row_muted(row) || self.chat_notify(&row.id).calls.unwrap_or(row.group_id.is_none())
    }

    /// Whether an incoming call in this chat (None: a chat we do not have) stays silent: do not
    /// disturb, the notification profile on, or the chat's mute.
    pub(super) fn call_silenced(&self, conv_id: Option<&str>) -> bool {
        if self.dnd_active() {
            return true;
        }
        let row = conv_id.and_then(|c| self.conversation_row(c).ok());
        !self.profile_allows_call(row.as_ref()) || row.is_some_and(|r| !self.chat_call_rings(&r))
    }

    pub fn read_incognito(&self, conv_id: &str) -> bool {
        self.db.borrow().kv_get_json::<bool>(&incognito_key(conv_id)).ok().flatten().unwrap_or(false)
    }

    /// Turns reading without receipts on or off for a chat (this device only).
    pub fn set_read_incognito(&self, conv_id: &str, on: bool) -> Result<()> {
        self.conversation_row(conv_id)?;
        if on == self.read_incognito(conv_id) {
            return Ok(());
        }
        {
            let db = self.db.borrow();
            if on {
                db.kv_set_json(&incognito_key(conv_id), &true)?;
            } else {
                db.kv_delete(&incognito_key(conv_id))?;
            }
        }
        self.emit_conversation(conv_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_and_default_values() {
        let n: ChatNotify = serde_json::from_str("{}").unwrap();
        assert_eq!(n, ChatNotify::default());
        assert!(n.mentions && !n.replies && n.calls.is_none());
        assert_eq!(serde_json::to_string(&ChatNotify::default()).unwrap(), r#"{"mentions":true,"replies":false}"#);
    }

    #[tokio::test]
    async fn calls_and_reading_without_receipts() {
        use crate::engine::notification_profiles::{NotificationProfile, PROFILE_FOREVER};
        use crate::engine::{Core, CoreConfig, EventSink};
        struct Quiet;
        impl EventSink for Quiet {
            fn emit(&self, _: &str, _: serde_json::Value) {}
        }
        const PEER: &str = "11111111-1111-4111-8111-111111111111";
        const GROUP: &str = "22222222-2222-4222-8222-222222222222";
        let dir = tempfile::tempdir().unwrap();
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [7u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: std::sync::Arc::new(Quiet),
        })
        .unwrap();
        core.run(|i| async move {
            i.db.borrow().conn.execute_batch(&format!(
                "INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at) VALUES ('d', 'direct', '{PEER}', 0, 0);
                 INSERT INTO conversations (id, kind, group_id, created_at, updated_at) VALUES ('g', 'group', '{GROUP}', 0, 0);
                 INSERT INTO messages (id, conversation_id, sender_account_id, sender_device, outgoing, kind, status, sent_at,
                    received_at, expires_in, body, read_local)
                 VALUES ('m1', 'd', '{PEER}', 1, 0, 'text', 'delivered', 1, 1, 0, 'hi', 0);
                 UPDATE conversations SET unread_count = 1 WHERE id = 'd';"
            ))?;
            assert!(!i.call_silenced(Some("d")) && !i.call_silenced(Some("g")) && !i.call_silenced(None));

            // Muted: direct calls still ring, group calls do not, unless chosen otherwise.
            i.db.borrow().conn.execute_batch("UPDATE conversations SET muted_until = -1")?;
            assert!(!i.call_silenced(Some("d")) && i.call_silenced(Some("g")));
            i.set_chat_notify("d", ChatNotify { calls: Some(false), ..Default::default() })?;
            i.set_chat_notify("g", ChatNotify { calls: Some(true), ..Default::default() })?;
            assert!(i.call_silenced(Some("d")) && !i.call_silenced(Some("g")));
            assert_eq!(i.get_conversation("d")?.ring_calls, Some(false));
            i.db.borrow().conn.execute_batch("UPDATE conversations SET muted_until = NULL")?;

            // A profile on: only the chats it allows ring, or everyone's calls.
            let mut p = NotificationProfile {
                id: crate::util::new_id(),
                name: "Work".into(),
                emoji: None,
                allowed: vec![format!("peer:{PEER}")],
                calls_from_everyone: false,
                mentions: true,
                schedule: None,
            };
            i.set_notification_profiles(vec![p.clone()]).await?;
            assert!(!i.call_silenced(Some("d")), "not on yet");
            let st = i.set_notification_profile_active(Some(p.id.clone()), PROFILE_FOREVER).await?;
            assert_eq!(st.active.as_ref().map(|a| (a.id.as_str(), a.until, a.manual)), Some((p.id.as_str(), PROFILE_FOREVER, true)));
            assert!(!i.call_silenced(Some("d")) && i.call_silenced(Some("g")) && i.call_silenced(None));
            p.calls_from_everyone = true;
            i.set_notification_profiles(vec![p.clone()]).await?;
            assert!(!i.call_silenced(Some("g")) && !i.call_silenced(None));
            assert!(i.set_notification_profile_active(Some(p.id.clone()), -1).await.is_err(), "no schedule");
            assert!(i.set_notification_profile_active(None, 0).await?.active.is_none());
            i.set_dnd(i64::MAX).await?;
            assert!(i.call_silenced(Some("d")), "do not disturb silences everything");
            i.set_dnd(0).await?;

            // Reading without receipts: nothing is marked read until it is turned off.
            i.set_read_incognito("d", true)?;
            assert!(i.get_conversation("d")?.read_incognito);
            i.mark_read("d")?;
            assert_eq!(i.get_conversation("d")?.unread_count, 1);
            i.set_read_incognito("d", false)?;
            i.mark_read("d")?;
            assert_eq!(i.get_conversation("d")?.unread_count, 0);
            assert!(i.set_read_incognito("nope", true).is_err());
            Ok(())
        })
        .await
        .unwrap();
    }
}
