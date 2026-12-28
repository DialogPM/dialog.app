//! Mentioning everyone in a group ("@everyone").
//!
//! It travels inside the encrypted message (`DataMessage::everyone`: the range of the words in
//! the text), next to the mentions of single members; the server learns nothing of it. Older
//! apps ignore the field and show the message as an ordinary one.
//!
//! Only group admins may do it, and every device checks that itself: the sender must be an
//! admin in this device's attested member list (engine/attest.rs), or the field is dropped and
//! the message is ordinary text. A mention of everyone gets through a muted chat like an
//! @mention of us, unless the member turned that off for the chat (`notify_everyone`), and at
//! most once per group in [`EVERYONE_EVERY_MS`]: another one before that is delivered and
//! highlighted, but does not break through the mute. The time counted is the server's (when it
//! received the envelope), not the `sent_at` the sender chose; the last one that counted is
//! kept apart from the messages, so deleting or expiring the message does not start over.

use rusqlite::params;

use super::conversations::ConversationRow;
use super::Inner;
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::{EveryoneMention, Mention};
use crate::util::now_ms;

/// Everyone in a group is alerted at most once in this time.
pub const EVERYONE_EVERY_MS: i64 = 10 * 60 * 1000;
/// Receivers accept one this much early: the sender waited by its own clock, and how long each
/// message took to reach the server differs.
const EARLY_MS: i64 = 30 * 1000;
/// Longest range highlighted (UTF-16 units): the word for "everyone" of any language.
const MAX_LENGTH: u32 = 64;

fn last_key(conv_id: &str) -> String {
    format!("everyone_last:{conv_id}")
}

fn notify_key(conv_id: &str) -> String {
    format!("chat_notify_everyone:{conv_id}")
}

/// Keeps a well-formed range: inside the text, of a sensible length, apart from the mentions.
pub fn sanitize_everyone(text: Option<&str>, range: Option<&EveryoneMention>, mentions: &[Mention]) -> Option<EveryoneMention> {
    let (text, r) = (text?, range?);
    let end = r.start.checked_add(r.length)?;
    let ok = (1..=MAX_LENGTH).contains(&r.length)
        && end as usize <= text.encode_utf16().count()
        && mentions.iter().all(|m| m.start.saturating_add(m.length) <= r.start || m.start >= end);
    ok.then(|| r.clone())
}

impl Inner {
    /// Whether mentions of everyone get through this chat's mute (on unless turned off).
    pub fn notify_everyone(&self, conv_id: &str) -> bool {
        self.db.borrow().kv_get_json::<bool>(&notify_key(conv_id)).ok().flatten().unwrap_or(true)
    }

    pub(super) fn set_notify_everyone(&self, conv_id: &str, on: bool) -> Result<()> {
        let db = self.db.borrow();
        if on {
            db.kv_delete(&notify_key(conv_id))
        } else {
            db.kv_set_json(&notify_key(conv_id), &false)
        }
    }

    /// Whether `account` may mention everyone in this chat: a group, and an admin of it as far
    /// as this device knows.
    pub(super) fn may_mention_everyone(&self, conv: &ConversationRow, account: &str) -> bool {
        conv.group_id.as_deref().is_some_and(|g| self.is_attested_admin(g, account))
    }

    fn everyone_last(&self, conv_id: &str) -> Option<i64> {
        self.db.borrow().kv_get_json(&last_key(conv_id)).ok().flatten()
    }

    /// Until when we should not mention everyone here again (ms); None: we may now.
    pub(super) fn everyone_wait_until(&self, conv_id: &str) -> Option<i64> {
        let (last, now) = (self.everyone_last(conv_id)?, now_ms());
        ((now - last).abs() < EVERYONE_EVERY_MS).then_some(last + EVERYONE_EVERY_MS)
    }

