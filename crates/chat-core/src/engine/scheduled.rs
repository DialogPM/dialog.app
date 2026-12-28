//! Scheduled messages ("send later").
//!
//! End-to-end encryption means the server cannot send a message for us: a scheduled message is
//! kept on the device that scheduled it, in the encrypted database (its attachments as our own
//! encrypted media files, under the id the message will have), and sent from there by
//! `scheduled_loop` at its time while the app runs. One that came due while the app was closed
//! goes at the next start; the message then carries the actual send time, and the chat's
//! disappearing timer as it is at that moment. The list is not synced to our other devices.
//!
//! A scheduled message that cannot go when due (the contact is blocked, we left the group...)
//! stays in the list with the reason in `error`: changing its time, sending it now or
//! deleting it is up to the user.

use std::rc::Rc;
use std::time::Duration;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::Inner;
use crate::error::{CoreError, Result};
use crate::model::*;
use crate::util::{new_id, now_ms};

/// Farthest a message can be scheduled ahead.
pub const MAX_AHEAD_MS: i64 = 366 * 24 * 3600 * 1000;
/// Most scheduled messages per conversation.
pub const MAX_PER_CONVERSATION: i64 = 100;
/// A time a little in the past (a slow dialog, clocks) is taken as "now".
const PAST_GRACE_MS: i64 = 5 * 60 * 1000;

/// What is kept of the request until it is sent (the attachments are stored apart).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Payload {
    text: Option<String>,
    #[serde(default)]
    mentions: Vec<Mention>,
    /// The words that mention everyone (engine/everyone.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    everyone: Option<EveryoneMention>,
    reply_to: Option<String>,
    location: Option<Location>,
    #[serde(default)]
    contact_ids: Vec<String>,
    #[serde(default)]
    view_once: bool,
    visible_for: Option<i64>,
    session_id: Option<String>,
    /// "I want to talk to a human" (engine/assistant), as asked when it was scheduled.
    #[serde(default)]
    wants_human: bool,
    /// Send without sound.
    #[serde(default)]
    silent: bool,
}

struct Row {
    id: String,
    conversation_id: String,
    send_at: i64,
    payload: Payload,
    attachments: Vec<StoredAttachment>,
    error: Option<String>,
    created_at: i64,
}

const COLUMNS: &str = "id, conversation_id, send_at, payload_json, attachments_json, error, created_at";

fn row_from(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let payload: String = r.get(3)?;
    let attachments: String = r.get(4)?;
    Ok(Row {
        id: r.get(0)?,
        conversation_id: r.get(1)?,
        send_at: r.get(2)?,
        payload: serde_json::from_str(&payload).unwrap_or_default(),
        attachments: serde_json::from_str(&attachments).unwrap_or_default(),
        error: r.get(5)?,
        created_at: r.get(6)?,
    })
}

/// Checks a requested send time against `now`; a time just past is taken as now.
pub fn check_send_at(send_at: i64, now: i64) -> Result<i64> {
    if send_at < now - PAST_GRACE_MS {
        return Err(CoreError::invalid("the scheduled time has passed"));
    }
    if send_at > now + MAX_AHEAD_MS {
        return Err(CoreError::invalid("a message can be scheduled up to a year ahead"));
    }
    Ok(send_at.max(now))
}

impl Inner {
    fn scheduled_row(&self, id: &str) -> Result<Row> {
        self.db
            .borrow()
            .conn
            .query_row(&format!("SELECT {COLUMNS} FROM scheduled_messages WHERE id = ?1"), [id], row_from)
            .optional()?
            .ok_or_else(|| CoreError::not_found("scheduled message not found"))
    }

