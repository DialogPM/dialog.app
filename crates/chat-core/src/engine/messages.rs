//! Local message storage and user-facing message operations.

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use rusqlite::{params, OptionalExtension, Row};

use super::send::Job;
use super::Inner;
use crate::content::{Content, DataMessage, EditAction, ReactionAction, ReceiptKind, SyncMessage};
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::*;
use crate::util::{new_id, now_ms};

const EDIT_WINDOW_MS: i64 = 24 * 3600 * 1000;
const DELETE_WINDOW_MS: i64 = 2 * 24 * 3600 * 1000;
/// Longest message text, in characters (also enforced on received messages and edits).
pub const MAX_TEXT: usize = 65536;
/// Most attachments in one message (received extras are dropped).
pub const MAX_ATTACHMENTS: usize = 32;
pub const MAX_SHARED_CONTACTS: usize = 50;

pub struct NewMessage {
    pub id: String,
    pub conversation_id: String,
    pub sender_account_id: String,
    pub sender_device: u32,
    pub outgoing: bool,
    pub body: Option<String>,
    pub attachments: Vec<StoredAttachment>,
    pub location: Option<Location>,
    pub contacts: Vec<SharedContact>,
    pub mentions: Vec<Mention>,
    pub reply_to_id: Option<String>,
    pub forwarded: bool,
    pub status: String,
    pub sent_at: i64,
    pub received_at: i64,
    pub expires_in: i64,
    pub expires_at: Option<i64>,
    pub system: Option<StoredSystemEvent>,
    /// "reply" | "notice": written by a virtual assistant (engine/assistant).
    pub assistant: Option<String>,
    pub wants_human: bool,
    /// Our assistant's replies only (local, never sent).
    pub assistant_meta: Option<AssistantMeta>,
    /// The session the message belongs to (engine/sessions.rs).
    pub session_id: Option<String>,
}

/// A raw row of the messages table.
#[derive(Debug, Clone)]
pub struct MessageRow {
    pub id: String,
    pub conversation_id: String,
    pub sender_account_id: String,
    pub outgoing: bool,
    pub kind: String,
    pub body: Option<String>,
    pub attachments: Vec<StoredAttachment>,
    pub location: Option<Location>,
    pub contacts: Vec<SharedContact>,
    pub mentions: Vec<Mention>,
    /// The words that mention everyone (engine/everyone.rs), and whether they get through a mute.
    pub everyone: Option<EveryoneMention>,
    pub everyone_alert: bool,
    pub reply_to_id: Option<String>,
    pub forwarded: bool,
    pub status: String,
    pub sent_at: i64,
    pub received_at: i64,
    pub edited_at: Option<i64>,
    pub deleted: bool,
    pub expires_in: i64,
    pub expires_at: Option<i64>,
    pub system: Option<StoredSystemEvent>,
    /// View-once state (engine/view_once.rs): 0 = normal message.
    pub view_once: i64,
    /// Why an outgoing message is pending or failed ("no_devices", "account_gone").
    pub status_reason: Option<String>,
    /// "reply" | "notice": written by a virtual assistant (engine/assistant).
    pub assistant: Option<String>,
    pub wants_human: bool,
    pub assistant_meta: Option<AssistantMeta>,
    /// The session the message belongs to (engine/sessions.rs).
    pub session_id: Option<String>,
    /// Deleted for everyone by this group admin (not its author).
    pub deleted_by: Option<String>,
    /// View-once only: seconds it stays visible once opened (0: until closed).
    pub visible_for: i64,
    /// Sent without sound.
    pub silent: bool,
    /// Came or went over a link between the phones (engine/nearby.rs).
    pub nearby: bool,
}

impl MessageRow {
    /// A disappearing message (its timer may not have started yet: received, still unread),
    /// or view-once media. Such messages are never backed up to the vault.
    pub fn is_disappearing(&self) -> bool {
        self.expires_at.is_some() || self.expires_in > 0 || self.view_once != 0
    }
}

pub const MESSAGE_COLUMNS: &str = "id, conversation_id, sender_account_id, outgoing, kind, body, attachments_json, \
    location_json, reply_to_id, forwarded, status, sent_at, received_at, edited_at, deleted, expires_in, expires_at, system_json, contacts_json, mentions_json, view_once, status_reason, \
    assistant, wants_human, assistant_meta, session_id, deleted_by, visible_for, silent, nearby, everyone_json, everyone_alert";

pub fn message_from_row(r: &Row) -> rusqlite::Result<MessageRow> {
    let atts: String = r.get(6)?;
    let loc: Option<String> = r.get(7)?;
    let sys: Option<String> = r.get(17)?;
    let contacts: Option<String> = r.get(18)?;
    let mentions: Option<String> = r.get(19)?;
    let assistant_meta: Option<String> = r.get(24)?;
    let everyone: Option<String> = r.get(30)?;
    Ok(MessageRow {
        id: r.get(0)?,
        conversation_id: r.get(1)?,
        sender_account_id: r.get(2)?,
        outgoing: r.get(3)?,
        kind: r.get(4)?,
        body: r.get(5)?,
        attachments: serde_json::from_str(&atts).unwrap_or_default(),
        location: loc.and_then(|l| serde_json::from_str(&l).ok()),
        contacts: contacts.and_then(|c| serde_json::from_str(&c).ok()).unwrap_or_default(),
        mentions: mentions.and_then(|c| serde_json::from_str(&c).ok()).unwrap_or_default(),
        everyone: everyone.and_then(|e| serde_json::from_str(&e).ok()),
        everyone_alert: r.get(31)?,
        reply_to_id: r.get(8)?,
        forwarded: r.get(9)?,
        status: r.get(10)?,
        sent_at: r.get(11)?,
        received_at: r.get(12)?,
        edited_at: r.get(13)?,
        deleted: r.get(14)?,
        expires_in: r.get(15)?,
        expires_at: r.get(16)?,
        system: sys.and_then(|s| serde_json::from_str(&s).ok()),
        view_once: r.get(20)?,
        status_reason: r.get(21)?,
        assistant: r.get(22)?,
        wants_human: r.get(23)?,
        assistant_meta: assistant_meta.and_then(|m| serde_json::from_str(&m).ok()),
        session_id: r.get(25)?,
        deleted_by: r.get(26)?,
        visible_for: r.get(27)?,
        silent: r.get(28)?,
        nearby: r.get(29)?,
    })
}

fn status_rank(s: &str) -> i32 {
    match s {
        "failed" => 0,
        "pending" => 1,
        "sent" => 2,
        "delivered" => 3,
        "read" => 4,
        _ => 0,
    }
}

fn kind_of(attachments: &[StoredAttachment], location: &Option<Location>, contacts: &[SharedContact]) -> String {
    if location.is_some() {
        "location".into()
    } else if !contacts.is_empty() && attachments.is_empty() {
        "contact".into()
    } else if let Some(a) = attachments.first() {
        match a.kind.as_str() {
            "image" | "video" | "voice" => a.kind.clone(),
            _ => "file".into(),
        }
    } else {
        "text".into()
    }
}

