//! "Mark as unread": a private flag on a chat that shows it as unread until it is opened or
//! marked read. It says nothing about messages: the real read state, the unread count and the
//! read receipts stay as they are, so nobody else ever learns of it.
//!
//! The flag follows the user across devices: at once through an encrypted sync message to our
//! own devices (`SyncMessage::MarkedUnread`), and with the chat's record in the vault for a
//! device linked later. Each change carries its time and the latest one wins. Apps from before
//! it drop the sync message as undecodable and leave the vault field alone.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::send::Job;
use super::Inner;
use crate::content::{Content, SyncMessage};
use crate::error::Result;
use crate::util::now_ms;

/// How far ahead of our clock another device's change may be dated.
const MAX_AHEAD_MS: i64 = 5 * 60_000;

/// The flag as the chat's vault record keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) struct UnreadMark {
    pub unread: bool,
    pub at: i64,
}

impl Inner {
    /// The flag and when it last changed. `None`: never changed.
    pub(super) fn unread_mark(&self, conv_id: &str) -> Result<Option<UnreadMark>> {
        Ok(self
            .db
            .borrow()
            .conn
            .query_row("SELECT marked_unread, marked_unread_at FROM conversations WHERE id = ?1", [conv_id], |r| {
                Ok(UnreadMark { unread: r.get(0)?, at: r.get(1)? })
            })
            .optional()?
            .filter(|m| m.at > 0))
    }

    /// Marks a chat as unread, here and on our other devices.
    pub fn mark_unread(&self, conv_id: &str) -> Result<()> {
        self.conversation_row(conv_id)?;
        if self.change_unread_mark(conv_id, true)? {
            self.emit_conversation(conv_id);
        }
        Ok(())
    }

    /// The chat was opened or marked read: the flag goes, on our other devices too. The caller
    /// tells the interface when this returns true.
    pub(super) fn clear_unread_mark(&self, conv_id: &str) -> Result<bool> {
        self.change_unread_mark(conv_id, false)
    }

    fn change_unread_mark(&self, conv_id: &str, unread: bool) -> Result<bool> {
        let cur = self.unread_mark(conv_id)?;
        if cur.is_some_and(|m| m.unread) == unread {
            return Ok(false);
        }
        // Later than the change it replaces, whatever the clocks of our devices say.
        let at = now_ms().max(cur.map_or(0, |m| m.at) + 1);
        self.store_unread_mark(conv_id, UnreadMark { unread, at })?;
        // Temporary mode leaves no trace on the other devices.
        if !self.temporary_mode() {
            let row = self.conversation_row(conv_id)?;
            let (peer, group_id) = match row.peer_account_id {
                Some(p) => (Some(p), None),
                None => (None, row.group_id),
            };
            if peer.is_some() || group_id.is_some() {
                self.enqueue(&Job::OwnDevices { content: Content::Sync(SyncMessage::MarkedUnread { peer, group_id, unread, at }) })?;
            }
            self.vault_put_conversation(conv_id);
        }
        Ok(true)
    }

    fn store_unread_mark(&self, conv_id: &str, m: UnreadMark) -> Result<()> {
        self.db.borrow().conn.execute(
            "UPDATE conversations SET marked_unread = ?2, marked_unread_at = ?3 WHERE id = ?1",
            params![conv_id, m.unread, m.at],
        )?;
        Ok(())
    }

    /// A change made on another device of ours. Returns whether it was newer than ours.
    pub(super) fn merge_unread_mark(&self, conv_id: &str, m: UnreadMark) -> Result<bool> {
        let at = m.at.min(now_ms() + MAX_AHEAD_MS);
        if at <= self.unread_mark(conv_id)?.map_or(0, |c| c.at) {
            return Ok(false);
        }
        self.store_unread_mark(conv_id, UnreadMark { unread: m.unread, at })?;
        Ok(true)
    }

