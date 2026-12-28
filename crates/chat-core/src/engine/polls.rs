//! Polls: a question with 2-12 options that the people of a conversation (direct or group)
//! vote on, one or several options each.
//!
//! A poll is an ordinary end-to-end encrypted message (`DataMessage.poll`) whose `body` says the
//! same in plain text, so an app that does not know polls shows the question and its options as
//! a message (and can search, quote, export and forward it as text). A vote
//! (`DataMessage.poll_vote`) and the close (`DataMessage.poll_close`) are modifications of that
//! message, like a reaction; they have no body, so apps that do not know them drop them.
//!
//! Rules (the same on every device, so every device shows the same result):
//! * Anyone who may write in the conversation may create a poll and vote (in a group whose
//!   admins alone may write, members can read the poll but not vote, as for reactions).
//! * Votes come from the conversation's people only: in groups the receiving side drops
//!   everything from accounts that are not attested members (engine/receive.rs).
//! * A voter's current vote is their latest vote message, by the sender's timestamp (then by
//!   message id): every device of theirs replaces the vote of the others, whatever order the
//!   votes arrive in. A vote with no options withdraws it.
//! * Only the poll's author closes it. Closed at T (the author's clock, the earliest close if
//!   several were sent), the poll counts only votes stamped T or earlier: a vote cast before the
//!   close and delivered after it still counts, one cast after it never does. Timestamps are the
//!   senders' own: a modified app can backdate a vote, which lets that one voter change their
//!   own single vote after the close, nothing more.
//! * The result is worked out from the stored votes and closes every time (`tally`), so late
//!   and out-of-order messages, and a history restored from the vault, give the same result.
//! * Votes that arrive before their poll are kept (bounded) until it arrives, for a week at
//!   most, or as long as the conversation's disappearing timer if it is shorter.
//! * The poll and its votes go together: deleted, expired (disappearing) or deleted for
//!   everyone, nothing of it stays. Forwarding sends the question and options as a new poll,
//!   without votes.
//!
//! Votes are not secret from the other people of the conversation: a vote is a message to all
//! of them (that is how every device gets the same result without trusting anyone to count).
//! The server learns nothing more than for a reaction. Anonymous polls are not offered: the
//! only honest way to hide votes from members would be to send them to the author alone, who
//! would then see them all and be trusted to publish the true counts.

use std::collections::BTreeMap;
use std::rc::Rc;

use rusqlite::{params, OptionalExtension};

use super::messages::{MessageRow, NewMessage};
use super::send::Job;
use super::Inner;
use crate::content::{DataMessage, Poll, PollOption, PollVote};
use crate::error::{CoreError, Result};
use crate::model::{Message, PollOptionView, PollSendRequest, PollView, PollVoter};
use crate::sanitize::clean_display_text;
use crate::util::{new_id, now_ms};

pub const MIN_OPTIONS: usize = 2;
pub const MAX_OPTIONS: usize = 12;
pub const MAX_QUESTION_CHARS: usize = 300;
pub const MAX_LABEL_CHARS: usize = 100;
pub const MAX_OPTION_ID_BYTES: usize = 32;
/// Vote messages kept per voter and poll (the latest ones; older ones no longer matter).
const MAX_EVENTS_PER_VOTER: i64 = 10;
/// Votes that arrived before their poll: how long they wait, and how many polls per
/// conversation may be waited for.
const PENDING_TTL_MS: i64 = 7 * 24 * 3600 * 1000;
const MAX_PENDING_PER_CONVERSATION: i64 = 100;
/// How often the expiry loop looks for votes that waited too long (also done whenever messages
/// expire, and before a new poll is waited for).
const PENDING_PURGE_EVERY_MS: i64 = 10 * 60 * 1000;
static LAST_PENDING_PURGE: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Whether the periodic look for votes that waited too long is due (and notes it as done).
pub(super) fn pending_purge_due(now: i64) -> bool {
    use std::sync::atomic::Ordering;
    let last = LAST_PENDING_PURGE.load(Ordering::Relaxed);
    now.saturating_sub(last) >= PENDING_PURGE_EVERY_MS && LAST_PENDING_PURGE.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
}

/// `poll_votes.vote_id` prefix of a close.
const CLOSE_PREFIX: &str = "close:";