impl Inner {
    /// Inserts a message; returns false if a message with the same id already exists.
    pub fn insert_message(&self, mut m: NewMessage) -> Result<bool> {
        // Media already past the retention limit (delivered late, restored from the vault) is
        // stored erased: nothing to download (engine/retention.rs).
        if m.system.is_none()
            && !m.attachments.is_empty()
            && self.media_past_retention(m.sent_at, m.received_at)
        {
            let now = now_ms();
            m.attachments = m.attachments.iter().map(|a| super::retention::expired_attachment(a, now)).collect();
        }
        // A message from before an admin cleared the group's history (arriving late, e.g.
        // resent after a decryption failure) stays cleared.
        if m.system.is_none() {
            let cleared: Option<i64> = self.db.borrow().kv_get_json(&format!("history_cleared:{}", m.conversation_id))?;
            if cleared.is_some_and(|before| m.sent_at <= before) {
                return Ok(false);
            }
            // Groups (engine/group_admin.rs): nothing arrives after the group ended, nor a late
            // copy of a message an admin deleted with all of its sender's messages.
            if !m.outgoing && (self.sent_after_end(&m.conversation_id, m.sent_at) || self.deleted_with_member(&m.conversation_id, &m.sender_account_id, m.sent_at)) {
                return Ok(false);
            }
        }
        if m.expires_at.is_some() {
            // The expiry loop may be sleeping past this message's deadline.
            self.expiry_notify.notify_one();
        }
        let kind = if m.system.is_some() { "system".to_string() } else { kind_of(&m.attachments, &m.location, &m.contacts) };
        let inserted = {
            let db = self.db.borrow();
            let n = db.conn.execute(
                "INSERT OR IGNORE INTO messages (id, conversation_id, sender_account_id, sender_device, outgoing, kind, body,
                    attachments_json, location_json, reply_to_id, forwarded, status, sent_at, received_at, expires_in,
                    expires_at, system_json, read_local, contacts_json, mentions_json, assistant, wants_human, assistant_meta, session_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
                params![
                    m.id,
                    m.conversation_id,
                    m.sender_account_id,
                    m.sender_device,
                    m.outgoing,
                    kind,
                    m.body,
                    serde_json::to_string(&m.attachments)?,
                    m.location.as_ref().map(serde_json::to_string).transpose()?,
                    m.reply_to_id,
                    m.forwarded,
                    m.status,
                    m.sent_at,
                    m.received_at,
                    m.expires_in,
                    m.expires_at,
                    m.system.as_ref().map(serde_json::to_string).transpose()?,
                    m.outgoing || m.system.is_some(),
                    (!m.contacts.is_empty()).then(|| serde_json::to_string(&m.contacts)).transpose()?,
                    (!m.mentions.is_empty()).then(|| serde_json::to_string(&m.mentions)).transpose()?,
                    m.assistant,
                    m.wants_human,
                    m.assistant_meta.as_ref().map(serde_json::to_string).transpose()?,
                    m.session_id,
                ],
            )?;
            n > 0
        };
        if inserted {
            {
                let db = self.db.borrow();
                db.conn.execute(
                    "UPDATE conversations SET updated_at = MAX(updated_at, ?2), hidden = 0 WHERE id = ?1",
                    params![m.conversation_id, m.sent_at.min(m.received_at + 60_000)],
                )?;
                if !m.outgoing && m.system.is_none() {
                    db.conn.execute(
                        "UPDATE conversations SET unread_count = unread_count + 1, archived = CASE WHEN muted_until IS NULL THEN 0 ELSE archived END WHERE id = ?1",
                        [&m.conversation_id],
                    )?;
                }
            }
            self.on_session_message(&m.conversation_id, m.session_id.as_deref());
        }
        Ok(inserted)
    }

    pub fn message_row(&self, id: &str) -> Result<Option<MessageRow>> {
        Ok(self
            .db
            .borrow()
            .conn
            .query_row(&format!("SELECT {MESSAGE_COLUMNS} FROM messages WHERE id = ?1"), [id], message_from_row)
            .optional()?)
    }

    fn require_message(&self, id: &str) -> Result<MessageRow> {
        self.message_row(id)?.ok_or_else(|| CoreError::not_found("message not found"))
    }

    pub fn update_attachments(&self, id: &str, attachments: &[StoredAttachment]) -> Result<()> {
        self.db.borrow().conn.execute(
            "UPDATE messages SET attachments_json = ?2 WHERE id = ?1",
            params![id, serde_json::to_string(attachments)?],
        )?;
        Ok(())
    }