    fn scheduled_model(&self, r: &Row) -> ScheduledMessage {
        ScheduledMessage {
            id: r.id.clone(),
            conversation_id: r.conversation_id.clone(),
            send_at: r.send_at,
            text: r.payload.text.clone(),
            mentions: r.payload.mentions.clone(),
            everyone: r.payload.everyone.clone(),
            reply_to: r.payload.reply_to.clone(),
            attachments: r
                .attachments
                .iter()
                .map(|a| ScheduledAttachment { kind: a.kind.clone(), file_name: a.file_name.clone(), mime: a.mime.clone(), size: a.size })
                .collect(),
            has_location: r.payload.location.is_some(),
            contacts: r.payload.contact_ids.len() as i64,
            view_once: r.payload.view_once,
            silent: r.payload.silent,
            error: r.error.clone(),
            created_at: r.created_at,
        }
    }

    /// The number of messages scheduled in a conversation (shown on its bar).
    pub fn scheduled_count(&self, conv_id: &str) -> i64 {
        self.db
            .borrow()
            .conn
            .query_row("SELECT COUNT(*) FROM scheduled_messages WHERE conversation_id = ?1", [conv_id], |r| r.get(0))
            .unwrap_or(0)
    }

    /// Schedules a message to be sent from this device at `send_at` (ms). Checked now as if it
    /// were sent, and again when it goes.
    pub async fn schedule_message(&self, req: SendMessageRequest, send_at: i64) -> Result<ScheduledMessage> {
        let conv = self.conversation_row(&req.conversation_id)?;
        self.check_can_send(&conv)?;
        let send_at = check_send_at(send_at, now_ms())?;
        if self.scheduled_count(&conv.id) >= MAX_PER_CONVERSATION {
            return Err(CoreError::invalid("too many scheduled messages in this chat"));
        }
        let kinds: Vec<String> = req.attachments.iter().map(|a| a.kind.clone()).collect();
        let (text, mentions, _contacts, visible_for) = self.check_send_request(&conv, &req, &kinds)?;
        if let Some(r) = &req.reply_to {
            if self.message_row(r)?.filter(|m| m.conversation_id == conv.id).is_none() {
                return Err(CoreError::invalid("quoted message not found"));
            }
        }
        // Whether it still alerts everyone is up to the recipients when it goes.
        let everyone = super::everyone::sanitize_everyone(text.as_deref(), req.everyone.as_ref(), &mentions).filter(|_| !req.view_once);
        if everyone.is_some() && !self.may_mention_everyone(&conv, &self.me()?) {
            return Err(CoreError::new(crate::error::ErrorCode::Forbidden, "only group admins can mention everyone"));
        }
        let id = new_id();
        let mut attachments = Vec::new();
        for (i, a) in req.attachments.into_iter().enumerate() {
            match self.prepare_outgoing_attachment(&id, i, a).await {
                Ok(a) => attachments.push(a),
                Err(e) => {
                    self.remove_attachment_files(&id, &attachments);
                    return Err(e);
                }
            }
        }
        super::attachments::limit_thumbnails(&mut attachments, req.view_once);
        let payload = Payload {
            text,
            mentions,
            everyone,
            reply_to: req.reply_to,
            location: req.location,
            contact_ids: req.contact_ids,
            view_once: req.view_once,
            visible_for: (visible_for != 0).then_some(visible_for),
            session_id: req.session_id,
            wants_human: req.wants_human,
            silent: req.silent,
        };
        self.db.borrow().conn.execute(
            "INSERT INTO scheduled_messages (id, conversation_id, send_at, payload_json, attachments_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, conv.id, send_at, serde_json::to_string(&payload)?, serde_json::to_string(&attachments)?, now_ms()],
        )?;
        self.scheduled_changed(&conv.id);
        Ok(self.scheduled_model(&self.scheduled_row(&id)?))
    }