    pub(super) fn apply_marked_unread_sync(&self, peer: Option<&str>, group_id: Option<&str>, unread: bool, at: i64) -> Result<()> {
        let conv = match (peer, group_id) {
            (Some(p), None) if crate::util::is_id(p) => self.conversation_id_for_peer(p)?,
            (None, Some(g)) if crate::util::is_id(g) => self.conversation_id_for_group(g)?,
            _ => {
                log::warn!("dropping a malformed unread mark sync");
                return Ok(());
            }
        };
        let Some(conv) = conv else { return Ok(()) };
        if self.merge_unread_mark(&conv, UnreadMark { unread, at })? {
            self.emit_conversation(&conv);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::backup::test_support::{add_chat, core, message, sign_in, uuid};

    const PEER: &str = "11111111-1111-4111-8111-111111111111";
    const GROUP: &str = "22222222-2222-4222-8222-222222222222";

    fn jobs(i: &Inner, like: &str) -> i64 {
        i.db.borrow().conn.query_row("SELECT COUNT(*) FROM outbox WHERE job LIKE ?1", [like], |r| r.get(0)).unwrap()
    }

    #[tokio::test]
    async fn marking_unread_changes_nothing_else_and_reading_clears_it() {
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = core(dir.path());
        let ev = events.clone();
        core.run(move |i| async move {
            sign_in(&i)?;
            add_chat(&i, PEER, "d")?;
            i.insert_message(message(&uuid(1), "d", PEER, "hi", vec![]))?;
            i.mark_read("d")?;
            let receipts = jobs(&i, "%receipt%");
            assert!(!i.get_conversation("d")?.marked_unread);

            i.mark_unread("d")?;
            let c = i.get_conversation("d")?;
            assert!(c.marked_unread);
            assert_eq!(c.unread_count, 0, "no message becomes unread");
            assert!(i.message_row(&uuid(1))?.is_some());
            assert_eq!(jobs(&i, "%own_devices%marked_unread%"), 1);
            assert_eq!(jobs(&i, "%receipt%"), receipts, "nobody else is told");
            assert!(ev.named("conversation_updated").last().is_some_and(|c| c["marked_unread"] == true));
            i.mark_unread("d")?;
            assert_eq!(jobs(&i, "%own_devices%marked_unread%"), 1, "marked already: nothing to tell");

            i.mark_read("d")?;
            assert!(!i.get_conversation("d")?.marked_unread);
            assert_eq!(jobs(&i, "%own_devices%marked_unread%"), 2);
            assert_eq!(jobs(&i, "%receipt%"), receipts, "read before: no second receipt");
            i.mark_read("d")?;
            assert_eq!(jobs(&i, "%own_devices%marked_unread%"), 2);

            // Reading without receipts: the flag goes, the messages stay unread.
            i.insert_message(message(&uuid(2), "d", PEER, "again", vec![]))?;
            i.set_read_incognito("d", true)?;
            i.mark_unread("d")?;
            i.mark_read("d")?;
            let c = i.get_conversation("d")?;
            assert_eq!((c.marked_unread, c.unread_count), (false, 1));
            assert_eq!(jobs(&i, "%receipt%"), receipts);
            assert!(i.mark_unread("nope").is_err());
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    #[tokio::test]
    async fn the_latest_change_of_any_device_wins() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            add_chat(&i, PEER, "d")?;
            i.db.borrow().conn.execute("INSERT INTO conversations (id, kind, group_id, created_at, updated_at, accepted) VALUES ('g', 'group', ?1, 0, 0, 1)", [GROUP])?;
            let marked = |c: &str| i.get_conversation(c).unwrap().marked_unread;
            let now = now_ms();
            i.apply_marked_unread_sync(Some(PEER), None, true, now - 1_000)?;
            i.apply_marked_unread_sync(None, Some(GROUP), true, now - 1_000)?;
            assert!(marked("d") && marked("g"));
            assert_eq!(jobs(&i, "%marked_unread%"), 0, "a sync is not sent on");
            i.apply_marked_unread_sync(Some(PEER), None, false, now - 2_000)?;
            assert!(marked("d"), "an older change");
            i.apply_marked_unread_sync(Some(PEER), None, false, now - 500)?;
            assert!(!marked("d"));

            // Malformed, or about a chat that is not here: nothing happens.
            i.apply_marked_unread_sync(Some(PEER), Some(GROUP), true, now)?;
            i.apply_marked_unread_sync(None, None, true, now)?;
            i.apply_marked_unread_sync(Some("../x"), None, true, now)?;
            i.apply_marked_unread_sync(Some(GROUP), None, true, now)?;
            assert!(!marked("d"));

            // Dated by a device whose clock is far ahead: a change here still replaces it.
            i.apply_marked_unread_sync(Some(PEER), None, true, i64::MAX)?;
            assert!(marked("d"));
            assert!(i.unread_mark("d")?.unwrap().at <= now_ms() + MAX_AHEAD_MS);
            i.mark_read("d")?;
            assert!(!marked("d"));
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    #[test]
    fn wire_stays_compatible() {
        let c = Content::Sync(SyncMessage::MarkedUnread { peer: Some(PEER.into()), group_id: None, unread: true, at: 5 });
        let json = serde_json::to_value(&c).unwrap();
        assert!(json.get("group_id").is_none(), "{json}");
        let text = json.to_string();
        assert!(text.contains("marked_unread") && text.contains(PEER), "{text}");
        // What an app that does not know a sync message does with it: refuses the whole payload.
        assert!(serde_json::from_str::<Content>(&text.replace("marked_unread", "from_the_future")).is_err());
        assert!(serde_json::from_str::<Content>(&text).is_ok());
    }
}