    /// Converts a stored row to the UI model.
    pub fn message_model(&self, row: &MessageRow) -> Result<Message> {
        let me = self.me().unwrap_or_default();
        let quoted_model = |q: MessageRow, group_id: Option<String>, group_name: Option<String>| QuotedMessage {
            id: q.id.clone(),
            sender_name: if q.sender_account_id == me { "You".into() } else { self.member_name(&row.conversation_id, &q.sender_account_id) },
            kind: q.kind.clone(),
            // A view-once message is never quoted with its content (engine/view_once.rs).
            text: if q.deleted || q.view_once != 0 { None } else { q.body.clone() },
            // Nor one behind a spoiler with its picture (engine/spoiler.rs).
            thumbnail: if q.deleted || q.view_once != 0 {
                None
            } else {
                q.attachments.first().filter(|a| !super::spoiler::covered(a)).and_then(|a| a.thumbnail.clone())
            },
            note: !q.deleted && q.attachments.first().is_some_and(|a| a.note),
            spoiler: !q.deleted && q.view_once == 0 && q.attachments.first().is_some_and(super::spoiler::covered),
            group_id,
            group_name,
            deleted: q.deleted,
            missing: false,
        };
        // The reply is one, but what it answers is not here: nothing about it is made up.
        let missing = |id: &str, group_id: Option<String>| QuotedMessage {
            id: id.to_string(),
            sender_name: String::new(),
            kind: "text".into(),
            text: None,
            thumbnail: None,
            note: false,
            spoiler: false,
            group_id,
            group_name: None,
            deleted: false,
            missing: true,
        };
        // Whether the quoted message is one of ours. Only a message that is on this device,
        // by its author's account id: never the name shown (a member may be called "You"), and
        // never what the reply says about a message we do not have.
        let mut quotes_mine = false;
        let mut mine = |q: &MessageRow| quotes_mine = !me.is_empty() && q.sender_account_id == me;
        let reply_to = match &row.reply_to_id {
            // A private reply (engine/private_replies.rs): the group message when it is here,
            // else the text the reply carried.
            Some(qid) => match self.private_quote_view(&row.id, qid)? {
                Some(v) => match v.quoted {
                    Some(q) => {
                        mine(&q);
                        Some(quoted_model(q, Some(v.group_id), v.group_name))
                    }
                    None => Some(match v.text {
                        None => missing(qid, Some(v.group_id)),
                        Some(text) => QuotedMessage {
                            id: qid.clone(),
                            // Our own reply quoted the peer (checked when it was sent). A received
                            // one has only the sender's word for what it quotes: anyone can send a
                            // made-up id and text, so the quote has no author (and is not "a reply
                            // to us").
                            sender_name: if row.outgoing {
                                let peer = self.conversation_row(&row.conversation_id).ok().and_then(|c| c.peer_account_id);
                                peer.map(|p| self.member_name(&row.conversation_id, &p)).unwrap_or_default()
                            } else {
                                String::new()
                            },
                            kind: "text".into(),
                            text: Some(text),
                            thumbnail: None,
                            note: false,
                            spoiler: false,
                            group_id: Some(v.group_id),
                            group_name: None,
                            deleted: false,
                            missing: false,
                        },
                    }),
                },
                None => Some(match self.message_row(qid)? {
                    Some(q) => {
                        mine(&q);
                        quoted_model(q, None, None)
                    }
                    None => missing(qid, None),
                }),
            },
            None => None,
        };
        // Someone answered one of our messages (muted chats may still notify, engine/chat_alerts.rs).
        let replies_to_me = !row.outgoing && !row.deleted && reply_to.is_some() && quotes_mine;
        let reactions = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT account_id, emoji FROM reactions WHERE message_id = ?1 ORDER BY ts")?;
            let rows = st.query_map([&row.id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let reactions = reactions
            .into_iter()
            .map(|(account_id, emoji)| Reaction {
                is_me: account_id == me,
                sender_name: if account_id == me { "You".into() } else { self.member_name(&row.conversation_id, &account_id) },
                account_id,
                emoji,
            })
            .collect();
        let system = row.system.as_ref().map(|s| SystemEvent {
            kind: s.kind.clone(),
            actor_name: s.actor.as_ref().map(|a| if *a == me { "You".into() } else { self.member_name(&row.conversation_id, a) }),
            target_names: s
                .targets
                .iter()
                .map(|a| if *a == me { "You".into() } else { self.member_name(&row.conversation_id, a) })
                .collect(),
            value: s.value.clone(),
        });
        let marks = if row.deleted { Default::default() } else { self.message_marks(&row.id) };
        // Message requests: the sender's inline thumbnails are not handed to the UI to decode
        // (engine/requests.rs); the full image is there once the user downloads it.
        let request = !row.outgoing && !self.conversation_accepted_id(&row.conversation_id);
        // View-once media is shown only through `open_view_once` (engine/view_once.rs).
        let view_once = row.view_once != 0;
        Ok(Message {
            id: row.id.clone(),
            conversation_id: row.conversation_id.clone(),
            sender_account_id: row.sender_account_id.clone(),
            sender_name: if row.outgoing { "You".into() } else { self.member_name(&row.conversation_id, &row.sender_account_id) },
            outgoing: row.outgoing,
            kind: row.kind.clone(),
            // A view-once text is shown only through `open_view_once_text`.
            text: if row.deleted || view_once { None } else { row.body.clone() },
            attachments: if row.deleted {
                vec![]
            } else {
                row.attachments
                    .iter()
                    .map(|a| Attachment {
                        thumbnail: if request || view_once { None } else { a.thumbnail.clone() },
                        local_path: if view_once { None } else { a.local_path.clone() },
                        backfill: self.backfill_state(&row.id, &a.id),
                        progress: self.download_progress(&a.id).filter(|_| a.download_state == "downloading"),
                        ..Attachment::from(a)
                    })
                    .collect()
            },
            location: if row.deleted { None } else { row.location.clone() },
            contacts: if row.deleted { vec![] } else { row.contacts.clone() },
            reply_to,
            reactions,
            status: row.status.clone(),
            status_reason: if row.outgoing { row.status_reason.clone() } else { None },
            sent_at: row.sent_at,
            received_at: row.received_at,
            edited_at: row.edited_at,
            deleted: row.deleted,
            forwarded: row.forwarded,
            expires_at: row.expires_at,
            system,
            mentions_me: !row.deleted && row.mentions.iter().any(|m| m.account_id == me),
            everyone: row.everyone.clone().filter(|_| !row.deleted),
            everyone_alert: row.everyone_alert && row.everyone.is_some() && !row.deleted,
            replies_to_me,
            mentions: if row.deleted { vec![] } else { row.mentions.clone() },
            pinned_until: marks.pinned_until,
            starred: marks.starred_until.is_some(),
            view_once: super::view_once::state_label(row.view_once),
            visible_for: (view_once && row.visible_for > 0).then_some(row.visible_for),
            silent: row.silent,
            nearby: row.nearby,
            buttons: if row.outgoing || row.deleted { Vec::new() } else { self.bot_buttons(&row.id) },
            assistant: row.assistant.clone(),
            wants_human: row.wants_human,
            assistant_meta: if row.outgoing { row.assistant_meta.clone() } else { None },
            prompt: self.prompt_view(row),
            session_id: row.session_id.clone(),
            poll: self.poll_view(row),
            live_location: self.live_view(row),
            deleted_by: row
                .deleted_by
                .as_ref()
                .filter(|_| row.deleted)
                .map(|a| if *a == me { "You".into() } else { self.member_name(&row.conversation_id, a) }),
            story: if row.deleted { None } else { self.quoted_story(&row.id) },
            sender_label: if row.kind == "system" { None } else { self.sender_label(&row.conversation_id, &row.sender_account_id) },
        })
    }

    /// Notes that a message just stored was sent without sound (before it is queued to be sent,
    /// or shown).
    pub(super) fn mark_nearby(&self, id: &str) -> Result<()> {
        self.db.borrow().conn.execute("UPDATE messages SET nearby = 1 WHERE id = ?1", [id])?;
        Ok(())
    }

    pub(super) fn mark_silent(&self, id: &str) -> Result<()> {
        self.db.borrow().conn.execute("UPDATE messages SET silent = 1 WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn get_message(&self, id: &str) -> Result<Message> {
        self.message_model(&self.require_message(id)?)
    }

    pub fn emit_message(&self, id: &str, is_new_incoming: bool) {
        match self.message_row(id) {
            Ok(Some(row)) => match self.message_model(&row) {
                Ok(message) => {
                    let mut payload = serde_json::json!({
                        "conversation_id": row.conversation_id,
                        "message": message,
                        "is_new_incoming": is_new_incoming,
                    });
                    // A session of the peer's (engine/sessions.rs): its title and whether this
                    // is the first message seen in it (for agents, crates/dialog-agent).
                    if let Some((title, first)) = self.peer_session_info(&row) {
                        payload["session_title"] = serde_json::json!(Some(title).filter(|t| !t.is_empty()));
                        payload["session_new"] = serde_json::json!(first);
                    }
                    self.emit("message", &payload)
                }
                Err(e) => log::warn!("message model {id}: {e}"),
            },
            Ok(None) => {}
            Err(e) => log::warn!("message {id}: {e}"),
        }
    }

    pub fn set_message_status(&self, id: &str, status: &str) -> Result<()> {
        let Some(row) = self.message_row(id)? else { return Ok(()) };
        let allowed = match status {
            "failed" => row.status == "pending" || row.status == "sent",
            "pending" => row.status == "failed",
            _ => status_rank(status) > status_rank(&row.status),
        };
        if allowed {
            // A reason explains only the state it was set in: a final failure keeps it, any
            // other change (sent, or pending again after a manual retry) clears it.
            self.db.borrow().conn.execute(
                "UPDATE messages SET status = ?2, status_reason = CASE WHEN ?2 = 'failed' THEN status_reason END WHERE id = ?1",
                params![id, status],
            )?;
            self.emit_message(id, false);
            self.emit_conversation(&row.conversation_id);
            if status != "pending" {
                self.vault_put_message(id);
            }
        }
        Ok(())
    }

    /// Sets (or clears) the reason shown under an outgoing message, without changing its status.
    pub fn set_status_reason(&self, id: &str, reason: Option<&str>) -> Result<()> {
        let Some(row) = self.message_row(id)? else { return Ok(()) };
        if row.status_reason.as_deref() == reason {
            return Ok(());
        }
        self.db.borrow().conn.execute("UPDATE messages SET status_reason = ?2 WHERE id = ?1", params![id, reason])?;
        self.emit_message(id, false);
        self.emit_conversation(&row.conversation_id);
        Ok(())
    }

    pub fn mark_sent(&self, id: &str) -> Result<()> {
        self.set_message_status(id, "sent")?;
        self.after_view_once_sent(id)
    }

    /// Status of an outgoing message from its receipts (group: all current members).
    pub fn aggregate_status(&self, id: &str, conv_id: &str, show_read: bool) -> Result<String> {
        let conv = self.conversation_row(conv_id)?;
        let me = self.me()?;
        let recipients: Vec<String> = match (&conv.peer_account_id, &conv.group_id) {
            (Some(p), _) => vec![p.clone()],
            (None, Some(g)) => self.group_member_ids(g)?.into_iter().filter(|a| *a != me).collect(),
            _ => vec![],
        };
        if recipients.is_empty() {
            return Ok("sent".into());
        }
        let db = self.db.borrow();
        let mut delivered = 0;
        let mut read = 0;
        for r in &recipients {
            let row: Option<(Option<i64>, Option<i64>)> = db
                .conn
                .query_row(
                    "SELECT delivered_at, read_at FROM receipts WHERE message_id = ?1 AND account_id = ?2",
                    params![id, r],
                    |x| Ok((x.get(0)?, x.get(1)?)),
                )
                .optional()?;
            if let Some((d, rd)) = row {
                if d.is_some() {
                    delivered += 1;
                }
                if rd.is_some() {
                    read += 1;
                }
            }
        }
        Ok(if show_read && read == recipients.len() {
            "read".into()
        } else if delivered == recipients.len() {
            "delivered".into()
        } else {
            "sent".into()
        })
    }

    pub fn mark_deleted_for_everyone(&self, id: &str) -> Result<()> {
        if let Some(row) = self.message_row(id)? {
            self.remove_attachment_files(&row.id, &row.attachments);
        }
        self.drop_marks(id);
        let db = self.db.borrow();
        db.conn.execute(
            "UPDATE messages SET deleted = 1, body = NULL, attachments_json = '[]', location_json = NULL, contacts_json = NULL, mentions_json = NULL, everyone_json = NULL,
                edit_history_json = NULL WHERE id = ?1",
            [id],
        )?;
        db.conn.execute("DELETE FROM reactions WHERE message_id = ?1", [id])?;
        // A live location ends with its message (engine/live_location.rs).
        let live = db.conn.execute("DELETE FROM live_locations WHERE message_id = ?1", [id])? > 0;
        drop(db);
        if live {
            self.emit_live_locations();
        }
        // A poll goes with its votes (engine/polls.rs).
        self.drop_poll(id)?;
        self.emit_replies_to(id);
        Ok(())
    }

    /// Shows again the replies to a message that came, was deleted or disappeared: what they
    /// quote changed.
    pub(super) fn emit_replies_to(&self, id: &str) {
        let replies: Vec<String> = self
            .db
            .borrow()
            .conn
            .prepare("SELECT id FROM messages WHERE reply_to_id = ?1 AND deleted = 0")
            .and_then(|mut st| st.query_map([id], |r| r.get(0))?.collect())
            .unwrap_or_default();
        for r in replies {
            self.emit_message(&r, false);
        }
    }

    /// Records that a group admin (not the author) deleted the message for everyone.
    pub(super) fn set_deleted_by(&self, id: &str, admin: &str) -> Result<()> {
        self.db.borrow().conn.execute("UPDATE messages SET deleted_by = ?2 WHERE id = ?1 AND deleted = 1", params![id, admin])?;
        Ok(())
    }

    /// Deletes the local files of a message's attachments, unless another message (a
    /// forwarded copy) still uses them.
    pub(super) fn remove_attachment_files(&self, message_id: &str, atts: &[StoredAttachment]) {
        for a in atts {
            self.drop_transfers(&a.id);
            if let Some(p) = &a.local_path {
                let path = std::path::Path::new(p);
                // Only delete files we own (inside our media directory).
                if self.is_own_media(path) && !self.media_shared(p, message_id) {
                    let _ = crate::platform::fs::remove_file(path);
                }
            }
        }
    }

    /// Deletes a message locally (no network).
    pub fn delete_message_local(&self, id: &str) -> Result<()> {
        if let Some(conv) = self.delete_message_quiet(id)? {
            self.emit_replies_to(id);
            self.emit_conversation(&conv);
        }
        Ok(())
    }

    /// Deletes many messages locally with one conversation update per conversation at the end:
    /// an update per message (a cleared chat can hold thousands) floods the UI with renders.
    pub(super) fn delete_messages_local(&self, ids: &[String]) -> Result<()> {
        let mut convs = std::collections::BTreeSet::new();
        let mut first_err = None;
        for id in ids {
            match self.delete_message_quiet(id) {
                Ok(Some(conv)) => {
                    convs.insert(conv);
                }
                Ok(None) => {}
                Err(e) => {
                    log::warn!("delete {id}: {e}");
                    first_err.get_or_insert(e);
                }
            }
        }
        // Once all are gone: the replies that go with them are not shown again first.
        for id in ids {
            self.emit_replies_to(id);
        }
        for conv in convs {
            self.emit_conversation(&conv);
        }
        first_err.map_or(Ok(()), Err)
    }

    /// [`Self::delete_message_local`] without the conversation update; returns the
    /// conversation of the deleted message.
    fn delete_message_quiet(&self, id: &str) -> Result<Option<String>> {
        let Some(row) = self.message_row(id)? else { return Ok(None) };
        self.remove_attachment_files(&row.id, &row.attachments);
        self.drop_marks(id);
        {
            let db = self.db.borrow();
            db.conn.execute("DELETE FROM messages WHERE id = ?1", [id])?;
            db.conn.execute("DELETE FROM reactions WHERE message_id = ?1", [id])?;
            db.conn.execute("DELETE FROM receipts WHERE message_id = ?1", [id])?;
        }
        self.vault_delete(&format!("msg:{id}"));
        self.recount_unread(&row.conversation_id)?;
        self.emit(
            "message_deleted",
            &serde_json::json!({ "conversation_id": row.conversation_id, "message_id": id }),
        );
        Ok(Some(row.conversation_id))
    }

    /// Starts the disappearing timer of received messages that were just read (`filter` is a
    /// WHERE clause on messages with one parameter). Our own messages count from sending.
    pub fn start_expiry_timers(&self, filter: &str, param: &str) -> Result<()> {
        let n = self.db.borrow().conn.execute(
            &format!(
                "UPDATE messages SET expires_at = ?2 + expires_in * 1000
                  WHERE {filter} AND outgoing = 0 AND read_local = 1 AND expires_in > 0 AND expires_at IS NULL"
            ),
            params![param, now_ms()],
        )?;
        if n > 0 {
            self.expiry_notify.notify_one();
        }
        Ok(())
    }

    /// Starts the disappearing timer of the received messages of a chat that is read without
    /// receipts (`mark_read` in that mode): those `mark_read` would have marked read (with
    /// sessions on, the current session's), which stay unread. Nothing is sent.
    fn start_expiry_timers_unmarked(&self, conv_id: &str) -> Result<()> {
        use super::sessions::SessionFilter;
        let filter = self.current_session_filter(conv_id)?;
        let (cond, sid) = match &filter {
            None | Some(SessionFilter::All) => ("", None),
            Some(SessionFilter::Only(s)) => (" AND session_id = ?3", Some(s.as_str())),
            Some(SessionFilter::Legacy(s)) => (
                " AND (session_id IS NULL OR session_id = ?3 OR session_id NOT IN (SELECT id FROM chat_sessions WHERE conversation_id = ?1 AND deleted = 0))",
                Some(s.as_str()),
            ),
        };
        let sql = format!(
            "UPDATE messages SET expires_at = ?2 + expires_in * 1000
              WHERE conversation_id = ?1 AND outgoing = 0 AND expires_in > 0 AND expires_at IS NULL{cond}"
        );
        let n = {
            let db = self.db.borrow();
            match sid {
                Some(sid) => db.conn.execute(&sql, params![conv_id, now_ms(), sid])?,
                None => db.conn.execute(&sql, params![conv_id, now_ms()])?,
            }
        };
        if n > 0 {
            self.expiry_notify.notify_one();
        }
        Ok(())
    }

    pub fn recount_unread(&self, conv_id: &str) -> Result<()> {
        self.db.borrow().conn.execute(
            "UPDATE conversations SET unread_count = (SELECT COUNT(*) FROM messages WHERE conversation_id = ?1 AND outgoing = 0 AND read_local = 0) WHERE id = ?1",
            [conv_id],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_system_message(
        &self,
        conv_id: &str,
        kind: &str,
        actor: Option<String>,
        targets: Vec<String>,
        value: Option<String>,
        id: Option<String>,
        at: i64,
    ) -> Result<()> {
        self.insert_system_message_expiring(conv_id, kind, actor, targets, value, id, at, 0)
    }

    /// [`Self::insert_system_message`] for a notice that is part of the conversation's content
    /// (a call): with a disappearing timer of `timer_seconds` it goes away like the messages
    /// around it, `timer_seconds` after it was recorded. 0 keeps it.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_system_message_expiring(
        &self,
        conv_id: &str,
        kind: &str,
        actor: Option<String>,
        targets: Vec<String>,
        value: Option<String>,
        id: Option<String>,
        at: i64,
        timer_seconds: i64,
    ) -> Result<()> {
        let timer_seconds = timer_seconds.max(0);
        let expires_at = (timer_seconds > 0).then(|| now_ms().saturating_add(timer_seconds.saturating_mul(1000)));
        let id = id.map(|i| format!("sys-{i}")).unwrap_or_else(new_id);
        let inserted = self.insert_message(NewMessage {
            id: id.clone(),
            conversation_id: conv_id.to_string(),
            sender_account_id: actor.clone().unwrap_or_default(),
            sender_device: 0,
            outgoing: false,
            body: None,
            attachments: vec![],
            location: None,
            contacts: vec![],
            mentions: vec![],
            reply_to_id: None,
            forwarded: false,
            status: "read".into(),
            sent_at: at,
            received_at: now_ms(),
            expires_in: timer_seconds,
            expires_at,
            system: Some(StoredSystemEvent { kind: kind.to_string(), actor, targets, value }),
            assistant: None,
            wants_human: false,
            assistant_meta: None,
            session_id: self.session_for_local(conv_id),
        })?;
        if inserted {
            self.emit_message(&id, false);
            self.emit_conversation(conv_id);
            self.vault_put_message(&id);
        }
        Ok(())
    }

    // --- commands -----------------------------------------------------------------

    /// Messages of a conversation, newest first, in the order they reached this device
    /// (`received_at`, our clock), not by `sent_at`: that is the sender's clock, and a peer
    /// whose clock is a minute off would see their messages interleaved with ours out of
    /// order. `before` is a `received_at` cursor (the UI passes the oldest shown message's).
    pub fn get_messages(&self, conv_id: &str, before: Option<i64>, limit: Option<i64>) -> Result<Vec<Message>> {
        self.get_messages_in(conv_id, before, limit, None)
    }

    /// [`Self::get_messages`] of one session only (engine/sessions.rs): for the legacy
    /// session, its own messages and those that belong to none of our sessions.
    pub fn get_messages_in(&self, conv_id: &str, before: Option<i64>, limit: Option<i64>, session_id: Option<&str>) -> Result<Vec<Message>> {
        let limit = limit.unwrap_or(50).clamp(1, 500);
        let filter = match session_id {
            None => super::sessions::SessionFilter::All,
            Some(s) => self.session_filter(conv_id, s)?,
        };
        let rows: Vec<MessageRow> = {
            let db = self.db.borrow();
            let (cond, sid) = match &filter {
                super::sessions::SessionFilter::All => ("", None),
                super::sessions::SessionFilter::Only(s) => (" AND session_id = ?4", Some(s.as_str())),
                super::sessions::SessionFilter::Legacy(s) => (
                    " AND (session_id IS NULL OR session_id = ?4 OR session_id NOT IN (SELECT id FROM chat_sessions WHERE conversation_id = ?1 AND deleted = 0))",
                    Some(s.as_str()),
                ),
            };
            let mut st = db.conn.prepare(&format!(
                "SELECT {MESSAGE_COLUMNS} FROM messages WHERE conversation_id = ?1 AND received_at < ?2{cond} ORDER BY received_at DESC, rowid DESC LIMIT ?3"
            ))?;
            let rows = match sid {
                Some(sid) => st.query_map(params![conv_id, before.unwrap_or(i64::MAX), limit, sid], message_from_row)?.collect::<rusqlite::Result<_>>()?,
                None => st.query_map(params![conv_id, before.unwrap_or(i64::MAX), limit], message_from_row)?.collect::<rusqlite::Result<_>>()?,
            };
            rows
        };
        rows.iter().map(|r| self.message_model(r)).collect()
    }

    pub async fn send_message(self: &Rc<Self>, req: SendMessageRequest) -> Result<Message> {
        let conv_id = req.conversation_id.clone();
        if req.everyone.is_some() {
            self.require_everyone(&self.conversation_row(&conv_id)?)?;
        }
        let m = self.send_message_as(req, new_id(), None).await?;
        // Replying ends reading without receipts (engine/chat_alerts.rs): the chat is read now.
        if self.read_incognito(&conv_id) {
            self.set_read_incognito(&conv_id, false)?;
            self.mark_read(&conv_id)?;
        }
        Ok(m)
    }

    /// Checks a message about to be sent (or scheduled, engine/scheduled.rs) into `conv`, with
    /// the kinds of its attachments: the text as it will be stored, its mentions, the shared
    /// contacts and the view-once visibility time.
    pub(super) fn check_send_request(
        &self,
        conv: &super::conversations::ConversationRow,
        req: &SendMessageRequest,
        kinds: &[String],
    ) -> Result<(Option<String>, Vec<Mention>, Vec<SharedContact>, i64)> {
        // Mentions are ranges in the text as typed; trimming would shift them.
        let text = req.text.clone().filter(|t| !t.trim().is_empty());
        let mentions = sanitize_mentions(text.as_deref(), &req.mentions);
        let text = if mentions.is_empty() && req.everyone.is_none() { text.map(|t| t.trim().to_string()) } else { text };
        if text.as_ref().map(|t| t.chars().count() > MAX_TEXT).unwrap_or(false) {
            return Err(CoreError::invalid("message is too long"));
        }
        if kinds.len() > MAX_ATTACHMENTS {
            return Err(CoreError::invalid("too many attachments"));
        }
        if req.contact_ids.len() > MAX_SHARED_CONTACTS {
            return Err(CoreError::invalid("too many contacts"));
        }
        let contacts = req
            .contact_ids
            .iter()
            .map(|id| self.shared_contact(id))
            .collect::<Result<Vec<_>>>()?;
        if text.is_none() && kinds.is_empty() && req.location.is_none() && contacts.is_empty() {
            return Err(CoreError::invalid("empty message"));
        }
        if let Some(peer) = &conv.peer_account_id {
            let text_only = kinds.is_empty() && req.location.is_none() && contacts.is_empty() && !req.view_once;
            self.check_can_send_to_bot(peer, text_only)?;
        }
        // A view-once text: text alone (engine/view_once.rs); no mentions (they would show in
        // the recipients' notifications).
        let once_text = req.view_once && kinds.is_empty();
        if once_text {
            if text.is_none() || req.location.is_some() || !contacts.is_empty() {
                return Err(CoreError::invalid("a view-once text is text alone"));
            }
        } else if req.view_once
            && !super::view_once::valid_view_once_shape(
                text.is_some() || req.location.is_some() || !contacts.is_empty(),
                kinds.iter().map(|k| k.as_str()),
            )
        {
            return Err(CoreError::invalid("view-once messages are a single photo, video or voice message without text"));
        }
        let visible_for = req.visible_for.unwrap_or(0);
        if visible_for != 0 && (!req.view_once || !super::view_once::valid_visible_for(visible_for)) {
            return Err(CoreError::invalid("a visibility time is for view-once messages, from the offered choices"));
        }
        let mentions = if once_text { vec![] } else { mentions };
        Ok((text, mentions, contacts, visible_for))
    }

    /// Sends a message under the id `id`. `prepared`: attachments already stored for this id (a
    /// scheduled message, engine/scheduled.rs), used instead of `req.attachments`.
    pub(super) async fn send_message_as(
        self: &Rc<Self>,
        req: SendMessageRequest,
        id: String,
        prepared: Option<Vec<StoredAttachment>>,
    ) -> Result<Message> {
        let conv = self.conversation_row(&req.conversation_id)?;
        self.check_can_send(&conv)?;
        let kinds: Vec<String> = match &prepared {
            Some(p) => p.iter().map(|a| a.kind.clone()).collect(),
            None => req.attachments.iter().map(|a| a.kind.clone()).collect(),
        };
        let (text, mentions, contacts, visible_for) = self.check_send_request(&conv, &req, &kinds)?;
        // Scheduled by an admin who is not one anymore: an ordinary message.
        let me = self.me()?;
        let everyone = super::everyone::sanitize_everyone(text.as_deref(), req.everyone.as_ref(), &mentions)
            .filter(|_| !req.view_once && self.may_mention_everyone(&conv, &me));
        // Replying to a message request accepts it.
        self.accept_on_send(&conv.id)?;
        let mut attachments = match prepared {
            Some(p) => p,
            None => {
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
                attachments
            }
        };
        super::attachments::limit_thumbnails(&mut attachments, req.view_once);
        let mut private_quote = None;
        if let Some(r) = &req.reply_to {
            let Some(quoted) = self.message_row(r)? else {
                return Err(CoreError::invalid("quoted message not found"));
            };
            if quoted.view_once != 0 {
                return Err(CoreError::invalid("a view-once message cannot be quoted"));
            }
            // A message of a group, answered in the direct chat with its author
            // (engine/private_replies.rs).
            if quoted.conversation_id != conv.id {
                private_quote = Some(self.private_quote_for_send(conv.peer_account_id.as_deref(), &quoted)?);
            }
        }
        let session_id = self.session_for_send(&conv.id, req.session_id.as_deref())?;
        if let (Some(s), Some(t)) = (&session_id, &text) {
            self.auto_title_session(&conv.id, s, t)?;
        }
        let now = now_ms();
        if let Some(s) = &session_id {
            self.announce_session_start(&conv.id, s, now)?;
        }
        self.insert_message(NewMessage {
            id: id.clone(),
            conversation_id: conv.id.clone(),
            sender_account_id: me.clone(),
            sender_device: self.session()?.account.device_id,
            outgoing: true,
            body: text,
            attachments,
            location: req.location,
            contacts,
            mentions,
            reply_to_id: req.reply_to,
            forwarded: false,
            status: "pending".into(),
            sent_at: now,
            received_at: now,
            expires_in: conv.disappearing_seconds,
            expires_at: (conv.disappearing_seconds > 0).then(|| now + conv.disappearing_seconds * 1000),
            system: None,
            assistant: None,
            wants_human: req.wants_human,
            assistant_meta: None,
            session_id,
        })?;
        if let Some(pq) = &private_quote {
            self.store_private_quote(&id, pq)?;
        }
        if let Some(e) = &everyone {
            self.store_everyone(&id, &conv.id, &me, e, true, 0)?;
        }
        // The user wrote here themself: our assistant steps back (engine/assistant).
        self.assistant_on_human_outgoing(&conv.id);
        if req.view_once {
            self.mark_view_once(&id, visible_for)?;
        }
        if req.silent {
            self.mark_silent(&id)?;
        }
        self.db.borrow().conn.execute("UPDATE conversations SET draft = NULL WHERE id = ?1", [&conv.id])?;
        self.enqueue(&Job::Message { message_id: id.clone() })?;
        self.emit_conversation(&conv.id);
        self.get_message(&id)
    }

    /// Builds the wire message for a stored outgoing message, uploading attachments first.
    pub async fn build_data_message(&self, id: &str) -> Result<Option<(String, DataMessage)>> {
        let Some(row) = self.message_row(id)? else { return Ok(None) };
        if row.deleted {
            return Ok(None);
        }
        // A view-once text goes in `once_text`, with a notice for older apps in `body`
        // (engine/view_once.rs). Once sent its text is erased here: nothing left to send again.
        let once_text = row.view_once != 0 && row.attachments.is_empty();
        if once_text && row.body.is_none() {
            return Ok(None);
        }
        // A live location (engine/live_location.rs): its first position with `live_location`,
        // a note for older apps in `body`. Ended without a position before it went: nothing.
        let live = self.live_row(id).filter(|r| !r.pending);
        if live.as_ref().is_some_and(|_| row.location.is_none()) {
            return Ok(None);
        }
        let pointers = self.upload_message_attachments(id).await?;
        // Deleted while it was uploaded, which may take long: nothing to send.
        if !row.attachments.is_empty() && self.message_row(id)?.is_none_or(|r| r.deleted) {
            return Ok(None);
        }
        Ok(Some((
            row.conversation_id.clone(),
            DataMessage {
                id: row.id.clone(),
                body: if once_text {
                    Some(super::view_once::ONCE_TEXT_NOTICE.to_string())
                } else if live.is_some() {
                    Some(super::live_location::LIVE_NOTICE.to_string())
                } else {
                    row.body.clone()
                },
                live_location: live.map(|r| crate::content::LiveLocation { until: r.state.until, accuracy: r.accuracy }),
                once_text: if once_text { row.body.clone() } else { None },
                attachments: pointers,
                location: row.location.clone(),
                contacts: row.contacts.clone(),
                mentions: if once_text { vec![] } else { row.mentions.clone() },
                everyone: row.everyone.clone(),
                quote: row.reply_to_id.clone(),
                private_quote: self.private_quote_of(&row.id),
                story: self.story_quote_of(&row.id).map(|(q, _)| q),
                expire_timer: row.expires_in,
                forwarded: row.forwarded,
                view_once: row.view_once != 0 && !once_text,
                visible_for: if row.view_once != 0 { row.visible_for } else { 0 },
                assistant: row.assistant.clone(),
                wants_human: row.wants_human,
                prompt: self.prompt_of(&row.id),
                poll: self.poll_of(&row.id),
                session: self.session_ref_of(&row),
                silent: row.silent,
                sent_at: row.sent_at,
                ..Default::default()
            },
        )))
    }

    pub fn retry_message(&self, id: &str) -> Result<Message> {
        let row = self.require_message(id)?;
        if !row.outgoing || row.status != "failed" {
            return Err(CoreError::invalid("message is not failed"));
        }
        self.set_message_status(id, "pending")?;
        self.enqueue(&Job::Message { message_id: id.to_string() })?;
        self.get_message(id)
    }

    fn modification(&self, conv_id: &str) -> DataMessage {
        let conv = self.conversation_row(conv_id).ok();
        DataMessage {
            id: new_id(),
            sent_at: now_ms(),
            expire_timer: conv.map(|c| c.disappearing_seconds).unwrap_or(0),
            ..Default::default()
        }
    }

    pub fn edit_message(&self, id: &str, text: &str, mentions: &[Mention]) -> Result<Message> {
        self.edit_message_with(id, text, mentions, None)
    }

    /// [`Self::edit_message`] with the words of the new text that mention everyone (only kept
    /// for an admin; an edit alerts nobody).
    pub fn edit_message_with(&self, id: &str, text: &str, mentions: &[Mention], everyone: Option<&EveryoneMention>) -> Result<Message> {
        let row = self.require_message(id)?;
        let mentions = sanitize_mentions(Some(text), mentions);
        let everyone = match super::everyone::sanitize_everyone(Some(text), everyone, &mentions) {
            Some(e) if self.may_mention_everyone(&self.conversation_row(&row.conversation_id)?, &self.me()?) => Some(e),
            _ => None,
        };
        let text = if mentions.is_empty() && everyone.is_none() { text.trim() } else { text };
        if !row.outgoing || row.deleted || row.kind == "system" || row.view_once != 0 {
            return Err(CoreError::invalid("only your own messages can be edited"));
        }
        if self.prompt_of(id).is_some() {
            return Err(CoreError::invalid("a request cannot be edited: cancel it and send another"));
        }
        if self.poll_of(id).is_some() {
            return Err(CoreError::invalid("a poll cannot be edited"));
        }
        if text.is_empty() || text.chars().count() > MAX_TEXT {
            return Err(CoreError::invalid("invalid text"));
        }
        if now_ms() - row.sent_at > EDIT_WINDOW_MS {
            return Err(CoreError::invalid("this message is too old to be edited"));
        }
        if self.edit_count(id)? >= super::edits::MAX_EDITS {
            return Err(CoreError::invalid("this message cannot be edited again"));
        }
        self.require_conversation_not_ended(&row.conversation_id)?;
        let now = now_ms();
        let mentions_json = (!mentions.is_empty()).then(|| serde_json::to_string(&mentions)).transpose()?;
        self.apply_edit(id, text, mentions_json, everyone.as_ref(), now)?;
        let mut dm = self.modification(&row.conversation_id);
        dm.edit = Some(EditAction { target_id: id.to_string(), body: text.to_string(), mentions, everyone });
        self.enqueue(&Job::Data { conversation_id: row.conversation_id.clone(), data: dm })?;
        self.emit_message(id, false);
        self.emit_conversation(&row.conversation_id);
        self.vault_put_message(id);
        self.get_message(id)
    }

    pub fn delete_message(&self, id: &str, for_everyone: bool) -> Result<()> {
        let row = self.require_message(id)?;
        if !for_everyone {
            return self.delete_message_for_me(id);
        }
        if row.kind == "system" || row.deleted {
            return Err(CoreError::invalid("this message cannot be deleted for everyone"));
        }
        // An ended group stays as it was for everyone; "delete for me" is still there.
        self.require_conversation_not_ended(&row.conversation_id)?;
        // Group admins delete anyone's message, at any time (engine/receive.rs checks the same
        // on every member's device against its attested member list).
        let me = self.me()?;
        let own = row.outgoing && now_ms() - row.sent_at <= DELETE_WINDOW_MS;
        let by_admin = !own && self.admin_may_delete(&row.conversation_id, &me, id)?;
        if !own && !by_admin {
            return Err(CoreError::invalid(if row.outgoing {
                "this message is too old to be deleted for everyone"
            } else {
                "only your own messages can be deleted for everyone"
            }));
        }
        self.mark_deleted_for_everyone(id)?;
        if by_admin && !row.outgoing {
            self.set_deleted_by(id, &me)?;
        }
        let mut dm = self.modification(&row.conversation_id);
        dm.delete = Some(id.to_string());
        self.enqueue(&Job::Data { conversation_id: row.conversation_id.clone(), data: dm })?;
        self.emit_message(id, false);
        self.emit_conversation(&row.conversation_id);
        self.vault_put_message(id);
        Ok(())
    }

    pub fn react(&self, id: &str, emoji: Option<String>) -> Result<Message> {
        let row = self.require_message(id)?;
        if row.deleted || row.kind == "system" {
            return Err(CoreError::invalid("cannot react to this message"));
        }
        let emoji = emoji.filter(|e| !e.is_empty());
        if emoji.as_deref().is_some_and(|e| !crate::sanitize::is_single_emoji(e)) {
            return Err(CoreError::invalid("invalid reaction"));
        }
        self.require_conversation_not_ended(&row.conversation_id)?;
        let me = self.me()?;
        match &emoji {
            Some(e) => self.db.borrow().conn.execute(
                "INSERT OR REPLACE INTO reactions (message_id, account_id, emoji, ts) VALUES (?1, ?2, ?3, ?4)",
                params![id, me, e, now_ms()],
            )?,
            None => self
                .db
                .borrow()
                .conn
                .execute("DELETE FROM reactions WHERE message_id = ?1 AND account_id = ?2", params![id, me])?,
        };
        let mut dm = self.modification(&row.conversation_id);
        dm.reaction = Some(ReactionAction { target_id: id.to_string(), emoji });
        self.enqueue(&Job::Data { conversation_id: row.conversation_id.clone(), data: dm })?;
        self.emit_message(id, false);
        self.vault_put_message(id);
        self.get_message(id)
    }

    pub fn forward_messages(&self, ids: &[String], conv_ids: &[String]) -> Result<()> {
        self.forward_messages_as(ids, conv_ids, false)
    }

    /// [`Self::forward_messages`]; `silent`: without sound for the recipients.
    pub fn forward_messages_as(&self, ids: &[String], conv_ids: &[String], silent: bool) -> Result<()> {
        let me = self.me()?;
        let device = self.session()?.account.device_id;
        let mut rows = Vec::new();
        for id in ids {
            let r = self.require_message(id)?;
            if r.view_once != 0 {
                return Err(CoreError::invalid("view-once media cannot be forwarded"));
            }
            if self.message_media_expired(&r) {
                return Err(super::retention::expired_error());
            }
            if !r.deleted && r.kind != "system" {
                rows.push(r);
            }
        }
        rows.sort_by_key(|r| r.sent_at);
        for conv_id in conv_ids {
            let conv = self.conversation_row(conv_id)?;
            self.check_can_send(&conv)?;
            let session_id = self.session_for_send(&conv.id, None)?;
            for r in &rows {
                if let (Some(s), Some(t)) = (&session_id, &r.body) {
                    self.auto_title_session(&conv.id, s, t)?;
                }
                let now = now_ms();
                if let Some(s) = &session_id {
                    self.announce_session_start(&conv.id, s, now)?;
                }
                // A live location is not forwarded (only a last position its sender left).
                if self.live_without_kept_position(&r.id) {
                    continue;
                }
                let id = new_id();
                let attachments = r
                    .attachments
                    .iter()
                    .enumerate()
                    .map(|(i, a)| StoredAttachment { id: format!("{id}-{i}"), revealed: false, ..a.clone() })
                    .collect();
                self.insert_message(NewMessage {
                    id: id.clone(),
                    conversation_id: conv.id.clone(),
                    sender_account_id: me.clone(),
                    sender_device: device,
                    outgoing: true,
                    body: r.body.clone(),
                    attachments,
                    location: r.location.clone(),
                    contacts: r.contacts.clone(),
                    // Mentions name members of the original conversation: dropped.
                    mentions: vec![],
                    reply_to_id: None,
                    forwarded: true,
                    status: "pending".into(),
                    sent_at: now,
                    received_at: now,
                    expires_in: conv.disappearing_seconds,
                    expires_at: (conv.disappearing_seconds > 0).then(|| now + conv.disappearing_seconds * 1000),
                    system: None,
                    assistant: None,
                    wants_human: false,
                    assistant_meta: None,
                    session_id: session_id.clone(),
                })?;
                // A poll is forwarded as a new poll: the same question and options, no votes.
                if let Some(poll) = self.poll_of(&r.id) {
                    self.store_poll(&id, &conv.id, &poll)?;
                }
                if silent {
                    self.mark_silent(&id)?;
                }
                self.enqueue(&Job::Message { message_id: id.clone() })?;
                self.emit_message(&id, false);
            }
            if !rows.is_empty() {
                self.assistant_on_human_outgoing(&conv.id);
            }
            self.emit_conversation(&conv.id);
        }
        Ok(())
    }

    /// The chat was opened, or marked read from the list. Also takes back "marked as unread"
    /// (engine/mark_unread.rs), which is private and goes whatever is read here.
    pub fn mark_read(&self, conv_id: &str) -> Result<()> {
        if self.clear_unread_mark(conv_id)? {
            self.emit_conversation(conv_id);
        }
        // Reading without receipts (engine/chat_alerts.rs): nothing is marked read and no
        // receipt goes out. The disappearing timers of what is on screen start all the same:
        // they are kept on this device, and without them a disappearing message could be read
        // in this mode for as long as one likes.
        if self.read_incognito(conv_id) {
            return self.start_expiry_timers_unmarked(conv_id);
        }
        // With sessions on (engine/sessions.rs), only the current session is read: the
        // others keep their unread messages until they are opened.
        if let Some(filter) = self.current_session_filter(conv_id)? {
            return self.mark_session_read(conv_id, &filter);
        }
        let unread: Vec<(String, String)> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(
                "SELECT id, sender_account_id FROM messages WHERE conversation_id = ?1 AND outgoing = 0 AND read_local = 0 AND kind != 'system'",
            )?;
            let rows = st.query_map([conv_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        {
            let db = self.db.borrow();
            db.conn.execute("UPDATE messages SET read_local = 1 WHERE conversation_id = ?1 AND read_local = 0", [conv_id])?;
            db.conn.execute("UPDATE conversations SET unread_count = 0 WHERE id = ?1", [conv_id])?;
        }
        self.start_expiry_timers("conversation_id = ?1", conv_id)?;
        self.after_mark_read(conv_id, unread)
    }

    /// Read receipts and the sync to our other devices for messages just marked read.
    pub(super) fn after_mark_read(&self, conv_id: &str, unread: Vec<(String, String)>) -> Result<()> {
        self.emit_conversation(conv_id);
        if unread.is_empty() {
            return Ok(());
        }
        // No read receipts for message requests (sent when accepted, engine/requests.rs).
        if self.privacy()?.read_receipts && self.conversation_accepted_id(conv_id) {
            let mut by_sender: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for (id, sender) in &unread {
                by_sender.entry(sender.clone()).or_default().push(id.clone());
            }
            for (sender, ids) in by_sender {
                if self.is_blocked(&sender) {
                    continue;
                }
                // A view-once message opened while reading without receipts
                // (engine/view_once.rs): its "opened" receipt was held back, and goes now.
                let (viewed, ids): (Vec<String>, Vec<String>) = ids.into_iter().partition(|id| self.view_once_opened_unread(id));
                for (kind, ids) in [(ReceiptKind::Read, ids), (ReceiptKind::Viewed, viewed)] {
                    for chunk in ids.chunks(200) {
                        self.enqueue(&Job::Account {
                            account_id: sender.clone(),
                            content: Content::Receipt { kind, ids: chunk.to_vec() },
                        })?;
                    }
                }
            }
        }
        for chunk in unread.chunks(200) {
            let entries = chunk.iter().map(|(id, s)| (s.clone(), id.clone())).collect();
            self.enqueue(&Job::OwnDevices { content: Content::Sync(SyncMessage::Read { entries }) })?;
        }
        Ok(())
    }

    pub fn message_info(&self, id: &str) -> Result<MessageInfo> {
        let row = self.require_message(id)?;
        let message = self.message_model(&row)?;
        let conv = self.conversation_row(&row.conversation_id)?;
        let me = self.me()?;
        let recipients: Vec<String> = match (&conv.peer_account_id, &conv.group_id) {
            (Some(p), _) => vec![p.clone()],
            (None, Some(g)) => self.group_member_ids(g)?.into_iter().filter(|a| *a != me).collect(),
            _ => vec![],
        };
        let mut receipts = Vec::new();
        for account in recipients {
            let r: Option<(Option<i64>, Option<i64>)> = self
                .db
                .borrow()
                .conn
                .query_row(
                    "SELECT delivered_at, read_at FROM receipts WHERE message_id = ?1 AND account_id = ?2",
                    params![id, account],
                    |x| Ok((x.get(0)?, x.get(1)?)),
                )
                .optional()?;
            let (delivered_at, read_at) = r.unwrap_or((None, None));
            let contact = self.contact_model(&account)?;
            receipts.push(MessageReceipt {
                status: if read_at.is_some() {
                    "read".into()
                } else if delivered_at.is_some() {
                    "delivered".into()
                } else {
                    "sent".into()
                },
                account_id: account,
                display_name: contact.display_name,
                avatar_path: contact.avatar_path,
                delivered_at,
                read_at,
            });
        }
        Ok(MessageInfo { message, receipts })
    }

    pub fn search_messages(&self, query: &str, conv_id: Option<&str>, limit: Option<i64>) -> Result<Vec<Message>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(vec![]);
        }
        let pattern = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let limit = limit.unwrap_or(100).clamp(1, 500);
        // A locked chat is searched only from inside it (engine/chat_lock.rs).
        let rows: Vec<MessageRow> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(&format!(
                "SELECT {MESSAGE_COLUMNS} FROM messages WHERE deleted = 0 AND view_once = 0 AND body LIKE ?1 ESCAPE '\\'
                 AND CASE WHEN ?2 IS NULL THEN NOT {} ELSE conversation_id = ?2 END ORDER BY sent_at DESC LIMIT ?3",
                super::chat_lock::sql_locked("conversation_id")
            ))?;
            let rows = st.query_map(params![pattern, conv_id, limit], message_from_row)?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        rows.iter().map(|r| self.message_model(r)).collect()
    }

    pub fn list_media(&self, conv_id: &str, kind: &str, limit: Option<i64>) -> Result<Vec<Message>> {
        let kinds = if kind == "files" { "('file')" } else { "('image','video')" };
        let limit = limit.unwrap_or(200).clamp(1, 1000);
        let rows: Vec<MessageRow> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(&format!(
                "SELECT {MESSAGE_COLUMNS} FROM messages WHERE conversation_id = ?1 AND deleted = 0 AND view_once = 0 AND kind IN {kinds}
                   AND instr(attachments_json, '\"expired_at\"') = 0
                 ORDER BY sent_at DESC LIMIT ?2"
            ))?;
            let rows = st.query_map(params![conv_id, limit], message_from_row)?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        rows.iter().map(|r| self.message_model(r)).collect()
    }

    /// Deletes expired disappearing messages.
    pub(super) async fn expiry_loop(self: Rc<Self>) {
        // The 30-day media retention runs here too: at start, then when due (retention.rs).
        let mut retention_due = 0;
        let mut retention_limit = self.media_retention_limit_ms();
        loop {
            // A changed period (here or synced from another device) is applied at once.
            if now_ms() >= retention_due || self.media_retention_limit_ms() != retention_limit {
                retention_limit = self.media_retention_limit_ms();
                retention_due = self.media_retention_tick().await;
            }
            let now = now_ms();
            let expired: Vec<String> = self
                .db
                .borrow()
                .conn
                .prepare("SELECT id FROM messages WHERE expires_at IS NOT NULL AND expires_at <= ?1")
                .and_then(|mut st| st.query_map([now], |r| r.get(0))?.collect())
                .unwrap_or_default();
            let purged = !expired.is_empty();
            if purged || super::polls::pending_purge_due(now) {
                if let Err(e) = self.purge_pending_polls() {
                    log::warn!("polls: {e}");
                }
            }
            // Errors are logged per message.
            let _ = self.delete_messages_local(&expired);
            if purged {
                // secure_delete zeroes the freed pages in the database file, but the write-ahead
                // log still holds copies of them until it is checkpointed: fold it in and
                // truncate it now, so no trace of the expired messages is left on disk.
                if let Err(e) = self.db.borrow().conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);") {
                    log::warn!("wal checkpoint after expiry: {e}");
                }
            }
            // Live locations end at their time (engine/live_location.rs).
            let next_live = self.expire_live_locations();
            let next_mark = self.expire_marks();
            // Stories end after 24 hours (engine/stories.rs).
            let next_story = self.expire_stories(now_ms());
            let next: Option<i64> = self
                .db
                .borrow()
                .conn
                .query_row("SELECT MIN(expires_at) FROM messages WHERE expires_at IS NOT NULL", [], |r| r.get(0))
                .unwrap_or(None);
            let next = match (next, next_mark) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let next = match (next, next_live) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let next = match (next, next_story) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let next = Some(next.map_or(retention_due, |t| t.min(retention_due)));
            let wait = next.map(|t| (t - now_ms()).clamp(200, 30_000)).unwrap_or(30_000);
            tokio::select! {
                _ = crate::platform::rt::sleep(Duration::from_millis(wait as u64)) => {}
                _ = self.expiry_notify.notified() => {}
            }
        }
    }

    /// Warns about devices refused because their identity key does not match the account's
    /// pinned key (see store.rs): a red notice in the conversation (at most one per account
    /// and hour) and an `identity_conflict` event.
    pub fn process_identity_conflicts(&self) -> Result<()> {
        let conflicts: HashSet<String> = self.identity_conflicts.borrow_mut().drain(..).collect();
        let me = self.me()?;
        let hour = now_ms() / 3_600_000;
        for account in conflicts {
            let own = account == me;
            let conversation_id = if own { None } else { self.conversation_id_for_peer(&account)? };
            if let Some(conv) = &conversation_id {
                self.insert_system_message(
                    conv,
                    "identity_mismatch",
                    Some(account.clone()),
                    vec![],
                    None,
                    Some(format!("idmismatch-{account}-{hour}")),
                    now_ms(),
                )?;
            }
            self.emit(
                "identity_conflict",
                &serde_json::json!({ "account_id": account, "own_account": own, "conversation_id": conversation_id }),
            );
        }
        Ok(())
    }

    pub fn check_can_send(&self, conv: &super::conversations::ConversationRow) -> Result<()> {
        if let Some(peer) = &conv.peer_account_id {
            if self.is_blocked(peer) {
                return Err(CoreError::new(ErrorCode::Forbidden, "unblock this contact to send messages"));
            }
        }
        if let Some(g) = &conv.group_id {
            let (left, only_admins, member_names): (bool, bool, String) = self.db.borrow().conn.query_row(
                "SELECT left_group, only_admins_send, member_names FROM groups WHERE group_id = ?1",
                [g],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            if left {
                return Err(CoreError::new(ErrorCode::Forbidden, "you are no longer a member of this group"));
            }
            if self.group_ended(g).is_some() {
                return Err(CoreError::new(ErrorCode::Forbidden, "this group was ended"));
            }
            if only_admins && self.my_group_role(g)?.as_deref() != Some("admin") {
                return Err(CoreError::new(ErrorCode::Forbidden, "only admins can send messages to this group"));
            }
            self.require_profile_name_for(&member_names)?;
        }
        Ok(())
    }
}

/// Most mentions kept in one message.
const MAX_MENTIONS: usize = 50;

/// Keeps well-formed mentions: inside the text (UTF-16 ranges), not overlapping, valid ids.
pub fn sanitize_mentions(text: Option<&str>, mentions: &[Mention]) -> Vec<Mention> {
    let Some(text) = text else { return vec![] };
    let len = text.encode_utf16().count() as u32;
    let mut sorted: Vec<&Mention> = mentions.iter().filter(|m| m.length > 0 && m.start.saturating_add(m.length) <= len).collect();
    sorted.sort_by_key(|m| m.start);
    let mut out: Vec<Mention> = Vec::new();
    for m in sorted {
        if out.last().is_some_and(|p| p.start + p.length > m.start) || uuid::Uuid::parse_str(&m.account_id).is_err() {
            continue;
        }
        out.push(m.clone());
        if out.len() == MAX_MENTIONS {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use crate::content::DataMessage;
    use crate::engine::backup::test_support::{add_chat, core, sign_in, uuid};
    use crate::engine::Inner;
    use crate::util::now_ms;

    /// A reply says what became of the message it answers: deleted for everyone (its author is
    /// known), or not here at all (nothing is). The replies are shown again when that changes.
    #[tokio::test]
    async fn quotes_of_messages_that_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        let (c, events) = core(dir.path());
        let ev = events.clone();
        c.run(|i: Rc<Inner>| async move {
            sign_in(&i)?;
            let peer = uuid(1);
            add_chat(&i, &peer, "a")?;
            let dm = |n: u32, body: &str, quote: Option<u32>| DataMessage {
                id: uuid(n),
                body: Some(body.into()),
                quote: quote.map(uuid),
                sent_at: now_ms(),
                ..Default::default()
            };
            let shown = |id: u32| ev.named("message").iter().rev().find(|v| v["message"]["id"] == uuid(id)).map(|v| v["message"]["reply_to"].clone()).unwrap();

            // The reply first: it is one, but nothing about the original is known.
            i.apply_data("a", &peer, 1, dm(11, "yes", Some(10)), false)?;
            let q = i.get_message(&uuid(11))?.reply_to.unwrap();
            assert!(q.missing && !q.deleted && q.sender_name.is_empty() && q.text.is_none());
            assert_eq!(q.id, uuid(10));
            // The original comes: the reply is shown again with it, without any flag.
            i.apply_data("a", &peer, 1, dm(10, "lunch?", None), false)?;
            let q = shown(11);
            assert_eq!((q["text"].as_str(), q.get("missing"), q.get("deleted")), (Some("lunch?"), None, None));

            // Deleted for everyone: the author stays, the text does not.
            i.apply_data("a", &peer, 1, DataMessage { body: None, delete: Some(uuid(10)), ..dm(12, "", None) }, false)?;
            let q = shown(11);
            assert_eq!((q["deleted"].as_bool(), q["text"].is_null(), q.get("missing")), (Some(true), true, None));
            assert!(!q["sender_name"].as_str().unwrap().is_empty());

            // Gone from this device (deleted here, disappeared).
            i.delete_messages_local(&[uuid(10)])?;
            let q = shown(11);
            assert_eq!((q["missing"].as_bool(), q["sender_name"].as_str(), q.get("deleted")), (Some(true), Some(""), None));
            let m = i.get_message(&uuid(11))?;
            assert!(!m.replies_to_me, "nobody knows whose it was");
            Ok(())
        })
        .await
        .unwrap();
        c.shutdown().await;
    }
}