    /// Checks that we may mention everyone in `conv` now.
    pub(super) fn require_everyone(&self, conv: &ConversationRow) -> Result<()> {
        if !self.may_mention_everyone(conv, &self.me()?) {
            return Err(CoreError::new(ErrorCode::Forbidden, "only group admins can mention everyone"));
        }
        if self.everyone_wait_until(&conv.id).is_some() {
            return Err(CoreError::new(ErrorCode::RateLimited, "everyone in this group was mentioned a short time ago"));
        }
        Ok(())
    }

    /// Notes the mention of everyone of a message just stored (its range already checked,
    /// [`sanitize_everyone`]), before it is queued to be sent or shown. `received`: when the
    /// server received it (0: unknown, or our own message). Ignored when `sender` is not an
    /// admin of the group.
    pub(super) fn store_everyone(
        &self,
        id: &str,
        conv_id: &str,
        sender: &str,
        range: &EveryoneMention,
        outgoing: bool,
        received: i64,
    ) -> Result<()> {
        if !self.may_mention_everyone(&self.conversation_row(conv_id)?, sender) {
            log::warn!("ignoring a mention of everyone from {sender}: not an admin");
            return Ok(());
        }
        let at = if received > 0 { received } else { now_ms() };
        let last = self.everyone_last(conv_id);
        let counts = last.is_none_or(|l| (at - l).abs() >= EVERYONE_EVERY_MS - EARLY_MS);
        let db = self.db.borrow();
        if counts {
            db.kv_set_json(&last_key(conv_id), &last.map_or(at, |l| l.max(at)))?;
        }
        db.conn.execute(
            "UPDATE messages SET everyone_json = ?2, everyone_alert = ?3 WHERE id = ?1",
            params![id, serde_json::to_string(range)?, counts && !outgoing],
        )?;
        Ok(())
    }

