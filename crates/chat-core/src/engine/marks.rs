//! Pinned and starred messages.
//!
//! Pins are shared: pinning or unpinning is a message to everyone in the conversation and to
//! our own other devices (`DataMessage.pin`, a modification with no body, so apps from before
//! shared pins drop it), and every device shows the same pinned bar. Rules, the same on every
//! device:
//! * A pin lasts 24 hours, 7 days, 30 days or until unpinned, counted from the sender's
//!   timestamp; in a disappearing chat it never outlives its message (it goes with it).
//! * At most [`MAX_PINS`] per conversation: a newer pin (by the sender's timestamp) pushes the
//!   oldest out. A pin or unpin older than the one in place changes nothing, so the order in
//!   which they arrive does not matter. That holds after an unpin too: the time of the last
//!   unpin is kept (the row stays, with `pinned_at` and no `pinned_until`), and a pin from
//!   before it that arrives later (delivered late, sent again) does not pin the message back.
//! * Groups whose info only admins may edit: only admins pin; receivers ignore anyone else's
//!   pin (checked against the attested member list, engine/attest.rs).
//! * A pin leaves a small notice in the chat ("Ana pinned a message").
//!
//! Stars are private: they never go to the other people of a conversation, only to our own
//! other devices (`SyncMessage::Starred`), and stay until removed.
//!
//! Neither is backed up; both go away with their message (deleted, expired, cleared).

use rusqlite::{params, OptionalExtension};

use super::send::Job;
use super::Inner;
use crate::content::{Content, DataMessage, PinAction, SyncMessage};
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::Message;
use crate::util::{new_id, now_ms};

/// Durations offered when pinning (seconds): until unpinned (0), 24 hours, 7 days, 30 days.
pub const PIN_DURATIONS: [i64; 4] = crate::sanitize::PIN_SECONDS;
/// At most this many pinned messages per conversation; pinning another unpins the oldest.
pub const MAX_PINS: usize = 3;
/// `pinned_until` / `starred_until` of a mark that does not expire (the last moment of the
/// year 9999: far enough, and still exact as a JavaScript number).
pub const FOREVER: i64 = 253_402_300_799_000;

/// A message's pin / star state (only values still in the future).
#[derive(Debug, Clone, Copy, Default)]
pub struct Marks {
    pub pinned_until: Option<i64>,
    pub starred_until: Option<i64>,
}

/// When a pin sent at `at` for `seconds` (0: until unpinned) ends, for a message that
/// disappears at `expires_at` (if it does).
pub(super) fn pin_until(at: i64, seconds: i64, expires_at: Option<i64>) -> i64 {
    let until = if seconds <= 0 { FOREVER } else { at.saturating_add(seconds.saturating_mul(1000)).min(FOREVER) };
    expires_at.map_or(until, |e| until.min(e))
}

impl Inner {
    pub(super) fn message_marks(&self, id: &str) -> Marks {
        let now = now_ms();
        self.db
            .borrow()
            .conn
            .query_row("SELECT pinned_until, starred_until FROM message_marks WHERE message_id = ?1", [id], |r| {
                Ok(Marks { pinned_until: r.get(0)?, starred_until: r.get(1)? })
            })
            .optional()
            .ok()
            .flatten()
            .map(|m| Marks {
                pinned_until: m.pinned_until.filter(|t| *t > now),
                starred_until: m.starred_until.filter(|t| *t > now),
            })
            .unwrap_or_default()
    }

    /// Whether `account` may pin in the conversation: anyone in a direct chat; in a group
    /// whose info only admins edit, admins alone.
    pub(super) fn may_pin(&self, conv_id: &str, account: &str) -> Result<bool> {
        let Some(gid) = self.conversation_row(conv_id)?.group_id else { return Ok(true) };
        let admins_only = self.group_row(&gid)?.is_some_and(|g| g.only_admins_edit);
        // Who is an admin comes from the member list admins confirmed end to end
        // (engine/attest.rs), as for an admin's delete for everyone: never from the roles the
        // server lists. With no such list, nobody is.
        Ok(!admins_only || self.is_attested_admin(&gid, account))
    }