fn valid_option_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_OPTION_ID_BYTES && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

fn clean_question(q: &str) -> String {
    let text: String = q.chars().filter(|c| *c == '\n' || !c.is_control()).take(MAX_QUESTION_CHARS).collect();
    text.trim().to_string()
}

/// A poll as it may be stored and shown, or None when it is not one (no question, too few or
/// too many options, an empty label, a duplicate or malformed id). For what we send and what we
/// receive alike.
pub fn sanitize(p: &Poll) -> Option<Poll> {
    let question = clean_question(&p.question);
    if question.is_empty() || !(MIN_OPTIONS..=MAX_OPTIONS).contains(&p.options.len()) {
        return None;
    }
    let mut options: Vec<PollOption> = Vec::with_capacity(p.options.len());
    for o in &p.options {
        let label = clean_display_text(&o.label, MAX_LABEL_CHARS).trim().to_string();
        if label.is_empty() || !valid_option_id(&o.id) || options.iter().any(|x| x.id == o.id) {
            return None;
        }
        options.push(PollOption { id: o.id.clone(), label });
    }
    Some(Poll { question, options, multi: p.multi })
}

/// The poll as a text message, for apps that do not know polls (and for search and export).
pub fn fallback_body(p: &Poll) -> String {
    let mut out = format!("📊 {}\n", p.question);
    for (i, o) in p.options.iter().enumerate() {
        out.push_str(&format!("\n{}. {}", i + 1, o.label));
    }
    out
}

/// A vote checked against its poll: the chosen ids, once each, in the poll's order. None: it
/// does not fit (an unknown option, or several in a single-choice poll).
pub fn clean_vote(p: &Poll, options: &[String]) -> Option<Vec<String>> {
    let mut chosen: Vec<String> = Vec::new();
    for id in options {
        if !p.options.iter().any(|o| o.id == *id) {
            return None;
        }
        if !chosen.contains(id) {
            chosen.push(id.clone());
        }
    }
    chosen.sort_by_key(|id| p.options.iter().position(|o| o.id == *id));
    if !p.multi && chosen.len() > 1 {
        return None;
    }
    Some(chosen)
}

/// A vote or a close as stored.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PollEvent {
    pub account: String,
    /// The message id of the vote, or "close:<message id>".
    pub id: String,
    /// The sender's timestamp (ms).
    pub at: i64,
    /// The chosen options (votes only).
    #[serde(default)]
    pub options: Vec<String>,
}

impl PollEvent {
    fn is_close(&self) -> bool {
        self.id.starts_with(CLOSE_PREFIX)
    }
}

/// The state of a poll from everything received for it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tally {
    /// When its author closed it (the earliest close of the author's).
    pub closed_at: Option<i64>,
    /// Each voter's current choice (voters who withdrew are not listed).
    pub votes: BTreeMap<String, Vec<String>>,
}

/// Works out the result of `poll`, written by `author`, from its votes and closes (in any order).
pub fn tally(poll: &Poll, author: &str, events: &[PollEvent]) -> Tally {
    let closed_at = events.iter().filter(|e| e.is_close() && e.account == author).map(|e| e.at).min();
    let mut latest: BTreeMap<&str, &PollEvent> = BTreeMap::new();
    for e in events.iter().filter(|e| !e.is_close()) {
        if closed_at.is_some_and(|t| e.at > t) || clean_vote(poll, &e.options).is_none() {
            continue;
        }
        let newer = match latest.get(e.account.as_str()) {
            Some(cur) => (e.at, e.id.as_str()) > (cur.at, cur.id.as_str()),
            None => true,
        };
        if newer {
            latest.insert(&e.account, e);
        }
    }
    let votes = latest
        .into_iter()
        .filter_map(|(a, e)| clean_vote(poll, &e.options).filter(|c| !c.is_empty()).map(|c| (a.to_string(), c)))
        .collect();
    Tally { closed_at, votes }
}

/// A poll as it is backed up with its message (engine/vault.rs).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VaultPoll {
    pub poll: Poll,
    #[serde(default)]
    pub events: Vec<PollEvent>,
}