    /// The mention of everyone of a message restored from our own devices' records: shown, but
    /// it alerts nobody anymore.
    pub(super) fn restore_everyone(&self, id: &str, range: &EveryoneMention) -> Result<()> {
        self.db.borrow().conn.execute(
            "UPDATE messages SET everyone_json = ?2 WHERE id = ?1 AND everyone_json IS NULL AND deleted = 0",
            params![id, serde_json::to_string(range)?],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::params;

    use super::*;
    use crate::content::{DataMessage, EditAction};
    use crate::engine::backup::test_support::{core, sign_in, uuid, ME};
    use crate::model::{ConversationSettingsPatch, SendMessageRequest};
    use std::rc::Rc;

    const TEXT: &str = "@everyone lunch";

    fn range(start: u32, length: u32) -> EveryoneMention {
        EveryoneMention { start, length }
    }

    #[test]
    fn a_range_must_hold() {
        let ok = |r: EveryoneMention| sanitize_everyone(Some(TEXT), Some(&r), &[]).is_some();
        assert!(ok(range(0, 9)) && ok(range(0, 15)));
        assert!(!ok(range(0, 0)) && !ok(range(0, 16)) && !ok(range(15, 1)) && !ok(range(u32::MAX, 2)));
        assert!(sanitize_everyone(None, Some(&range(0, 9)), &[]).is_none());
        assert!(sanitize_everyone(Some(&"a".repeat(200)), Some(&range(0, 65)), &[]).is_none(), "too long");
        let m = |start| [Mention { account_id: uuid(1), start, length: 3 }];
        assert!(sanitize_everyone(Some(TEXT), Some(&range(0, 9)), &m(8)).is_none(), "overlaps a mention");
        assert!(sanitize_everyone(Some(TEXT), Some(&range(0, 9)), &m(9)).is_some());
    }

    /// An app from before the field reads the message as an ordinary one: its decoder ignores
    /// the fields it does not know. And a message without it is the message of before.
    #[test]
    fn older_apps_read_an_ordinary_message() {
        #[derive(serde::Deserialize)]
        struct Older {
            id: String,
            body: Option<String>,
            #[serde(default)]
            mentions: Vec<Mention>,
        }
        let mut dm = DataMessage { id: uuid(1), body: Some(TEXT.into()), everyone: Some(range(0, 9)), ..Default::default() };
        let old: Older = serde_json::from_str(&serde_json::to_string(&dm).unwrap()).unwrap();
        assert_eq!((old.id, old.body.as_deref(), old.mentions.len()), (uuid(1), Some(TEXT), 0));
        dm.everyone = None;
        let plain = serde_json::to_string(&dm).unwrap();
        assert!(!plain.contains("everyone\":"), "{plain}");
        assert!(serde_json::from_str::<DataMessage>(&plain).unwrap().everyone.is_none());
    }

    /// A group "g" with `admins` and `members`, as the admins confirmed it.
    fn group(i: &Inner, admins: &[&str], members: &[&str]) {
        let gid = uuid(99);
        let db = i.db.borrow();
        let list: std::collections::BTreeMap<String, String> =
            admins.iter().map(|a| (a.to_string(), "admin".to_string())).chain(members.iter().map(|a| (a.to_string(), "member".to_string()))).collect();
        let json: Vec<_> = list.iter().map(|(a, r)| serde_json::json!({ "account_id": a, "role": r })).collect();
        db.conn
            .execute(
                "INSERT INTO groups (group_id, name, members_json, distribution_id) VALUES (?1, 'Crew', ?2, 'd')",
                params![gid, serde_json::to_string(&json).unwrap()],
            )
            .unwrap();
        db.conn
            .execute("INSERT INTO conversations (id, kind, group_id, created_at, updated_at, accepted) VALUES ('g', 'group', ?1, 0, 0, 1)", [&gid])
            .unwrap();
        db.kv_set_json(&format!("group_attested:{gid}"), &crate::engine::attest::Attested { revision: 1, members: list, ..Default::default() }).unwrap();
    }

    fn dm(n: u32) -> DataMessage {
        DataMessage { id: uuid(n), group_id: Some(uuid(99)), body: Some(TEXT.into()), everyone: Some(range(0, 9)), sent_at: now_ms(), ..Default::default() }
    }

    #[tokio::test]
    async fn only_from_admins_and_not_too_often() {
        let dir = tempfile::tempdir().unwrap();
        let (c, _) = core(dir.path());
        c.run(|i: Rc<Inner>| async move {
            sign_in(&i)?;
            let (admin, member) = (uuid(1), uuid(2));
            group(&i, &[&admin], &[&member, ME]);
            const T: i64 = 1_700_000_000_000;
            let min = 60_000;
            let take = |n: u32, from: &str, at: i64| -> Result<(bool, bool)> {
                i.apply_data_received("g", from, 1, dm(n), false, at)?;
                let m = i.get_message(&uuid(n))?;
                assert_eq!(m.text.as_deref(), Some(TEXT), "always delivered");
                assert!(!m.mentions_me, "not a mention of us by name");
                Ok((m.everyone.is_some(), m.everyone_alert))
            };
            assert_eq!(take(10, &member, T)?, (false, false), "not an admin: ordinary text");
            assert_eq!(i.get_conversation("g")?.unread_mentions, 0);
            assert_eq!(take(11, &admin, T)?, (true, true), "one from a member did not use it up");
            assert_eq!(take(12, &admin, T + 5 * min)?, (true, false), "too soon: highlighted only");
            assert_eq!(take(13, &admin, T + 9 * min)?, (true, false));
            // The first one gone from this device does not start over.
            i.delete_message_local(&uuid(11))?;
            assert_eq!(take(14, &admin, T + 9 * min + 1)?, (true, false));
            // Those that did not count do not push the next one away.
            assert_eq!(take(15, &admin, T + 10 * min - 10_000)?, (true, true), "a little early is on time");
            // Late, from while we were away: judged by when the server had it.
            assert_eq!(take(16, &admin, T - 60 * min)?, (true, true));
            assert_eq!(take(17, &admin, T + 11 * min)?, (true, false));

            // The badge counts those that alert, unless the member turned them off.
            assert_eq!(i.get_conversation("g")?.unread_mentions, 2);
            let patch: ConversationSettingsPatch = serde_json::from_value(serde_json::json!({ "conversation_id": "g", "notify_everyone": false }))?;
            let conv = i.set_conversation_settings(patch).await?;
            assert!(!conv.notify_everyone && conv.notify_mentions);
            assert_eq!(conv.unread_mentions, 0);
            assert!(!conv.can_mention_everyone && conv.everyone_wait_until.is_none());

            // Edits: only an admin's keep it, and none alerts.
            let edit = |target: u32, n: u32| DataMessage {
                body: None,
                everyone: None,
                edit: Some(EditAction { target_id: uuid(target), body: "@everyone dinner".into(), mentions: vec![], everyone: Some(range(0, 9)) }),
                ..dm(n)
            };
            i.apply_data_received("g", &member, 1, edit(10, 20), false, T)?;
            assert!(i.get_message(&uuid(10))?.everyone.is_none());
            i.apply_data_received("g", &admin, 1, edit(12, 21), false, T)?;
            let m = i.get_message(&uuid(12))?;
            assert_eq!((m.text.as_deref(), m.everyone, m.everyone_alert), (Some("@everyone dinner"), Some(range(0, 9)), false));

            // In a direct chat it means nothing.
            crate::engine::backup::test_support::add_chat(&i, &admin, "d")?;
            i.apply_data("d", &admin, 1, DataMessage { group_id: None, ..dm(30) }, false)?;
            assert!(i.get_message(&uuid(30))?.everyone.is_none());
            Ok(())
        })
        .await
        .unwrap();
        c.shutdown().await;
    }

    #[tokio::test]
    async fn sending_it() {
        let dir = tempfile::tempdir().unwrap();
        let (c, _) = core(dir.path());
        c.run(|i: Rc<Inner>| async move {
            sign_in(&i)?;
            group(&i, &[ME], &[&uuid(1)]);
            let req = || -> SendMessageRequest {
                serde_json::from_value(serde_json::json!({ "conversation_id": "g", "text": TEXT, "everyone": { "start": 0, "length": 9 } })).unwrap()
            };
            let conv = i.get_conversation("g")?;
            assert!(conv.can_mention_everyone && conv.everyone_wait_until.is_none());
            let sent = i.send_message(req()).await?;
            assert_eq!((sent.everyone.clone(), sent.everyone_alert), (Some(range(0, 9)), false));
            let (_, wire) = i.build_data_message(&sent.id).await?.unwrap();
            assert_eq!(wire.everyone, Some(range(0, 9)));
            assert!(i.get_conversation("g")?.everyone_wait_until.is_some_and(|t| t > now_ms()));
            assert_eq!(i.send_message(req()).await.unwrap_err().code, ErrorCode::RateLimited);

            // One scheduled for later is not held back now; its words move with the text.
            let later = i.schedule_message(req(), now_ms() + 3_600_000).await?;
            let moved = i.update_scheduled_message(&later.id, None, Some("hey @everyone".into()))?;
            assert_eq!(moved.everyone, Some(range(4, 9)));
            assert!(i.update_scheduled_message(&later.id, None, Some("nobody".into()))?.everyone.is_none());

            // Not an admin anymore: refused.
            i.db.borrow().kv_set_json(
                &format!("group_attested:{}", uuid(99)),
                &crate::engine::attest::Attested { revision: 2, members: [(ME.to_string(), "member".to_string())].into_iter().collect(), ..Default::default() },
            )?;
            assert!(!i.get_conversation("g")?.can_mention_everyone);
            assert_eq!(i.send_message(req()).await.unwrap_err().code, ErrorCode::Forbidden);
            assert_eq!(i.schedule_message(req(), now_ms() + 3_600_000).await.unwrap_err().code, ErrorCode::Forbidden);
            Ok(())
        })
        .await
        .unwrap();
        c.shutdown().await;
    }
}