    /// Pins a message for everyone in the conversation for `seconds` (one of
    /// [`PIN_DURATIONS`]; 0 until unpinned), or unpins it (`None`).
    pub fn pin_message(&self, id: &str, seconds: Option<i64>) -> Result<Message> {
        let row = self.message_row(id)?.ok_or_else(|| CoreError::not_found("message"))?;
        if let Some(s) = seconds {
            if !PIN_DURATIONS.contains(&s) {
                return Err(CoreError::invalid("unsupported pin duration"));
            }
            if row.deleted || row.system.is_some() || row.kind == "system" {
                return Err(CoreError::invalid("this message cannot be pinned"));
            }
        }
        let conv = self.conversation_row(&row.conversation_id)?;
        let me = self.me()?;
        let allowed = self.check_can_send(&conv).and_then(|_| {
            if self.may_pin(&conv.id, &me)? {
                Ok(())
            } else {
                Err(CoreError::new(ErrorCode::Forbidden, "only group admins can pin messages here"))
            }
        });
        let action = PinAction { target_id: id.to_string(), seconds: seconds.unwrap_or(0), unpin: seconds.is_none() };
        // Never older than what is in place (someone's clock may be ahead of ours): our own
        // pin or unpin would be ignored here and on every other device.
        let last: Option<i64> =
            self.db.borrow().conn.query_row("SELECT pinned_at FROM message_marks WHERE message_id = ?1", [id], |r| r.get::<_, Option<i64>>(0)).optional()?.flatten();
        let now = now_ms().max(last.map_or(0, |t| t.saturating_add(1)));
        let msg_id = new_id();
        match allowed {
            Ok(()) => {
                self.apply_pin(&conv.id, &me, &msg_id, &action, now)?;
                let dm = DataMessage { id: msg_id, sent_at: now, expire_timer: conv.disappearing_seconds, pin: Some(action), ..Default::default() };
                self.enqueue(&Job::Data { conversation_id: conv.id.clone(), data: dm })?;
            }
            // A chat we can no longer write to (we left the group, blocked the contact): an
            // unpin still clears the bar here.
            Err(_) if seconds.is_none() => self.unpin_here(&conv.id, id)?,
            Err(e) => return Err(e),
        }
        self.get_message(id)
    }

    fn unpin_here(&self, conv_id: &str, id: &str) -> Result<()> {
        // The time of the unpin stays (see `apply_pin`).
        self.db.borrow().conn.execute("UPDATE message_marks SET pinned_at = MAX(COALESCE(pinned_at, 0), ?2), pinned_until = NULL WHERE message_id = ?1", params![id, now_ms()])?;
        self.cleanup_marks()?;
        self.emit_message(id, false);
        self.emit_pins_changed(conv_id);
        Ok(())
    }