impl Inner {
    /// The poll of a message (None for any other message, and while only votes arrived).
    pub(super) fn poll_of(&self, message_id: &str) -> Option<Poll> {
        let json: Option<String> = self
            .db
            .borrow()
            .conn
            .query_row("SELECT json FROM polls WHERE message_id = ?1", [message_id], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
            .flatten();
        serde_json::from_str(&json?).ok()
    }

    fn poll_events(&self, poll_id: &str) -> Vec<PollEvent> {
        let db = self.db.borrow();
        let Ok(mut st) = db.conn.prepare("SELECT account_id, vote_id, voted_at, options_json FROM poll_votes WHERE poll_id = ?1") else { return Vec::new() };
        st.query_map([poll_id], |r| {
            let options: String = r.get(3)?;
            Ok(PollEvent { account: r.get(0)?, id: r.get(1)?, at: r.get(2)?, options: serde_json::from_str(&options).unwrap_or_default() })
        })
        .and_then(|rows| rows.collect())
        .unwrap_or_default()
    }

    /// The result of the poll of a stored message.
    fn poll_tally(&self, row: &MessageRow) -> Option<(Poll, Tally)> {
        let poll = self.poll_of(&row.id)?;
        let t = tally(&poll, &row.sender_account_id, &self.poll_events(&row.id));
        Some((poll, t))
    }

    /// Records the poll of a message that was just stored. Votes that arrived before it, for
    /// the same conversation, are kept; anything held for another conversation is dropped.
    pub(super) fn store_poll(&self, message_id: &str, conv_id: &str, poll: &Poll) -> Result<()> {
        let db = self.db.borrow();
        let held: Option<String> = db.conn.query_row("SELECT conversation_id FROM polls WHERE message_id = ?1", [message_id], |r| r.get(0)).optional()?;
        if held.is_some_and(|c| c != conv_id) {
            db.conn.execute("DELETE FROM polls WHERE message_id = ?1", [message_id])?;
            db.conn.execute("DELETE FROM poll_votes WHERE poll_id = ?1", [message_id])?;
        }
        db.conn.execute(
            "INSERT INTO polls (message_id, conversation_id, json, created_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(message_id) DO UPDATE SET json = excluded.json WHERE polls.json IS NULL",
            params![message_id, conv_id, serde_json::to_string(poll)?, now_ms()],
        )?;
        Ok(())
    }

    /// Stores one vote or close (`event.id` unique per message); keeps the latest few per voter.
    fn store_poll_event(&self, poll_id: &str, e: &PollEvent) -> Result<bool> {
        let db = self.db.borrow();
        let n = db.conn.execute(
            "INSERT OR IGNORE INTO poll_votes (poll_id, account_id, vote_id, voted_at, options_json) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![poll_id, e.account, e.id, e.at, serde_json::to_string(&e.options)?],
        )?;
        db.conn.execute(
            "DELETE FROM poll_votes WHERE poll_id = ?1 AND account_id = ?2 AND vote_id NOT IN
               (SELECT vote_id FROM poll_votes WHERE poll_id = ?1 AND account_id = ?2 ORDER BY voted_at DESC, vote_id DESC LIMIT ?3)",
            params![poll_id, e.account, MAX_EVENTS_PER_VOTER],
        )?;
        Ok(n > 0)
    }

    /// Forgets the poll of a message and every vote and close held for it.
    pub(super) fn drop_poll(&self, message_id: &str) -> Result<()> {
        let db = self.db.borrow();
        db.conn.execute("DELETE FROM polls WHERE message_id = ?1", [message_id])?;
        db.conn.execute("DELETE FROM poll_votes WHERE poll_id = ?1", [message_id])?;
        Ok(())
    }

    /// Drops votes that waited too long for their poll (a week, or the conversation's
    /// disappearing timer when it is shorter).
    pub(super) fn purge_pending_polls(&self) -> Result<()> {
        let now = now_ms();
        let db = self.db.borrow();
        db.conn.execute(
            "DELETE FROM polls WHERE json IS NULL AND (created_at < ?1 OR created_at < ?2 - COALESCE(
                (SELECT disappearing_seconds * 1000 FROM conversations WHERE id = polls.conversation_id AND disappearing_seconds > 0), ?3))",
            params![now - PENDING_TTL_MS, now, PENDING_TTL_MS],
        )?;
        db.conn.execute("DELETE FROM poll_votes WHERE poll_id NOT IN (SELECT message_id FROM polls)", [])?;
        Ok(())
    }

    /// Where a received vote or close for `target` goes: Some(true) the poll is here, Some(false)
    /// it is not yet (held), None drop it (another conversation's message, not a poll, or too
    /// many held already).
    fn poll_target(&self, conv_id: &str, target: &str) -> Result<Option<bool>> {
        if let Some(row) = self.message_row(target)? {
            if row.conversation_id != conv_id || row.deleted {
                return Ok(None);
            }
            return Ok(self.poll_of(target).map(|_| true));
        }
        let held: Option<String> = self.db.borrow().conn.query_row("SELECT conversation_id FROM polls WHERE message_id = ?1", [target], |r| r.get(0)).optional()?;
        match held {
            Some(c) if c == conv_id => Ok(Some(false)),
            Some(_) => Ok(None),
            None => {
                self.purge_pending_polls()?;
                let db = self.db.borrow();
                let waiting: i64 = db.conn.query_row("SELECT COUNT(*) FROM polls WHERE conversation_id = ?1 AND json IS NULL", [conv_id], |r| r.get(0))?;
                if waiting >= MAX_PENDING_PER_CONVERSATION {
                    log::warn!("dropping a vote for a poll that is not here: too many waiting");
                    return Ok(None);
                }
                db.conn.execute(
                    "INSERT OR IGNORE INTO polls (message_id, conversation_id, json, created_at) VALUES (?1, ?2, NULL, ?3)",
                    params![target, conv_id, now_ms()],
                )?;
                Ok(Some(false))
            }
        }
    }

    fn poll_changed(&self, poll_id: &str) {
        if let Ok(Some(row)) = self.message_row(poll_id) {
            self.emit_message(poll_id, false);
            self.emit_conversation(&row.conversation_id);
            self.vault_put_message(poll_id);
        }
    }

    /// The poll of a message for the UI.
    pub(super) fn poll_view(&self, row: &MessageRow) -> Option<PollView> {
        if row.deleted {
            return None;
        }
        let (poll, t) = self.poll_tally(row)?;
        let me = self.me().unwrap_or_default();
        let name = |a: &str| if a == me { "You".to_string() } else { self.member_name(&row.conversation_id, a) };
        let options = poll
            .options
            .iter()
            .map(|o| {
                let voters: Vec<PollVoter> =
                    t.votes.iter().filter(|(_, c)| c.contains(&o.id)).map(|(a, _)| PollVoter { account_id: a.clone(), name: name(a) }).collect();
                PollOptionView { id: o.id.clone(), label: o.label.clone(), votes: voters.len(), voters }
            })
            .collect();
        Some(PollView {
            question: poll.question,
            multi: poll.multi,
            options,
            closed: t.closed_at.is_some(),
            closed_at: t.closed_at,
            voters: t.votes.len(),
            my_choice: t.votes.get(&me).cloned().unwrap_or_default(),
            mine: row.sender_account_id == me,
        })
    }

    /// The poll and its votes as backed up with the message.
    pub(super) fn vault_poll(&self, message_id: &str) -> Option<VaultPoll> {
        Some(VaultPoll { poll: self.poll_of(message_id)?, events: self.poll_events(message_id) })
    }

    /// A poll restored from the vault (merged with what is here: votes are only ever added).
    pub(super) fn restore_vault_poll(&self, message_id: &str, conv_id: &str, vp: &VaultPoll) -> Result<()> {
        let Some(poll) = sanitize(&vp.poll) else { return Ok(()) };
        self.store_poll(message_id, conv_id, &poll)?;
        for e in vp.events.iter().take(10_000) {
            let id_ok = crate::util::is_id(e.id.strip_prefix(CLOSE_PREFIX).unwrap_or(&e.id));
            if id_ok && crate::util::is_id(&e.account) && e.options.len() <= MAX_OPTIONS {
                self.store_poll_event(message_id, e)?;
            }
        }
        Ok(())
    }

    // --- commands -------------------------------------------------------------------------

    /// Sends a poll to a conversation (direct or group).
    pub async fn poll_send(self: &Rc<Self>, req: PollSendRequest) -> Result<Message> {
        let conv = self.conversation_row(&req.conversation_id)?;
        if let Some(peer) = &conv.peer_account_id {
            if self.is_bot(peer) {
                return Err(CoreError::invalid("bots receive text messages only"));
            }
        }
        self.check_can_send(&conv)?;
        let options = req.options.iter().enumerate().map(|(i, label)| PollOption { id: (i + 1).to_string(), label: label.clone() }).collect();
        let poll = sanitize(&Poll { question: req.question, options, multi: req.multi })
            .ok_or_else(|| CoreError::invalid("a poll needs a question and 2-12 options, none of them empty"))?;
        if let Some(r) = &req.reply_to {
            if self.message_row(r)?.is_none_or(|m| m.conversation_id != conv.id) {
                return Err(CoreError::invalid("quoted message not found"));
            }
        }
        self.accept_on_send(&conv.id)?;
        let session_id = self.session_for_send(&conv.id, None)?;
        let now = now_ms();
        if let Some(s) = &session_id {
            self.auto_title_session(&conv.id, s, &poll.question)?;
            self.announce_session_start(&conv.id, s, now)?;
        }
        let id = new_id();
        self.insert_message(NewMessage {
            id: id.clone(),
            conversation_id: conv.id.clone(),
            sender_account_id: self.me()?,
            sender_device: self.session()?.account.device_id,
            outgoing: true,
            body: Some(fallback_body(&poll)),
            attachments: vec![],
            location: None,
            contacts: vec![],
            mentions: vec![],
            reply_to_id: req.reply_to,
            forwarded: false,
            status: "pending".into(),
            sent_at: now,
            received_at: now,
            expires_in: conv.disappearing_seconds,
            expires_at: (conv.disappearing_seconds > 0).then(|| now + conv.disappearing_seconds * 1000),
            system: None,
            assistant: None,
            wants_human: false,
            assistant_meta: None,
            session_id,
        })?;
        self.store_poll(&id, &conv.id, &poll)?;
        if req.silent {
            self.mark_silent(&id)?;
        }
        self.assistant_on_human_outgoing(&conv.id);
        self.enqueue(&Job::Message { message_id: id.clone() })?;
        self.emit_conversation(&conv.id);
        self.get_message(&id)
    }

    /// Votes on a poll (replacing our earlier vote, on every device); no options withdraws it.
    pub fn poll_vote(self: &Rc<Self>, message_id: &str, options: &[String]) -> Result<Message> {
        let row = self.message_row(message_id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        let (poll, t) = self.poll_tally(&row).filter(|_| !row.deleted).ok_or_else(|| CoreError::invalid("this message is not a poll"))?;
        if t.closed_at.is_some() {
            return Err(CoreError::invalid("this poll is closed"));
        }
        let chosen = clean_vote(&poll, options).ok_or_else(|| CoreError::invalid("this is not a vote on the poll"))?;
        let conv = self.conversation_row(&row.conversation_id)?;
        self.check_can_send(&conv)?;
        self.accept_on_send(&conv.id)?;
        let now = now_ms();
        let dm = DataMessage {
            id: new_id(),
            sent_at: now,
            expire_timer: conv.disappearing_seconds,
            poll_vote: Some(PollVote { target_id: message_id.to_string(), options: chosen.clone() }),
            session: self.session_ref_for(&conv.id, self.session_for_send(&conv.id, None)?.as_deref()),
            ..Default::default()
        };
        self.store_poll_event(message_id, &PollEvent { account: self.me()?, id: dm.id.clone(), at: now, options: chosen })?;
        self.enqueue(&Job::Data { conversation_id: conv.id.clone(), data: dm })?;
        self.poll_changed(message_id);
        self.get_message(message_id)
    }

    /// Closes a poll of ours: no more votes, on any device.
    pub fn poll_close(&self, message_id: &str) -> Result<Message> {
        let row = self.message_row(message_id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        let (_, t) = self.poll_tally(&row).filter(|_| !row.deleted).ok_or_else(|| CoreError::invalid("this message is not a poll"))?;
        let me = self.me()?;
        if row.sender_account_id != me {
            return Err(CoreError::invalid("only the author closes a poll"));
        }
        if t.closed_at.is_some() {
            return Err(CoreError::invalid("this poll is closed"));
        }
        let conv = self.conversation_row(&row.conversation_id)?;
        let now = now_ms();
        let dm = DataMessage { id: new_id(), sent_at: now, expire_timer: conv.disappearing_seconds, poll_close: Some(message_id.to_string()), ..Default::default() };
        self.store_poll_event(message_id, &PollEvent { account: me, id: format!("{CLOSE_PREFIX}{}", dm.id), at: now, options: vec![] })?;
        self.enqueue(&Job::Data { conversation_id: conv.id, data: dm })?;
        self.poll_changed(message_id);
        self.get_message(message_id)
    }

    // --- received -------------------------------------------------------------------------

    /// `sender` (a member, or we on another device) voted on `v.target_id`.
    pub(super) fn apply_poll_vote(&self, conv_id: &str, sender: &str, vote_id: &str, v: &PollVote, sent_at: i64) -> Result<()> {
        let Some(here) = self.poll_target(conv_id, &v.target_id)? else { return Ok(()) };
        if here {
            let poll = self.poll_of(&v.target_id).expect("checked");
            if clean_vote(&poll, &v.options).is_none() {
                log::warn!("dropping a vote that does not fit its poll");
                return Ok(());
            }
        }
        let e = PollEvent { account: sender.to_string(), id: vote_id.to_string(), at: sent_at, options: v.options.clone() };
        if self.store_poll_event(&v.target_id, &e)? && here {
            self.poll_changed(&v.target_id);
        }
        Ok(())
    }

    /// `sender` closed the poll `target` (counted only when they are its author).
    pub(super) fn apply_poll_close(&self, conv_id: &str, sender: &str, close_id: &str, target: &str, sent_at: i64) -> Result<()> {
        let Some(here) = self.poll_target(conv_id, target)? else { return Ok(()) };
        if here && self.message_row(target)?.is_some_and(|r| r.sender_account_id != sender) {
            log::warn!("dropping a close of a poll from someone who did not write it");
            return Ok(());
        }
        let e = PollEvent { account: sender.to_string(), id: format!("{CLOSE_PREFIX}{close_id}"), at: sent_at, options: vec![] };
        if self.store_poll_event(target, &e)? && here {
            self.poll_changed(target);
        }
        Ok(())
    }
}

/// Receive-side limits of the poll fields (engine/receive.rs `limit_incoming`): a poll that does
/// not hold is dropped and its text stays an ordinary message. Returns false when the message
/// must be dropped (a malformed vote or close).
pub(super) fn limit_poll_fields(dm: &mut DataMessage) -> bool {
    let plain = dm.attachments.is_empty() && !dm.view_once && dm.location.is_none() && dm.contacts.is_empty() && dm.prompt.is_none();
    dm.poll = dm.poll.as_ref().filter(|_| plain).and_then(sanitize);
    if let Some(p) = &dm.poll {
        if dm.body.as_deref().is_none_or(|b| b.trim().is_empty()) {
            dm.body = Some(fallback_body(p));
        }
    }
    let vote_ok = dm.poll_vote.as_ref().is_none_or(|v| {
        crate::util::is_id(&v.target_id) && v.options.len() <= MAX_OPTIONS && v.options.iter().all(|o| valid_option_id(o))
    });
    vote_ok && dm.poll_close.as_deref().is_none_or(crate::util::is_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poll(multi: bool) -> Poll {
        sanitize(&Poll {
            question: "Lunch?".into(),
            options: vec![PollOption { id: "1".into(), label: "Pizza".into() }, PollOption { id: "2".into(), label: "Soup".into() }, PollOption { id: "3".into(), label: "Salad".into() }],
            multi,
        })
        .unwrap()
    }

    fn vote(account: &str, id: &str, at: i64, options: &[&str]) -> PollEvent {
        PollEvent { account: account.into(), id: id.into(), at, options: options.iter().map(|s| s.to_string()).collect() }
    }

    fn close(account: &str, at: i64) -> PollEvent {
        PollEvent { account: account.into(), id: format!("{CLOSE_PREFIX}c{at}"), at, options: vec![] }
    }

    fn votes(t: &Tally) -> Vec<(&str, Vec<&str>)> {
        t.votes.iter().map(|(a, c)| (a.as_str(), c.iter().map(String::as_str).collect())).collect()
    }

    #[test]
    fn polls_are_checked() {
        let opt = |id: &str, label: &str| PollOption { id: id.into(), label: label.into() };
        let p = |options: Vec<PollOption>| Poll { question: "Q?".into(), options, multi: false };
        assert!(sanitize(&p(vec![opt("1", "A")])).is_none(), "one option is not a poll");
        assert!(sanitize(&p((0..13).map(|i| opt(&i.to_string(), "x")).collect())).is_none(), "13 options");
        assert!(sanitize(&p((0..12).map(|i| opt(&i.to_string(), "x")).collect())).is_some(), "12 options");
        assert!(sanitize(&p(vec![opt("1", "A"), opt("1", "B")])).is_none(), "duplicate id");
        assert!(sanitize(&p(vec![opt("1", "A"), opt("2", " \u{202e} ")])).is_none(), "empty label");
        assert!(sanitize(&p(vec![opt("1", "A"), opt("../x", "B")])).is_none(), "malformed id");
        assert!(sanitize(&Poll { question: " \n".into(), ..p(vec![opt("1", "A"), opt("2", "B")]) }).is_none(), "no question");
        let long = sanitize(&Poll { question: "q".repeat(500), options: vec![opt("1", &"l".repeat(300)), opt("2", "B")], multi: true }).unwrap();
        assert_eq!((long.question.chars().count(), long.options[0].label.chars().count()), (MAX_QUESTION_CHARS, MAX_LABEL_CHARS));
        assert_eq!(fallback_body(&poll(false)), "📊 Lunch?\n\n1. Pizza\n2. Soup\n3. Salad");
    }

    #[test]
    fn votes_fit_the_poll() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let single = poll(false);
        assert_eq!(clean_vote(&single, &ids(&["2"])), Some(ids(&["2"])));
        assert_eq!(clean_vote(&single, &ids(&[])), Some(ids(&[])), "withdrawn");
        assert!(clean_vote(&single, &ids(&["1", "2"])).is_none(), "one choice only");
        assert!(clean_vote(&single, &ids(&["9"])).is_none(), "unknown option");
        assert_eq!(clean_vote(&poll(true), &ids(&["3", "1", "3"])), Some(ids(&["1", "3"])), "poll order, once each");
    }

    /// The latest vote of each voter counts, whatever order the votes came in, across the
    /// voter's devices; equal timestamps are settled by the message id.
    #[test]
    fn latest_vote_wins_in_any_order() {
        let p = poll(false);
        let events = vec![vote("ana", "a1", 10, &["1"]), vote("ana", "a2", 30, &["2"]), vote("ana", "a3", 20, &["3"]), vote("bob", "b1", 15, &["1"])];
        let expected = vec![("ana", vec!["2"]), ("bob", vec!["1"])];
        let mut shuffled = events.clone();
        for _ in 0..events.len() {
            shuffled.rotate_left(1);
            assert_eq!(votes(&tally(&p, "ana", &shuffled)), expected);
            shuffled.reverse();
            assert_eq!(votes(&tally(&p, "ana", &shuffled)), expected);
        }
        let tie = vec![vote("cris", "x2", 5, &["3"]), vote("cris", "x1", 5, &["1"])];
        assert_eq!(votes(&tally(&p, "ana", &tie)), vec![("cris", vec!["3"])]);
    }

    #[test]
    fn a_withdrawn_vote_is_no_vote() {
        let p = poll(true);
        let t = tally(&p, "ana", &[vote("bob", "b1", 1, &["1", "2"]), vote("bob", "b2", 2, &[])]);
        assert!(t.votes.is_empty());
        let t = tally(&p, "ana", &[vote("bob", "b1", 1, &["1", "2"]), vote("bob", "b2", 2, &[]), vote("bob", "b3", 3, &["3"])]);
        assert_eq!(votes(&t), vec![("bob", vec!["3"])]);
    }

    /// Closed at T: votes stamped up to T count (even when they arrive after the close), later
    /// ones never; a voter's vote before the close stays when they change it after.
    #[test]
    fn close_stops_later_votes() {
        let p = poll(false);
        let events = vec![
            vote("bob", "b1", 10, &["1"]),
            close("ana", 50),
            vote("bob", "b2", 60, &["2"]),   // after the close: Bob's earlier vote stays
            vote("cris", "c1", 40, &["3"]),  // cast before the close, delivered after it
            vote("dan", "d1", 70, &["2"]),   // after the close
        ];
        let t = tally(&p, "ana", &events);
        assert_eq!(t.closed_at, Some(50));
        assert_eq!(votes(&t), vec![("bob", vec!["1"]), ("cris", vec!["3"])]);
        // The earliest of the author's closes counts (two devices closed it).
        let t = tally(&p, "ana", &[close("ana", 80), vote("bob", "b1", 60, &["1"]), close("ana", 55)]);
        assert_eq!((t.closed_at, t.votes.len()), (Some(55), 0));
    }

    /// Only the author closes a poll; a close from anyone else changes nothing.
    #[test]
    fn only_the_author_closes() {
        let p = poll(false);
        let t = tally(&p, "ana", &[close("bob", 5), vote("cris", "c1", 10, &["1"])]);
        assert_eq!(t.closed_at, None);
        assert_eq!(votes(&t), vec![("cris", vec!["1"])]);
    }

    /// A vote that does not fit (held before the poll arrived) is not counted, and does not
    /// replace the voter's valid vote.
    #[test]
    fn votes_that_do_not_fit_are_ignored() {
        let p = poll(false);
        let t = tally(&p, "ana", &[vote("bob", "b1", 1, &["2"]), vote("bob", "b2", 2, &["1", "2"]), vote("bob", "b3", 3, &["7"])]);
        assert_eq!(votes(&t), vec![("bob", vec!["2"])]);
    }

    #[test]
    fn received_poll_fields_are_limited() {
        let id = "0b0e7a52-2f1c-4c58-9d1e-5a1d4a1f0c11";
        let mut dm = DataMessage { id: id.into(), poll: Some(poll(false)), sent_at: 1, ..Default::default() };
        assert!(limit_poll_fields(&mut dm));
        assert_eq!(dm.body.as_deref(), Some("📊 Lunch?\n\n1. Pizza\n2. Soup\n3. Salad"), "a poll always has its text");
        let mut dm = DataMessage { id: id.into(), poll: Some(poll(false)), location: Some(crate::model::Location { lat: 1.0, lng: 2.0, name: None, address: None }), sent_at: 1, ..Default::default() };
        assert!(limit_poll_fields(&mut dm) && dm.poll.is_none(), "a poll is a message of its own");
        let mut dm = DataMessage { id: id.into(), poll_vote: Some(PollVote { target_id: "../x".into(), options: vec![] }), ..Default::default() };
        assert!(!limit_poll_fields(&mut dm));
        let mut dm = DataMessage { id: id.into(), poll_vote: Some(PollVote { target_id: id.into(), options: vec!["1".into(); 13] }), ..Default::default() };
        assert!(!limit_poll_fields(&mut dm));
        let mut dm = DataMessage { id: id.into(), poll_close: Some("x".into()), ..Default::default() };
        assert!(!limit_poll_fields(&mut dm));
    }

    /// Apps from before polls read the same messages: a poll is a text message, and a vote or a
    /// close has no text (such apps drop a message with nothing to show).
    #[test]
    fn older_apps_read_polls_as_text_and_drop_votes() {
        #[derive(serde::Deserialize)]
        struct OldDataMessage {
            body: Option<String>,
            #[serde(default)]
            attachments: Vec<serde_json::Value>,
        }
        let p = poll(false);
        let dm = DataMessage { id: "m".into(), body: Some(fallback_body(&p)), poll: Some(p), sent_at: 7, ..Default::default() };
        let old: OldDataMessage = serde_json::from_str(&serde_json::to_string(&dm).unwrap()).unwrap();
        assert_eq!(old.body.as_deref(), Some("📊 Lunch?\n\n1. Pizza\n2. Soup\n3. Salad"));
        let v = DataMessage { id: "v".into(), poll_vote: Some(PollVote { target_id: "m".into(), options: vec!["1".into()] }), sent_at: 8, ..Default::default() };
        let old: OldDataMessage = serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        assert!(old.body.is_none() && old.attachments.is_empty());
        let plain = serde_json::to_string(&DataMessage { id: "m".into(), body: Some("hi".into()), sent_at: 7, ..Default::default() }).unwrap();
        assert!(!plain.contains("poll"), "{plain}");
    }
}