    /// The conversation's scheduled messages, soonest first.
    pub fn list_scheduled_messages(&self, conv_id: &str) -> Result<Vec<ScheduledMessage>> {
        let rows: Vec<Row> = {
            let db = self.db.borrow();
            let mut st = db
                .conn
                .prepare(&format!("SELECT {COLUMNS} FROM scheduled_messages WHERE conversation_id = ?1 ORDER BY send_at, created_at"))?;
            let rows = st.query_map([conv_id], row_from)?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        Ok(rows.iter().map(|r| self.scheduled_model(r)).collect())
    }

    /// Changes the time and/or the text of a scheduled message (a failed one is tried again at
    /// its new time).
    pub fn update_scheduled_message(&self, id: &str, send_at: Option<i64>, text: Option<String>) -> Result<ScheduledMessage> {
        let row = self.scheduled_row(id)?;
        let send_at = match send_at {
            Some(t) => check_send_at(t, now_ms())?,
            None => row.send_at,
        };
        let mut payload = row.payload.clone();
        if let Some(t) = text {
            let t = t.trim().to_string();
            if t.chars().count() > super::messages::MAX_TEXT {
                return Err(CoreError::invalid("message is too long"));
            }
            if t.is_empty() && row.attachments.is_empty() && payload.location.is_none() && payload.contact_ids.is_empty() {
                return Err(CoreError::invalid("empty message"));
            }
            if payload.view_once && row.attachments.is_empty() && t.is_empty() {
                return Err(CoreError::invalid("a view-once text is text alone"));
            }
            if payload.text.as_deref() != Some(t.as_str()) {
                // The mentions are ranges of the old text: those whose words are still in the
                // new text move to where they are now, the others go.
                let old = payload.text.clone().unwrap_or_default();
                payload.mentions = moved_mentions(&old, &t, &payload.mentions);
                payload.everyone = payload.everyone.and_then(|e| moved_everyone(&old, &t, &e, &payload.mentions));
                payload.text = (!t.is_empty()).then_some(t);
            }
        }
        self.db.borrow().conn.execute(
            "UPDATE scheduled_messages SET send_at = ?2, payload_json = ?3, error = NULL WHERE id = ?1",
            params![id, send_at, serde_json::to_string(&payload)?],
        )?;
        self.scheduled_changed(&row.conversation_id);
        Ok(self.scheduled_model(&self.scheduled_row(id)?))
    }

    /// Deletes a scheduled message and its stored attachments.
    pub fn delete_scheduled_message(&self, id: &str) -> Result<()> {
        let row = self.scheduled_row(id)?;
        // Already a message under this id (it was sent, and the app stopped before the row
        // went, see `fire_scheduled`): the files are that message's.
        if self.message_row(id)?.is_none() {
            self.remove_attachment_files(&row.id, &row.attachments);
        }
        self.db.borrow().conn.execute("DELETE FROM scheduled_messages WHERE id = ?1", [id])?;
        self.scheduled_changed(&row.conversation_id);
        Ok(())
    }

    /// Drops the scheduled messages of a conversation that is being deleted.
    pub(super) fn drop_scheduled_for(&self, conv_id: &str) {
        let ids: Vec<String> = self
            .db
            .borrow()
            .conn
            .prepare("SELECT id FROM scheduled_messages WHERE conversation_id = ?1")
            .and_then(|mut st| st.query_map([conv_id], |r| r.get(0))?.collect())
            .unwrap_or_default();
        for id in ids {
            if let Err(e) = self.delete_scheduled_message(&id) {
                log::warn!("scheduled {id}: {e}");
            }
        }
    }

    /// Sends a scheduled message now.
    pub async fn send_scheduled_now(self: &Rc<Self>, id: &str) -> Result<Message> {
        let row = self.scheduled_row(id)?;
        match self.fire_scheduled(row).await {
            Ok(m) => Ok(m),
            Err(e) => {
                self.scheduled_failed(id, &e);
                Err(e)
            }
        }
    }

    /// Turns a scheduled message into a real one (queued in the outbox like any other), sent
    /// now: the time, and the chat's disappearing timer, are those of this moment.
    async fn fire_scheduled(self: &Rc<Self>, row: Row) -> Result<Message> {
        // Sent already: the app stopped between the message being stored and this row being
        // removed. The message exists under this id with these files; only the row goes (a
        // second send would be ignored, and treating it as a failure would leave a row whose
        // deletion removes the sent message's files).
        if let Some(sent) = self.message_row(&row.id)? {
            self.db.borrow().conn.execute("DELETE FROM scheduled_messages WHERE id = ?1", [&row.id])?;
            self.scheduled_changed(&row.conversation_id);
            return self.message_model(&sent);
        }
        // The files were stored when the message was scheduled; as message media their
        // retention period (engine/retention.rs, counted from the file's time too) starts now.
        #[cfg(not(target_arch = "wasm32"))]
        for path in row.attachments.iter().filter_map(|a| a.local_path.as_deref()) {
            if self.is_own_media(std::path::Path::new(path)) {
                if let Err(e) = crate::platform::fs::File::options().write(true).open(path).and_then(|f| f.set_modified(crate::platform::time::now())) {
                    log::warn!("scheduled {}: cannot refresh the time of its file: {e}", row.id);
                }
            }
        }
        let p = row.payload;
        // The quoted message may be gone meanwhile (deleted, disappeared): send without it.
        let reply_to = match p.reply_to {
            Some(r) if self.message_row(&r)?.is_some_and(|m| m.conversation_id == row.conversation_id && !m.deleted) => Some(r),
            _ => None,
        };
        let req = SendMessageRequest {
            conversation_id: row.conversation_id.clone(),
            text: p.text,
            mentions: p.mentions,
            everyone: p.everyone,
            reply_to,
            attachments: vec![],
            location: p.location,
            contact_ids: p.contact_ids,
            view_once: p.view_once,
            visible_for: p.visible_for,
            wants_human: p.wants_human,
            silent: p.silent,
            // Sessions change meanwhile: a session that is no longer there goes to the current.
            session_id: p
                .session_id
                .filter(|s| self.own_session(&row.conversation_id, s).is_some() || self.is_peer_session(&row.conversation_id, s)),
        };
        let m = self.send_message_as(req, row.id.clone(), Some(row.attachments)).await?;
        // The files now belong to the message.
        self.db.borrow().conn.execute("DELETE FROM scheduled_messages WHERE id = ?1", [&row.id])?;
        self.scheduled_changed(&row.conversation_id);
        Ok(m)
    }

    fn scheduled_failed(&self, id: &str, e: &CoreError) {
        log::warn!("scheduled message {id} could not be sent: {e}");
        let conv: Option<String> = self
            .db
            .borrow()
            .conn
            .query_row("SELECT conversation_id FROM scheduled_messages WHERE id = ?1", [id], |r| r.get(0))
            .optional()
            .unwrap_or(None);
        if let Err(err) = self.db.borrow().conn.execute("UPDATE scheduled_messages SET error = ?2 WHERE id = ?1", params![id, e.to_string()]) {
            log::warn!("scheduled {id}: {err}");
        }
        if let Some(c) = conv {
            self.scheduled_changed(&c);
        }
    }

    fn scheduled_changed(&self, conv_id: &str) {
        self.emit("scheduled_changed", &serde_json::json!({ "conversation_id": conv_id, "count": self.scheduled_count(conv_id) }));
        self.emit_conversation(conv_id);
        self.scheduled_notify.notify_one();
    }

    /// Sends the scheduled messages when due; those due while the app was closed go at start.
    pub(super) async fn scheduled_loop(self: Rc<Self>) {
        loop {
            let now = now_ms();
            let due: Vec<Row> = self
                .db
                .borrow()
                .conn
                .prepare(&format!(
                    "SELECT {COLUMNS} FROM scheduled_messages WHERE send_at <= ?1 AND error IS NULL ORDER BY send_at, created_at LIMIT 20"
                ))
                .and_then(|mut st| st.query_map([now], row_from)?.collect())
                .unwrap_or_default();
            for row in due {
                let id = row.id.clone();
                if let Err(e) = self.fire_scheduled(row).await {
                    self.scheduled_failed(&id, &e);
                }
            }
            let next: Option<i64> = self
                .db
                .borrow()
                .conn
                .query_row("SELECT MIN(send_at) FROM scheduled_messages WHERE error IS NULL", [], |r| r.get(0))
                .unwrap_or(None);
            // Woken at least every minute: a clock that jumped (sleep, a changed time zone)
            // does not delay a message by long.
            let wait = next.map(|t| (t - now_ms()).clamp(50, 60_000)).unwrap_or(60_000);
            tokio::select! {
                _ = crate::platform::rt::sleep(Duration::from_millis(wait as u64)) => {}
                _ = self.scheduled_notify.notified() => {}
            }
        }
    }
}

/// The mentions of a scheduled message after its text changed from `old` to `new`: each mention
/// whose words (the "@name" it covered) still occur in the new text is kept, at its new place;
/// the others are dropped. Mentions are taken in order, each one after the previous, so two
/// mentions of the same name stay two. Ranges are in UTF-16 units, like everywhere else.
fn moved_mentions(old: &str, new: &str, mentions: &[Mention]) -> Vec<Mention> {
    let old16: Vec<u16> = old.encode_utf16().collect();
    let new16: Vec<u16> = new.encode_utf16().collect();
    let mut sorted: Vec<&Mention> = mentions.iter().collect();
    sorted.sort_by_key(|m| m.start);
    let mut out = Vec::new();
    let mut from = 0usize;
    for m in sorted {
        let (start, end) = (m.start as usize, m.start as usize + m.length as usize);
        if m.length == 0 || end > old16.len() {
            continue;
        }
        let word = &old16[start..end];
        let found = (from..=new16.len().saturating_sub(word.len())).find(|&i| new16.len() >= word.len() && new16[i..i + word.len()] == *word);
        if let Some(at) = found {
            out.push(Mention { account_id: m.account_id.clone(), start: at as u32, length: m.length });
            from = at + word.len();
        }
    }
    super::messages::sanitize_mentions(Some(new), &out)
}

/// The words that mention everyone after the text changed: where they are now, if still there.
fn moved_everyone(old: &str, new: &str, e: &EveryoneMention, mentions: &[Mention]) -> Option<EveryoneMention> {
    let old16: Vec<u16> = old.encode_utf16().collect();
    let new16: Vec<u16> = new.encode_utf16().collect();
    let word = old16.get(e.start as usize..e.start.checked_add(e.length)? as usize).filter(|w| !w.is_empty())?;
    let start = new16.windows(word.len()).position(|w| w == word)?;
    super::everyone::sanitize_everyone(Some(new), Some(&EveryoneMention { start: start as u32, length: e.length }), mentions)
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "11111111-1111-4111-8111-111111111111";
    const B: &str = "22222222-2222-4222-8222-222222222222";

    fn at(text: &str, word: &str, account: &str, nth: usize) -> Mention {
        let byte = text.match_indices(word).nth(nth).unwrap().0;
        Mention { account_id: account.into(), start: text[..byte].encode_utf16().count() as u32, length: word.encode_utf16().count() as u32 }
    }

    #[test]
    fn mentions_follow_an_edited_text() {
        let old = "hi @Ana and @Bob, see you";
        let mentions = vec![at(old, "@Ana", A, 0), at(old, "@Bob", B, 0)];
        // Text added in front (with an emoji: two UTF-16 units): both move.
        let new = "😀 well, hi @Ana and @Bob, see you tomorrow";
        let m = moved_mentions(old, new, &mentions);
        assert_eq!(m.len(), 2);
        assert_eq!((m[0].account_id.as_str(), m[0].start, m[0].length), (A, at(new, "@Ana", A, 0).start, 4));
        assert_eq!((m[1].account_id.as_str(), m[1].start), (B, at(new, "@Bob", B, 0).start));
        // One name removed: only the other stays.
        let m = moved_mentions(old, "hi @Bob, see you", &mentions);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].account_id.as_str(), m[0].start), (B, 3));
        // Nothing of them left: none.
        assert!(moved_mentions(old, "see you", &mentions).is_empty());
        assert!(moved_mentions(old, "", &mentions).is_empty());
        // The same name twice stays two mentions, in order; one of them removed leaves one.
        let old = "@Ana @Ana";
        let twice = vec![at(old, "@Ana", A, 0), at(old, "@Ana", A, 1)];
        let m = moved_mentions(old, "x @Ana y @Ana", &twice);
        assert_eq!(m.iter().map(|m| m.start).collect::<Vec<_>>(), [2, 9]);
        assert_eq!(moved_mentions(old, "only @Ana", &twice).len(), 1);
        // A range outside the old text is dropped, not a panic.
        let bad = vec![Mention { account_id: A.into(), start: 50, length: 4 }];
        assert!(moved_mentions("short", "short text", &bad).is_empty());
    }

    /// The app stopped after the scheduled message became a message and before its row was
    /// removed: at the next start the row goes, the message and its file stay, nothing is sent
    /// twice.
    #[tokio::test]
    async fn a_row_left_behind_by_a_sent_message_only_goes() {
        use crate::engine::{Core, CoreConfig, EventSink};
        struct NoEvents;
        impl EventSink for NoEvents {
            fn emit(&self, _: &str, _: serde_json::Value) {}
        }
        let dir = tempfile::tempdir().unwrap();
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: std::sync::Arc::new(NoEvents),
        })
        .unwrap();
        let file = dir.path().join("media").join("s1-0.txt");
        crate::platform::fs::write(&file, b"x").unwrap();
        let path = file.to_string_lossy().into_owned();
        const ID: &str = "00000000-0000-4000-8000-000000000001";
        const ID2: &str = "00000000-0000-4000-8000-000000000002";
        core.run(move |i| async move {
            let atts = serde_json::json!([{ "id": format!("{ID}-0"), "mime": "text/plain", "file_name": "a.txt", "size": 1, "width": null, "height": null,
                "duration_ms": null, "waveform": null, "thumbnail": null, "local_path": path, "download_state": "done", "cdn_id": null, "key": null, "digest": null }])
            .to_string();
            {
                let db = i.db.borrow();
                db.conn.execute("INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES ('c', 'direct', ?1, 0, 0, 1)", [A])?;
                db.conn.execute(
                    "INSERT INTO messages (id, conversation_id, sender_account_id, outgoing, kind, body, attachments_json, status, sent_at, received_at)
                     VALUES (?1, 'c', 'me', 1, 'file', 'sent already', ?2, 'sent', 5, 5)",
                    params![ID, atts],
                )?;
                for id in [ID, ID2] {
                    db.conn.execute(
                        "INSERT INTO scheduled_messages (id, conversation_id, send_at, payload_json, attachments_json, created_at) VALUES (?1, 'c', 1, ?2, ?3, 0)",
                        params![id, r#"{"text":"sent already"}"#, if id == ID { atts.as_str() } else { "[]" }],
                    )?;
                }
            }
            // Fired again: the message that is there comes back, the row goes.
            let m = i.send_scheduled_now(ID).await?;
            assert_eq!((m.id.as_str(), m.text.as_deref()), (ID, Some("sent already")));
            assert_eq!(i.scheduled_count("c"), 1);
            let rows: i64 = i.db.borrow().conn.query_row("SELECT COUNT(*) FROM messages WHERE id = ?1", [ID], |r| r.get(0))?;
            assert_eq!(rows, 1);
            let queued: i64 = i.db.borrow().conn.query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))?;
            assert_eq!(queued, 0, "nothing is sent a second time");
            // Deleted by the user instead: the row goes, the sent message keeps its file.
            i.db.borrow().conn.execute(
                "INSERT INTO scheduled_messages (id, conversation_id, send_at, payload_json, attachments_json, created_at) VALUES (?1, 'c', 1, '{}', ?2, 0)",
                params![ID, atts],
            )?;
            i.delete_scheduled_message(ID)?;
            Ok(())
        })
        .await
        .unwrap();
        assert!(file.exists(), "the file of the message that was sent is kept");
    }

    #[test]
    fn wants_human_is_kept() {
        let p = Payload { text: Some("help".into()), wants_human: true, ..Default::default() };
        let back: Payload = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert!(back.wants_human);
        // Rows from before the field.
        let old: Payload = serde_json::from_str(r#"{"text":"x"}"#).unwrap();
        assert!(!old.wants_human);
    }

    #[tokio::test]
    async fn sent_without_sound() {
        use crate::engine::backup::test_support::{add_chat, core, sign_in, uuid};
        const PEER: &str = "11111111-1111-4111-8111-111111111111";
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = core(dir.path());
        core.run(move |i| async move {
            sign_in(&i)?;
            add_chat(&i, PEER, "d")?;
            let req = |silent: bool| -> SendMessageRequest {
                let mut v = serde_json::json!({ "conversation_id": "d", "text": "hi" });
                if silent {
                    v["silent"] = true.into();
                }
                serde_json::from_value(v).unwrap()
            };
            // Now: kept on the message and carried inside its encrypted content.
            let m = i.send_message(req(true)).await?;
            assert!(m.silent);
            assert!(i.build_data_message(&m.id).await?.unwrap().1.silent);
            let plain = i.send_message(req(false)).await?;
            assert!(!plain.silent && !i.build_data_message(&plain.id).await?.unwrap().1.silent);
            // Later: the scheduled message keeps the choice until it goes.
            let s = i.schedule_message(req(true), now_ms() + 3_600_000).await?;
            assert!(s.silent && i.list_scheduled_messages("d")?[0].silent);
            assert!(i.send_scheduled_now(&s.id).await?.silent);
            // Forwarded, a poll.
            i.forward_messages_as(&[plain.id.clone()], &["d".into()], true)?;
            let forwarded = i.get_messages("d", None, None)?;
            assert_eq!(forwarded.iter().filter(|m| m.forwarded && m.silent).count(), 1);
            let poll: PollSendRequest = serde_json::from_value(serde_json::json!({ "conversation_id": "d", "question": "q", "options": ["a", "b"], "silent": true })).unwrap();
            assert!(i.poll_send(poll).await?.silent);

            // Received: the app is told with the message itself.
            let dm = |n: u32, silent: bool| crate::content::DataMessage { id: uuid(n), body: Some("yo".into()), silent, sent_at: now_ms(), ..Default::default() };
            i.apply_data("d", PEER, 1, dm(1, true), false)?;
            i.apply_data("d", PEER, 1, dm(2, false), false)?;
            assert!(i.get_message(&uuid(1))?.silent && !i.get_message(&uuid(2))?.silent);
            assert_eq!(i.get_conversation("d")?.unread_count, 2, "unread like any other");
            let shown = events.named("message");
            let of = |n: u32| shown.iter().find(|e| e["message"]["id"] == uuid(n).as_str()).unwrap_or_else(|| panic!("{shown:?}")).clone();
            assert_eq!((of(1)["message"]["silent"].clone(), of(2)["message"]["silent"].clone()), (true.into(), false.into()));
            Ok(())
        })
        .await
        .unwrap();
        // Rows and messages from before it.
        assert!(!serde_json::from_str::<Payload>(r#"{"text":"x"}"#).unwrap().silent);
        let plain = serde_json::to_string(&crate::content::DataMessage { id: "m".into(), sent_at: 1, ..Default::default() }).unwrap();
        assert!(!plain.contains("silent"), "{plain}");
        core.shutdown().await;
    }

    #[test]
    fn send_times() {
        let now = 1_000_000_000_000;
        assert_eq!(check_send_at(now + 3_600_000, now).unwrap(), now + 3_600_000);
        // Just past (a dialog left open): now.
        assert_eq!(check_send_at(now - 60_000, now).unwrap(), now);
        assert!(check_send_at(now - PAST_GRACE_MS - 1, now).is_err());
        assert!(check_send_at(now + MAX_AHEAD_MS + 1, now).is_err());
        assert_eq!(check_send_at(now + MAX_AHEAD_MS, now).unwrap(), now + MAX_AHEAD_MS);
    }

    #[test]
    fn payload_roundtrip_and_old_rows() {
        let p = Payload { text: Some("hi".into()), view_once: false, visible_for: None, ..Default::default() };
        let back: Payload = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.text.as_deref(), Some("hi"));
        // Missing fields default.
        let empty: Payload = serde_json::from_str("{}").unwrap();
        assert!(empty.text.is_none() && empty.contact_ids.is_empty());
    }
}