    /// A pin or unpin from `sender` (someone in the conversation, or we on any device of
    /// ours), sent at `at` (the sender's clock) in the message `msg_id`.
    pub(super) fn apply_pin(&self, conv_id: &str, sender: &str, msg_id: &str, p: &PinAction, at: i64) -> Result<()> {
        // A message that is not here (never arrived, deleted for us) has nothing to pin.
        let Some(target) = self.message_row(&p.target_id)? else { return Ok(()) };
        if target.conversation_id != conv_id || target.deleted || target.kind == "system" || target.system.is_some() {
            return Ok(());
        }
        if !self.may_pin(conv_id, sender)? {
            log::warn!("ignoring a pin from {sender}: only admins pin in this group");
            return Ok(());
        }
        // The last pin or unpin applied to the message: its time, and whether it left the
        // message pinned. An unpin leaves its time behind (`pinned_at` without `pinned_until`).
        let last: Option<(Option<i64>, bool)> = self
            .db
            .borrow()
            .conn
            .query_row("SELECT pinned_at, pinned_until IS NOT NULL FROM message_marks WHERE message_id = ?1", [&p.target_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let current: Option<i64> = last.and_then(|(t, pinned)| t.filter(|_| pinned));
        let unpinned_at: Option<i64> = last.and_then(|(t, pinned)| t.filter(|_| !pinned));
        // Something newer was applied already (pins and unpins may arrive in any order). At
        // the very same time the unpin wins, on every device.
        if current.is_some_and(|t| t > at) || unpinned_at.is_some_and(|t| t >= at) {
            return Ok(());
        }
        if p.unpin {
            // Kept even when nothing is pinned here: the pin it answers may still be on its way.
            self.db.borrow().conn.execute(
                "INSERT INTO message_marks (message_id, conversation_id, pinned_at, pinned_until) VALUES (?1, ?2, ?3, NULL)
                 ON CONFLICT(message_id) DO UPDATE SET pinned_at = ?3, pinned_until = NULL",
                params![p.target_id, conv_id, at],
            )?;
            if current.is_none() {
                return Ok(());
            }
        } else {
            let until = pin_until(at, p.seconds, target.expires_at);
            if until <= now_ms() {
                return Ok(());
            }
            self.db.borrow().conn.execute(
                "INSERT INTO message_marks (message_id, conversation_id, pinned_at, pinned_until) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(message_id) DO UPDATE SET pinned_at = ?3, pinned_until = ?4",
                params![p.target_id, conv_id, at, until],
            )?;
            if current.is_none() {
                // "Ana pinned a message": disappears like the chat's messages, if they do.
                let timer = self.conversation_row(conv_id)?.disappearing_seconds;
                self.insert_system_message_expiring(conv_id, "message_pinned", Some(sender.to_string()), vec![], Some(p.target_id.clone()), Some(msg_id.to_string()), at, timer)?;
            }
        }
        // Over the limit: the oldest pins go.
        let pinned = self.pinned_ids(conv_id)?;
        for old in pinned.iter().skip(MAX_PINS) {
            self.db.borrow().conn.execute("UPDATE message_marks SET pinned_at = NULL, pinned_until = NULL WHERE message_id = ?1", [old])?;
            self.emit_message(old, false);
        }
        self.cleanup_marks()?;
        self.expiry_notify.notify_one();
        self.emit_message(&p.target_id, false);
        self.emit_pins_changed(conv_id);
        Ok(())
    }

    /// Stars a message (until the star is removed), or removes the star; our other devices
    /// follow.
    pub fn star_message(&self, id: &str, starred: bool) -> Result<Message> {
        let row = self.message_row(id)?.ok_or_else(|| CoreError::not_found("message"))?;
        if starred && (row.deleted || row.system.is_some()) {
            return Err(CoreError::invalid("this message cannot be starred"));
        }
        self.set_star(id, &row.conversation_id, starred)?;
        if !self.temporary_mode() {
            let sync = SyncMessage::Starred { sender: row.sender_account_id.clone(), id: id.to_string(), starred };
            self.enqueue(&Job::OwnDevices { content: Content::Sync(sync) })?;
        }
        self.get_message(id)
    }

    fn set_star(&self, id: &str, conv_id: &str, starred: bool) -> Result<()> {
        {
            let db = self.db.borrow();
            if starred {
                db.conn.execute(
                    "INSERT INTO message_marks (message_id, conversation_id, starred_until) VALUES (?1, ?2, ?3)
                     ON CONFLICT(message_id) DO UPDATE SET starred_until = ?3",
                    params![id, conv_id, FOREVER],
                )?;
            } else {
                db.conn.execute("UPDATE message_marks SET starred_until = NULL WHERE message_id = ?1", [id])?;
            }
        }
        self.cleanup_marks()?;
        self.expiry_notify.notify_one();
        self.emit_message(id, false);
        Ok(())
    }

    /// We starred or unstarred a message on another device.
    pub(super) fn apply_star_sync(&self, sender: &str, id: &str, starred: bool) -> Result<()> {
        if !crate::sanitize::is_message_ref(id) {
            return Ok(());
        }
        let Some(row) = self.message_row(id)? else { return Ok(()) };
        if row.sender_account_id != sender || (starred && (row.deleted || row.system.is_some())) {
            return Ok(());
        }
        self.set_star(id, &row.conversation_id, starred)
    }

    /// Ids of the conversation's pinned messages, most recently pinned first.
    fn pinned_ids(&self, conv_id: &str) -> Result<Vec<String>> {
        let db = self.db.borrow();
        let mut st = db.conn.prepare(
            "SELECT k.message_id FROM message_marks k JOIN messages m ON m.id = k.message_id
             WHERE k.conversation_id = ?1 AND k.pinned_until > ?2 AND m.deleted = 0
             ORDER BY k.pinned_at DESC, m.sent_at DESC, m.rowid DESC",
        )?;
        let ids = st.query_map(params![conv_id, now_ms()], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    /// The conversation's pinned messages, most recently pinned first.
    pub fn pinned_messages(&self, conv_id: &str) -> Result<Vec<Message>> {
        self.pinned_ids(conv_id)?.iter().map(|id| self.get_message(id)).collect()
    }

    /// Every starred message, newest first; those of locked chats are left out
    /// (engine/chat_lock.rs).
    pub fn starred_messages(&self) -> Result<Vec<Message>> {
        let ids: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(&format!(
                "SELECT k.message_id FROM message_marks k JOIN messages m ON m.id = k.message_id
                 WHERE k.starred_until > ?1 AND m.deleted = 0 AND NOT {} ORDER BY m.sent_at DESC, m.rowid DESC LIMIT 500",
                super::chat_lock::sql_locked("m.conversation_id")
            ))?;
            let ids = st.query_map([now_ms()], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            ids
        };
        ids.iter().map(|id| self.get_message(id)).collect()
    }

    /// Drops marks of messages that are gone or deleted, and marks that expired.
    pub(super) fn cleanup_marks(&self) -> Result<()> {
        let db = self.db.borrow();
        let now = now_ms();
        // A pin whose time is up: its time stays, like an unpin's, so that an older pin
        // arriving later does not pin the message again (`apply_pin`).
        db.conn.execute("UPDATE message_marks SET pinned_until = NULL WHERE pinned_until <= ?1", [now])?;
        db.conn.execute("UPDATE message_marks SET starred_until = NULL WHERE starred_until <= ?1", [now])?;
        db.conn.execute(
            "DELETE FROM message_marks WHERE (pinned_at IS NULL AND pinned_until IS NULL AND starred_until IS NULL)
               OR message_id NOT IN (SELECT id FROM messages WHERE deleted = 0)",
            [],
        )?;
        Ok(())
    }

    /// Removes the marks of a message that is deleted (or deleted for everyone).
    pub(super) fn drop_marks(&self, id: &str) {
        let conv: Option<(String, Option<i64>)> = self
            .db
            .borrow()
            .conn
            .query_row("SELECT conversation_id, pinned_until FROM message_marks WHERE message_id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .ok()
            .flatten();
        let Some((conv, pinned)) = conv else { return };
        let _ = self.db.borrow().conn.execute("DELETE FROM message_marks WHERE message_id = ?1", [id]);
        if pinned.is_some_and(|t| t > now_ms()) {
            self.emit_pins_changed(&conv);
        }
    }

    /// Expires pins and stars whose time is up; returns when the next one expires.
    pub(super) fn expire_marks(&self) -> Option<i64> {
        let now = now_ms();
        let due: Vec<(String, String, bool)> = self
            .db
            .borrow()
            .conn
            .prepare(
                "SELECT message_id, conversation_id, pinned_until IS NOT NULL AND pinned_until <= ?1 FROM message_marks
                 WHERE pinned_until <= ?1 OR starred_until <= ?1",
            )
            .and_then(|mut st| st.query_map([now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
            .unwrap_or_default();
        if !due.is_empty() {
            if let Err(e) = self.cleanup_marks() {
                log::warn!("expire marks: {e}");
            }
            let mut convs = std::collections::HashSet::new();
            for (id, conv, unpinned) in due {
                self.emit_message(&id, false);
                if unpinned {
                    convs.insert(conv);
                }
            }
            for c in convs {
                self.emit_pins_changed(&c);
            }
        }
        self.db
            .borrow()
            .conn
            .query_row(
                "SELECT MIN(t) FROM (SELECT pinned_until AS t FROM message_marks WHERE pinned_until > ?1
                 UNION ALL SELECT starred_until FROM message_marks WHERE starred_until > ?1)",
                [now],
                |r| r.get(0),
            )
            .unwrap_or(None)
    }

    fn emit_pins_changed(&self, conv_id: &str) {
        self.emit("pins_changed", &serde_json::json!({ "conversation_id": conv_id }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Core, CoreConfig, EventSink};
    use std::sync::Arc;

    struct NoEvents;
    impl EventSink for NoEvents {
        fn emit(&self, _: &str, _: serde_json::Value) {}
    }

    fn core() -> (Core, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: Arc::new(NoEvents),
        })
        .unwrap();
        (core, dir)
    }

    const PEER: &str = "11111111-1111-4111-8111-111111111111";
    const ADMIN: &str = "22222222-2222-4222-8222-222222222222";
    const GROUP: &str = "33333333-3333-4333-8333-333333333333";

    fn mid(n: u32) -> String {
        format!("00000000-0000-4000-8000-{n:012}")
    }

    fn insert_direct(i: &Inner, conv: &str) {
        let db = i.db.borrow();
        db.conn.execute("INSERT INTO contacts (account_id, number, updated_at) VALUES (?1, '1234567812345678', 0)", [PEER]).unwrap();
        db.conn
            .execute("INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES (?1, 'direct', ?2, 0, 0, 1)", params![conv, PEER])
            .unwrap();
    }

    fn insert_group(i: &Inner, conv: &str, admins_only: bool) {
        let db = i.db.borrow();
        let members = format!(r#"[{{"account_id":"{PEER}","role":"member"}},{{"account_id":"{ADMIN}","role":"admin"}}]"#);
        db.conn
            .execute(
                "INSERT INTO groups (group_id, members_json, distribution_id, only_admins_edit) VALUES (?1, ?2, 'd', ?3)",
                params![GROUP, members, admins_only],
            )
            .unwrap();
        db.conn
            .execute("INSERT INTO conversations (id, kind, group_id, created_at, updated_at, accepted) VALUES (?1, 'group', ?2, 0, 0, 1)", params![conv, GROUP])
            .unwrap();
    }

    /// The member list the admins confirmed end to end (engine/attest.rs).
    fn attest(i: &Inner, members: &[(&str, &str)]) {
        let members = members.iter().map(|(a, r)| (a.to_string(), r.to_string())).collect();
        i.db.borrow().kv_set_json(&format!("group_attested:{GROUP}"), &crate::engine::attest::Attested { revision: 1, members, ..Default::default() }).unwrap();
    }

    fn insert_message(i: &Inner, conv: &str, id: &str, sender: &str, sent_at: i64, expires_at: Option<i64>) {
        i.db.borrow()
            .conn
            .execute(
                "INSERT INTO messages (id, conversation_id, sender_account_id, outgoing, kind, body, status, sent_at, received_at, expires_at, expires_in)
                 VALUES (?1, ?2, ?3, 0, 'text', 'hi', 'received', ?4, ?4, ?5, ?6)",
                params![id, conv, sender, sent_at, expires_at, if expires_at.is_some() { 3600 } else { 0 }],
            )
            .unwrap();
    }

    fn pin_dm(target: &str, seconds: i64, unpin: bool, at: i64, n: u32) -> DataMessage {
        DataMessage { id: mid(900 + n), sent_at: at, pin: Some(PinAction { target_id: target.into(), seconds, unpin }), ..Default::default() }
    }

    fn pinned(i: &Inner, conv: &str) -> Vec<String> {
        i.pinned_ids(conv).unwrap()
    }

    fn notices(i: &Inner, conv: &str) -> i64 {
        i.db.borrow()
            .conn
            .query_row("SELECT COUNT(*) FROM messages WHERE conversation_id = ?1 AND system_json LIKE '%message_pinned%'", [conv], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn pin_lengths() {
        assert_eq!(pin_until(1_000, 86_400, None), 1_000 + 86_400_000);
        assert_eq!(pin_until(1_000, 0, None), FOREVER, "until unpinned");
        assert_eq!(pin_until(1_000, 0, Some(5_000)), 5_000, "never outlives a disappearing message");
        assert_eq!(pin_until(1_000, 86_400, Some(5_000)), 5_000);
        assert_eq!(pin_until(i64::MAX - 5, 30 * 86_400, None), FOREVER);
    }

    /// Everyone's pins land on the same bar, whatever order they arrive in; the newest three
    /// (by the sender's clock) stay, and each pin leaves one notice.
    #[tokio::test]
    async fn shared_pins_converge() {
        let (core, _dir) = core();
        core.run(|i| async move {
            insert_direct(&i, "c1");
            let now = now_ms();
            for n in 1..=5 {
                insert_message(&i, "c1", &mid(n), PEER, now - 10_000 + n as i64, None);
            }
            // Pins sent at increasing times, delivered out of order.
            for (n, at) in [(3u32, now - 300), (1, now - 500), (4, now - 200), (2, now - 400), (5, now - 100)] {
                i.apply_data("c1", PEER, 1, pin_dm(&mid(n), 86_400, false, at, n), false)?;
            }
            assert_eq!(pinned(&i, "c1"), [mid(5), mid(4), mid(3)], "the three newest pins, newest first");
            assert_eq!(notices(&i, "c1"), 5, "each pin was announced once");
            // Delivered twice: no second notice.
            i.apply_data("c1", PEER, 1, pin_dm(&mid(5), 86_400, false, now - 100, 5), false)?;
            assert_eq!(notices(&i, "c1"), 5);
            // An unpin older than the pin in place changes nothing; a newer one unpins.
            i.apply_data("c1", PEER, 1, pin_dm(&mid(5), 0, true, now - 150, 20), false)?;
            assert_eq!(pinned(&i, "c1").len(), 3);
            i.apply_data("c1", PEER, 1, pin_dm(&mid(5), 0, true, now - 50, 21), false)?;
            assert_eq!(pinned(&i, "c1"), [mid(4), mid(3)]);
            // Forever, and an expired pin is not applied.
            i.apply_data("c1", PEER, 1, pin_dm(&mid(1), 0, false, now, 22), false)?;
            assert_eq!(i.message_marks(&mid(1)).pinned_until, Some(FOREVER));
            i.apply_data("c1", PEER, 1, pin_dm(&mid(2), 86_400, false, now - 2 * 86_400_000, 23), false)?;
            assert!(i.message_marks(&mid(2)).pinned_until.is_none());
            // Malformed: an unknown duration, a message of another chat.
            i.apply_data("c1", PEER, 1, pin_dm(&mid(2), 60, false, now, 24), false)?;
            assert!(i.message_marks(&mid(2)).pinned_until.is_none());
            insert_direct_other(&i);
            i.apply_data("c1", PEER, 1, pin_dm(&mid(99), 0, false, now, 25), false)?;
            assert!(i.message_marks(&mid(99)).pinned_until.is_none());
            Ok(())
        })
        .await
        .unwrap();
    }

    /// A pin and the unpin that followed it end unpinned in whatever order they arrive, and a
    /// pin from before the last unpin (delivered late, sent again) does not pin again.
    #[tokio::test]
    async fn an_older_pin_does_not_undo_an_unpin() {
        let (core, _dir) = core();
        core.run(|i| async move {
            insert_direct(&i, "c1");
            let now = now_ms();
            for n in 1..=3 {
                insert_message(&i, "c1", &mid(n), PEER, now - 10_000 + n as i64, None);
            }
            let pin = |n: u32, at: i64, k: u32| pin_dm(&mid(n), 0, false, at, k);
            let unpin = |n: u32, at: i64, k: u32| pin_dm(&mid(n), 0, true, at, k);
            // In order: pinned, then unpinned; the same pin delivered again stays unpinned.
            i.apply_data("c1", PEER, 1, pin(1, now - 300, 1), false)?;
            assert_eq!(pinned(&i, "c1"), [mid(1)]);
            i.apply_data("c1", PEER, 1, unpin(1, now - 200, 2), false)?;
            assert!(pinned(&i, "c1").is_empty());
            i.apply_data("c1", PEER, 1, pin(1, now - 300, 1), false)?;
            assert!(pinned(&i, "c1").is_empty(), "a pin from before the unpin, sent again, does not pin again");
            i.apply_data("c1", PEER, 1, pin(1, now - 250, 3), false)?;
            assert!(pinned(&i, "c1").is_empty(), "nor another pin from before the unpin");
            // Reverse order: the unpin arrives first, the pin it answered after it.
            i.apply_data("c1", PEER, 1, unpin(2, now - 200, 4), false)?;
            i.apply_data("c1", PEER, 1, pin(2, now - 300, 5), false)?;
            assert!(pinned(&i, "c1").is_empty(), "pin then unpin, arriving in reverse order, ends unpinned");
            assert!(i.message_marks(&mid(2)).pinned_until.is_none());
            // At the very same time the unpin wins, in both orders.
            i.apply_data("c1", PEER, 1, unpin(3, now - 100, 6), false)?;
            i.apply_data("c1", PEER, 1, pin(3, now - 100, 7), false)?;
            assert!(pinned(&i, "c1").is_empty());
            // A pin newer than the unpin pins; an older unpin arriving after it changes nothing.
            i.apply_data("c1", PEER, 1, pin(2, now - 50, 8), false)?;
            assert_eq!(pinned(&i, "c1"), [mid(2)]);
            i.apply_data("c1", PEER, 1, unpin(2, now - 200, 4), false)?;
            assert_eq!(pinned(&i, "c1"), [mid(2)]);
            // The kept times go with their messages.
            i.delete_message_local(&mid(1))?;
            i.cleanup_marks()?;
            let left: i64 = i.db.borrow().conn.query_row("SELECT COUNT(*) FROM message_marks WHERE message_id = ?1", [mid(1)], |r| r.get(0))?;
            assert_eq!(left, 0);
            Ok(())
        })
        .await
        .unwrap();
    }

    fn insert_direct_other(i: &Inner) {
        i.db.borrow()
            .conn
            .execute("INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES ('c2', 'direct', ?1, 0, 0, 1)", [ADMIN])
            .unwrap();
        insert_message(i, "c2", &mid(99), ADMIN, now_ms(), None);
    }

    /// In a disappearing chat a pin ends with its message.
    #[tokio::test]
    async fn pins_follow_disappearing_messages() {
        let (core, _dir) = core();
        core.run(|i| async move {
            insert_direct(&i, "c1");
            let now = now_ms();
            insert_message(&i, "c1", &mid(1), PEER, now, Some(now + 60_000));
            i.apply_data("c1", PEER, 1, pin_dm(&mid(1), 30 * 86_400, false, now, 1), false)?;
            assert_eq!(i.message_marks(&mid(1)).pinned_until, Some(now + 60_000));
            Ok(())
        })
        .await
        .unwrap();
    }

    /// A group whose info only admins edit: members' pins are ignored, admins' count.
    #[tokio::test]
    async fn only_admins_pin_where_only_admins_edit() {
        let (core, _dir) = core();
        core.run(|i| async move {
            insert_group(&i, "g", true);
            let now = now_ms();
            insert_message(&i, "g", &mid(1), PEER, now, None);
            // No list confirmed by the admins: the roles the server gave (ADMIN is "admin" in
            // the group row) make nobody an admin.
            assert!(!i.may_pin("g", ADMIN)?, "a role that only the server vouches for does not pin");
            i.apply_data("g", ADMIN, 1, pin_dm(&mid(1), 0, false, now, 7), false)?;
            assert!(pinned(&i, "g").is_empty(), "nor does its pin count");
            // The confirmed list says the opposite of the server's: it is the one that counts.
            attest(&i, &[(PEER, "admin"), (ADMIN, "member")]);
            assert!(i.may_pin("g", PEER)? && !i.may_pin("g", ADMIN)?);
            attest(&i, &[(PEER, "member"), (ADMIN, "admin")]);
            i.apply_data("g", PEER, 1, pin_dm(&mid(1), 0, false, now, 1), false)?;
            assert!(pinned(&i, "g").is_empty(), "a member's pin is ignored");
            assert!(!i.may_pin("g", PEER)?);
            i.apply_data("g", ADMIN, 1, pin_dm(&mid(1), 0, false, now, 2), false)?;
            assert_eq!(pinned(&i, "g"), [mid(1)]);
            // A member's unpin is ignored too.
            i.apply_data("g", PEER, 1, pin_dm(&mid(1), 0, true, now + 1, 3), false)?;
            assert_eq!(pinned(&i, "g"), [mid(1)]);
            // Everyone pins once the setting is off.
            i.db.borrow().conn.execute("UPDATE groups SET only_admins_edit = 0", [])?;
            assert!(i.may_pin("g", PEER)?);
            Ok(())
        })
        .await
        .unwrap();
    }

    /// Stars and "delete for me" from our other devices.
    #[tokio::test]
    async fn stars_and_deletes_follow_our_devices() {
        let (core, _dir) = core();
        core.run(|i| async move {
            insert_direct(&i, "c1");
            let now = now_ms();
            for n in 1..=4 {
                insert_message(&i, "c1", &mid(n), PEER, now - 1_000 + n as i64, None);
            }
            i.apply_star_sync(PEER, &mid(1), true)?;
            assert_eq!(i.message_marks(&mid(1)).starred_until, Some(FOREVER), "a star stays until removed");
            i.apply_star_sync(ADMIN, &mid(2), true)?;
            assert!(i.message_marks(&mid(2)).starred_until.is_none(), "wrong sender: not the same message");
            i.apply_star_sync(PEER, &mid(1), false)?;
            assert!(i.message_marks(&mid(1)).starred_until.is_none());

            i.apply_deleted_for_me_sync(&[(PEER.to_string(), mid(1)), (ADMIN.to_string(), mid(2))])?;
            assert!(i.message_row(&mid(1))?.is_none());
            assert!(i.message_row(&mid(2))?.is_some(), "wrong sender: kept");
            i.apply_deleted_for_me_sync(&[(PEER.to_string(), "../x".to_string()), (PEER.to_string(), mid(2))])?;
            assert!(i.message_row(&mid(2))?.is_some(), "a malformed sync is dropped whole");

            // Cleared up to a moment: what came after stays, and so does the chat.
            i.apply_cleared_for_me_sync(Some(PEER), None, now - 1_000 + 3, true)?;
            assert!(i.message_row(&mid(3))?.is_none());
            assert!(i.message_row(&mid(4))?.is_some());
            assert!(i.conversation_row("c1").is_ok());
            i.apply_cleared_for_me_sync(Some(PEER), None, now, true)?;
            assert!(i.conversation_row("c1").is_err(), "nothing left: the chat goes too");
            Ok(())
        })
        .await
        .unwrap();
    }

    /// Apps from before shared pins drop a pin (no body); the new sync messages are new
    /// variants, which such apps cannot decode and drop.
    #[test]
    fn wire_stays_compatible() {
        #[derive(serde::Deserialize)]
        struct OldDataMessage {
            body: Option<String>,
            #[serde(default)]
            attachments: Vec<serde_json::Value>,
        }
        let dm = pin_dm(&mid(1), 0, false, 5, 1);
        let json = serde_json::to_string(&Content::Data(dm)).unwrap();
        let old: serde_json::Value = serde_json::from_str(&json).unwrap();
        let old: OldDataMessage = serde_json::from_value(old).unwrap();
        assert!(old.body.is_none() && old.attachments.is_empty());
        let plain = serde_json::to_string(&DataMessage { id: mid(2), body: Some("hi".into()), sent_at: 1, ..Default::default() }).unwrap();
        assert!(!plain.contains("pin"), "{plain}");
        for sync in [
            SyncMessage::Starred { sender: PEER.into(), id: mid(1), starred: true },
            SyncMessage::DeletedForMe { entries: vec![(PEER.into(), mid(1))] },
            SyncMessage::ClearedForMe { peer: Some(PEER.into()), group_id: None, before: 9, remove: false },
        ] {
            let json = serde_json::to_string(&Content::Sync(sync)).unwrap();
            assert!(serde_json::from_str::<Content>(&json).is_ok(), "{json}");
        }
    }
}
