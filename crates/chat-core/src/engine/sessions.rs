//! Sessions in direct conversations: one contact, one chat in the list, and inside it separate
//! threads ("sessions") that the owner starts, names, pins and switches between, the way one
//! talks to an AI agent about one thing at a time.
//!
//! Only the side that turned sessions on (the owner) has them. Every message it sends carries
//! the session it belongs to (`DataMessage.session`: id and title), end-to-end encrypted. The
//! other side stores that id on the message and shows an ordinary conversation; its replies
//! echo the id of the latest session it heard from (`session: { id }`), so they land in the
//! right session at the owner's side. An agent (crates/dialog-agent) sees the id and title of
//! each message's session and may propose a title (`DataMessage.session_title`), which the
//! owner's devices apply unless the owner typed one.
//!
//! Rules:
//! * direct conversations with ordinary accounts only (not groups, not Bot API bots);
//! * messages from before sessions were turned on form the legacy session ("Earlier
//!   conversation"); nothing is ever deleted, turning sessions off shows everything as one
//!   chat again, turning them on brings the sessions back;
//! * an incoming message goes to the session it names when that session is ours, else to
//!   the current one; with sessions on, everything we send goes to the current session;
//! * a title the owner typed (`title_source` "user") is never overwritten.
//!
//! Our own devices are kept in step with `SyncMessage::Sessions`, the whole state of the
//! conversation's sessions after every change. Apps from before sessions cannot decode that
//! variant and drop it (receive.rs, "undecodable content"); the new fields of
//! `DataMessage` are unknown fields to them, which serde ignores.

use std::rc::Rc;

use rusqlite::{params, OptionalExtension};

use super::conversations::ConversationRow;
use super::messages::MessageRow;
use super::send::Job;
use super::Inner;
use crate::content::{Content, DataMessage, SessionRef, SessionTitle, SessionsState, SyncMessage, SyncedSession};
use crate::error::{CoreError, Result};
use crate::model::{Conversation, Session as ChatSession};
use crate::sanitize::clean_display_text;
use crate::util::{is_id, new_id, now_ms};

/// Sessions one conversation may have.
pub const MAX_SESSIONS: i64 = 500;
/// Longest title, in characters.
pub const MAX_TITLE_CHARS: usize = 80;
/// Automatic titles are cut to this many characters (on a word boundary, with "…").
pub const AUTO_TITLE_CHARS: usize = 38;
/// Longest snippet shown in the sessions list.
const SNIPPET_CHARS: usize = 120;

const TITLE_SOURCES: [&str; 3] = ["auto", "agent", "user"];

/// Which messages of a conversation `get_messages` returns.
pub(super) enum SessionFilter {
    All,
    /// Those of one session.
    Only(String),
    /// Those of the legacy session (its id): its own and those in none of our sessions.
    Legacy(String),
}

/// A title as it may be stored (None: nothing left).
pub fn clean_title(t: &str) -> Option<String> {
    let t: String = clean_display_text(&t.split_whitespace().collect::<Vec<_>>().join(" "), MAX_TITLE_CHARS);
    (!t.is_empty()).then_some(t)
}

/// The title made from the first text of a session: one line, at most `AUTO_TITLE_CHARS`
/// characters, cut on a word boundary with "…".
pub fn auto_title(text: &str) -> Option<String> {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = clean_display_text(&one_line, usize::MAX);
    if clean.is_empty() {
        return None;
    }
    let chars: Vec<char> = clean.chars().collect();
    if chars.len() <= AUTO_TITLE_CHARS {
        return Some(clean);
    }
    let head: String = chars[..AUTO_TITLE_CHARS].iter().collect();
    // On a word boundary when the cut falls inside a word (unless the first word is longer
    // than the whole title).
    let cut = if chars[AUTO_TITLE_CHARS].is_whitespace() {
        head.trim_end().to_string()
    } else {
        match head.rfind(' ') {
            Some(i) if i > 0 => head[..i].trim_end().to_string(),
            _ => head,
        }
    };
    let cut = cut.trim_end_matches([',', ';', ':', '-', '–', '—']).trim_end().to_string();
    Some(format!("{cut}…"))
}

/// The first line of a text, cut for the sessions list.
fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let mut s = clean_display_text(line, SNIPPET_CHARS);
    if line.chars().count() > SNIPPET_CHARS {
        s.push('…');
    }
    Some(s)
}

/// Lower-cased, one character for one (so positions in the result are positions in `s`).
fn fold(s: &str) -> Vec<char> {
    s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
}

fn find_chars(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == *needle)
}

/// The text around a match of `query` (folded) in `text`, or None when it does not match.
fn snippet_around(text: &str, query: &[char]) -> Option<String> {
    let chars: Vec<char> = text.chars().map(|c| if c.is_whitespace() { ' ' } else { c }).collect();
    let at = find_chars(&fold(&chars.iter().collect::<String>()), query)?;
    const BEFORE: usize = 30;
    const AFTER: usize = 70;
    let start = at.saturating_sub(BEFORE);
    let end = (at + query.len() + AFTER).min(chars.len());
    let mut s = String::new();
    if start > 0 {
        s.push('…');
    }
    s.push_str(chars[start..end].iter().collect::<String>().trim());
    if end < chars.len() {
        s.push('…');
    }
    Some(clean_display_text(&s, usize::MAX))
}

#[derive(Debug, Clone)]
pub(super) struct SessionRow {
    id: String,
    conversation_id: String,
    title: String,
    title_source: String,
    pinned: bool,
    legacy: bool,
    created_at: i64,
    changed_at: i64,
    /// A tombstone (`session_delete`).
    deleted: bool,
    /// The legacy session: its messages sent up to this time were deleted.
    cleared_at: i64,
}

const SESSION_COLUMNS: &str = "id, conversation_id, title, title_source, pinned, legacy, created_at, changed_at, deleted, cleared_at";

fn session_from_row(r: &rusqlite::Row) -> rusqlite::Result<SessionRow> {
    Ok(SessionRow {
        id: r.get(0)?,
        conversation_id: r.get(1)?,
        title: r.get(2)?,
        title_source: r.get(3)?,
        pinned: r.get(4)?,
        legacy: r.get(5)?,
        created_at: r.get(6)?,
        changed_at: r.get(7)?,
        deleted: r.get(8)?,
        cleared_at: r.get(9)?,
    })
}

/// The sessions columns of a conversation.
struct ConvSessions {
    enabled: bool,
    current: Option<String>,
    off_at: Option<i64>,
    changed_at: i64,
}

/// Counts of the messages of a session.
struct Stats {
    count: i64,
    latest: Option<i64>,
    unread: i64,
}

/// Messages that belong to none of our sessions of conversation ?1 (with sessions on: the
/// legacy session's).
const ORPHAN: &str = "(session_id IS NULL OR session_id NOT IN (SELECT id FROM chat_sessions WHERE conversation_id = ?1 AND deleted = 0))";

impl Inner {
    // --- state ------------------------------------------------------------------------------

    fn conv_sessions(&self, conv_id: &str) -> Result<ConvSessions> {
        Ok(self.db.borrow().conn.query_row(
            "SELECT sessions_enabled, session_current, sessions_off_at, sessions_changed_at FROM conversations WHERE id = ?1",
            [conv_id],
            |r| Ok(ConvSessions { enabled: r.get(0)?, current: r.get(1)?, off_at: r.get(2)?, changed_at: r.get(3)? }),
        )?)
    }

    fn sessions_enabled(&self, conv_id: &str) -> bool {
        self.conv_sessions(conv_id).map(|c| c.enabled).unwrap_or(false)
    }

    /// Our sessions of a conversation (not the deleted ones).
    fn session_rows(&self, conv_id: &str) -> Result<Vec<SessionRow>> {
        Ok(self.all_session_rows(conv_id)?.into_iter().filter(|s| !s.deleted).collect())
    }

    /// With the tombstones of deleted sessions.
    fn all_session_rows(&self, conv_id: &str) -> Result<Vec<SessionRow>> {
        let db = self.db.borrow();
        let mut st = db.conn.prepare(&format!("SELECT {SESSION_COLUMNS} FROM chat_sessions WHERE conversation_id = ?1"))?;
        let rows = st.query_map([conv_id], session_from_row)?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    fn session_row(&self, id: &str) -> Result<Option<SessionRow>> {
        Ok(self
            .db
            .borrow()
            .conn
            .query_row(&format!("SELECT {SESSION_COLUMNS} FROM chat_sessions WHERE id = ?1"), [id], session_from_row)
            .optional()?)
    }

    /// One of our sessions of this conversation (not a deleted one).
    pub(super) fn own_session(&self, conv_id: &str, id: &str) -> Option<SessionRow> {
        self.session_row(id).ok().flatten().filter(|s| s.conversation_id == conv_id && !s.deleted)
    }

    pub(super) fn is_peer_session(&self, conv_id: &str, id: &str) -> bool {
        self.db
            .borrow()
            .conn
            .query_row("SELECT 1 FROM peer_sessions WHERE conversation_id = ?1 AND session_id = ?2", params![conv_id, id], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    fn session_count(&self, conv_id: &str) -> Result<i64> {
        Ok(self.db.borrow().conn.query_row("SELECT COUNT(*) FROM chat_sessions WHERE conversation_id = ?1 AND deleted = 0", [conv_id], |r| r.get(0))?)
    }

    fn legacy_session(&self, conv_id: &str) -> Option<String> {
        self.db
            .borrow()
            .conn
            .query_row("SELECT id FROM chat_sessions WHERE conversation_id = ?1 AND legacy = 1 AND deleted = 0 ORDER BY created_at LIMIT 1", [conv_id], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// Sessions are possible here: a direct conversation with an ordinary account.
    fn check_sessions_allowed(&self, conv: &ConversationRow) -> Result<()> {
        let Some(peer) = &conv.peer_account_id else {
            return Err(CoreError::invalid("sessions are for direct conversations only"));
        };
        if self.is_bot(peer) {
            return Err(CoreError::invalid("bots have no sessions"));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_session(&self, conv_id: &str, id: &str, title: &str, title_source: &str, legacy: bool, created_at: i64, changed_at: i64) -> Result<()> {
        self.db.borrow().conn.execute(
            "INSERT OR IGNORE INTO chat_sessions (id, conversation_id, title, title_source, pinned, legacy, created_at, changed_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7)",
            params![id, conv_id, title, title_source, legacy, created_at, changed_at],
        )?;
        Ok(())
    }

    fn new_empty_session(&self, conv_id: &str) -> Result<String> {
        if self.session_count(conv_id)? >= MAX_SESSIONS {
            return Err(CoreError::invalid("a conversation has at most 500 sessions"));
        }
        let id = new_id();
        let now = now_ms();
        self.insert_session(conv_id, &id, "", "auto", false, now, now)?;
        Ok(id)
    }

    fn set_current(&self, conv_id: &str, id: &str, at: i64) -> Result<()> {
        self.db.borrow().conn.execute(
            "UPDATE conversations SET session_current = ?2, sessions_changed_at = MAX(sessions_changed_at, ?3) WHERE id = ?1",
            params![conv_id, id, at],
        )?;
        Ok(())
    }

    fn session_has_messages(&self, conv_id: &str, s: &SessionRow) -> Result<bool> {
        let db = self.db.borrow();
        let sql = if s.legacy {
            format!("SELECT 1 FROM messages WHERE conversation_id = ?1 AND (session_id = ?2 OR {ORPHAN}) LIMIT 1")
        } else {
            "SELECT 1 FROM messages WHERE conversation_id = ?1 AND session_id = ?2 LIMIT 1".to_string()
        };
        Ok(db.conn.query_row(&sql, params![conv_id, s.id], |_| Ok(())).optional()?.is_some())
    }

    /// Removes a session that has no messages (one that stopped being current).
    fn drop_if_empty(&self, conv_id: &str, id: &str) -> Result<()> {
        if let Some(s) = self.own_session(conv_id, id) {
            if !self.session_has_messages(conv_id, &s)? {
                self.db.borrow().conn.execute("DELETE FROM chat_sessions WHERE id = ?1 AND deleted = 0", [id])?;
            }
        }
        Ok(())
    }

    /// The current session, made when there is none (sessions must be on).
    fn ensure_current(&self, conv_id: &str) -> Result<String> {
        let c = self.conv_sessions(conv_id)?;
        if let Some(cur) = c.current.filter(|cur| self.own_session(conv_id, cur).is_some()) {
            return Ok(cur);
        }
        let id = self.new_empty_session(conv_id)?;
        self.set_current(conv_id, &id, now_ms())?;
        Ok(id)
    }

    /// Turns sessions on here (the command, or the state of another device of ours).
    /// `current`: the session to make current, when known. Messages that came while sessions
    /// were off go to the current session; older ones in none of our sessions form the
    /// legacy session.
    fn turn_on(&self, conv_id: &str, current: Option<String>, at: i64) -> Result<()> {
        let c = self.conv_sessions(conv_id)?;
        let first = self.session_count(conv_id)? == 0;
        let has_orphans = |inner: &Inner| -> Result<bool> {
            Ok(inner
                .db
                .borrow()
                .conn
                .query_row(&format!("SELECT 1 FROM messages WHERE conversation_id = ?1 AND {ORPHAN} LIMIT 1"), [conv_id], |_| Ok(()))
                .optional()?
                .is_some())
        };
        let current = current.filter(|s| self.own_session(conv_id, s).is_some());
        let current = if first && current.is_none() {
            let now = now_ms();
            let id = new_id();
            if has_orphans(self)? {
                // Everything so far becomes "Earlier conversation".
                self.insert_session(conv_id, &id, "", "auto", true, now, now)?;
            } else {
                self.insert_session(conv_id, &id, "", "auto", false, now, now)?;
            }
            id
        } else {
            match current.or_else(|| c.current.clone().filter(|s| self.own_session(conv_id, s).is_some())) {
                Some(s) => s,
                None => self.new_empty_session(conv_id)?,
            }
        };
        if let Some(off) = c.off_at {
            // Written while sessions were off: the conversation went on in the current session.
            self.db.borrow().conn.execute(
                &format!("UPDATE messages SET session_id = ?2 WHERE conversation_id = ?1 AND {ORPHAN} AND received_at >= ?3"),
                params![conv_id, current, off],
            )?;
        }
        if self.legacy_session(conv_id).is_none() && has_orphans(self)? {
            // Messages in none of our sessions (restored from the backup, or from before a
            // device of ours learned of sessions): they need a session to be seen in.
            let now = now_ms();
            self.insert_session(conv_id, &new_id(), "", "auto", true, now.min(at), now)?;
        }
        if let Some(old) = c.current.filter(|o| *o != current) {
            self.drop_if_empty(conv_id, &old)?;
        }
        self.db.borrow().conn.execute(
            "UPDATE conversations SET sessions_enabled = 1, session_current = ?2, sessions_changed_at = ?3 WHERE id = ?1",
            params![conv_id, current, at],
        )?;
        Ok(())
    }

    /// `off_at`: when, by this device's clock (messages received from then on continue the
    /// current session when sessions come back); `at`: the change's stamp.
    fn turn_off(&self, conv_id: &str, off_at: i64, at: i64) -> Result<()> {
        self.db.borrow().conn.execute(
            "UPDATE conversations SET sessions_enabled = 0, sessions_off_at = ?2, sessions_changed_at = ?3 WHERE id = ?1",
            params![conv_id, off_at, at],
        )?;
        Ok(())
    }

    // --- what the rest of the engine asks ------------------------------------------------------

    /// The session for a message made here that is not sent (a notice): the current one while
    /// sessions are on.
    pub(super) fn session_for_local(&self, conv_id: &str) -> Option<String> {
        if !self.sessions_enabled(conv_id) {
            return None;
        }
        self.ensure_current(conv_id).map_err(|e| log::warn!("current session: {e}")).ok()
    }

    /// The session of a message we send: `explicit` (one of ours, or one the peer used here),
    /// else our current session while sessions are on, else the peer's session we answer (the
    /// session of their latest message, when it is theirs).
    pub(super) fn session_for_send(&self, conv_id: &str, explicit: Option<&str>) -> Result<Option<String>> {
        let conv = self.conversation_row(conv_id)?;
        if conv.peer_account_id.is_none() {
            if explicit.is_some() {
                return Err(CoreError::invalid("sessions are for direct conversations only"));
            }
            return Ok(None);
        }
        if let Some(s) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
            if self.own_session(conv_id, s).is_some() || self.is_peer_session(conv_id, s) {
                return Ok(Some(s.to_string()));
            }
            return Err(CoreError::not_found("no such session in this conversation"));
        }
        if self.sessions_enabled(conv_id) {
            return Ok(Some(self.ensure_current(conv_id)?));
        }
        let latest: Option<Option<String>> = self
            .db
            .borrow()
            .conn
            .query_row(
                "SELECT session_id FROM messages WHERE conversation_id = ?1 AND outgoing = 0 AND kind != 'system'
                 ORDER BY received_at DESC, rowid DESC LIMIT 1",
                [conv_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(latest.flatten().filter(|s| self.is_peer_session(conv_id, s) && self.own_session(conv_id, s).is_none()))
    }

    /// The session reference sent with a message of ours in session `sid`.
    pub(super) fn session_ref_for(&self, conv_id: &str, sid: Option<&str>) -> Option<SessionRef> {
        let sid = sid?;
        match self.own_session(conv_id, sid) {
            Some(s) => Some(SessionRef { id: s.id, title: Some(s.title).filter(|t| !t.is_empty()) }),
            None => Some(SessionRef { id: sid.to_string(), title: None }),
        }
    }

    pub(super) fn session_ref_of(&self, row: &MessageRow) -> Option<SessionRef> {
        self.session_ref_for(&row.conversation_id, row.session_id.as_deref())
    }

    /// The filter for `get_messages` with a session id.
    pub(super) fn session_filter(&self, conv_id: &str, sid: &str) -> Result<SessionFilter> {
        Ok(match self.own_session(conv_id, sid) {
            Some(s) if s.legacy => SessionFilter::Legacy(s.id),
            _ => SessionFilter::Only(sid.to_string()),
        })
    }

    /// The current session's filter while sessions are on.
    pub(super) fn current_session_filter(&self, conv_id: &str) -> Result<Option<SessionFilter>> {
        let c = self.conv_sessions(conv_id)?;
        if !c.enabled {
            return Ok(None);
        }
        let Some(cur) = c.current else { return Ok(None) };
        Ok(Some(self.session_filter(conv_id, &cur)?))
    }

    /// `mark_read` with sessions on: the messages of one session only.
    pub(super) fn mark_session_read(&self, conv_id: &str, filter: &SessionFilter) -> Result<()> {
        let (cond, sid) = match filter {
            SessionFilter::All => (String::new(), String::new()),
            SessionFilter::Only(s) => (" AND session_id = ?2".to_string(), s.clone()),
            SessionFilter::Legacy(s) => (format!(" AND (session_id = ?2 OR {ORPHAN})"), s.clone()),
        };
        let unread: Vec<(String, String, String)> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(&format!(
                "SELECT id, sender_account_id, kind FROM messages WHERE conversation_id = ?1 AND outgoing = 0 AND read_local = 0{cond}"
            ))?;
            let rows = if sid.is_empty() {
                st.query_map(params![conv_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?
            } else {
                st.query_map(params![conv_id, sid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?
            };
            rows
        };
        for (id, _, _) in &unread {
            self.db.borrow().conn.execute("UPDATE messages SET read_local = 1 WHERE id = ?1", [id])?;
            self.start_expiry_timers("id = ?1", id)?;
        }
        self.recount_unread(conv_id)?;
        if !unread.is_empty() {
            self.emit_sessions_changed(conv_id);
        }
        let unread = unread.into_iter().filter(|(_, _, k)| k != "system").map(|(i, s, _)| (i, s)).collect();
        self.after_mark_read(conv_id, unread)
    }

    /// The first outgoing text of an untitled session names it.
    pub(super) fn auto_title_session(&self, conv_id: &str, sid: &str, text: &str) -> Result<()> {
        let Some(s) = self.own_session(conv_id, sid) else { return Ok(()) };
        if s.legacy || !s.title.is_empty() {
            return Ok(());
        }
        let Some(title) = auto_title(text) else { return Ok(()) };
        self.db.borrow().conn.execute(
            "UPDATE chat_sessions SET title = ?2, title_source = 'auto', changed_at = ?3 WHERE id = ?1 AND title = ''",
            params![sid, title, now_ms()],
        )?;
        self.sessions_changed(conv_id, true);
        self.emit_conversation(conv_id);
        Ok(())
    }

    /// Before the first message we send in a new session (not the legacy one) of a
    /// conversation with earlier messages: tells the peer's app, so that an app from before
    /// sessions clears the chat and shows the new session alone (an app that knows sessions
    /// ignores it and keeps one continuous chat). Only to the peer: never to our own devices,
    /// where an older app would delete the messages and, through the vault, our sessions.
    /// `sent_at`: the new message's; the peer clears what it stored as sent before it.
    pub(super) fn announce_session_start(&self, conv_id: &str, sid: &str, sent_at: i64) -> Result<()> {
        let conv = self.conversation_row(conv_id)?;
        let Some(peer) = conv.peer_account_id.clone() else { return Ok(()) };
        let Some(s) = self.own_session(conv_id, sid) else { return Ok(()) };
        if s.legacy || !self.sessions_enabled(conv_id) || self.me().ok().as_deref() == Some(peer.as_str()) || self.is_bot(&peer) || self.is_blocked(&peer) {
            return Ok(());
        }
        let key = format!("session_announced:{sid}");
        if self.db.borrow().kv_get(&key)?.is_some() {
            return Ok(());
        }
        let (ours, earlier): (i64, i64) = self.db.borrow().conn.query_row(
            "SELECT COALESCE(SUM(CASE WHEN session_id = ?2 AND outgoing = 1 THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN session_id IS NOT ?2 AND sent_at < ?3 THEN 1 ELSE 0 END), 0)
             FROM messages WHERE conversation_id = ?1",
            params![conv_id, sid, sent_at],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        self.db.borrow().kv_set_json(&key, &true)?;
        if ours > 0 || earlier == 0 {
            return Ok(()); // not the first message of the session, or nothing to clear
        }
        // Queued before the message itself (the outbox keeps the order), so it arrives first;
        // `before` stops short of the new message.
        self.enqueue(&Job::Account { account_id: peer, content: Content::ConversationWiped { before: sent_at - 1, peer: None, session: Some(sid.to_string()) } })
    }

    pub(super) fn emit_sessions_changed(&self, conv_id: &str) {
        self.emit("sessions_changed", &serde_json::json!({ "conversation_id": conv_id }));
    }

    /// After a change: the event, and (`sync`) the new state to our other devices.
    fn sessions_changed(&self, conv_id: &str, sync: bool) {
        self.emit_sessions_changed(conv_id);
        if sync {
            if let Err(e) = self.sync_sessions(conv_id) {
                log::warn!("syncing sessions: {e}");
            }
        }
    }

    /// A message was stored in session `sid` (the list's counts and order changed).
    pub(super) fn on_session_message(&self, conv_id: &str, sid: Option<&str>) {
        if sid.is_some() {
            self.on_sessions_counts_changed(conv_id);
        }
    }

    /// Messages of the conversation were read (or arrived): the list's unread counts changed.
    pub(super) fn on_sessions_counts_changed(&self, conv_id: &str) {
        if self.sessions_enabled(conv_id) {
            self.emit_sessions_changed(conv_id);
        }
    }

    fn sessions_state(&self, conv_id: &str) -> Result<SessionsState> {
        let c = self.conv_sessions(conv_id)?;
        let mut sessions: Vec<SyncedSession> = self
            .all_session_rows(conv_id)?
            .into_iter()
            .map(|s| SyncedSession {
                id: s.id,
                title: if s.deleted { String::new() } else { s.title },
                title_source: s.title_source,
                pinned: s.pinned && !s.deleted,
                legacy: s.legacy,
                created_at: s.created_at,
                changed_at: s.changed_at,
                deleted: s.deleted,
                cleared_at: s.cleared_at,
            })
            .collect();
        sessions.sort_by_key(|s| s.created_at);
        Ok(SessionsState { enabled: c.enabled, current: c.current, at: c.changed_at, sessions })
    }

    fn sync_sessions(&self, conv_id: &str) -> Result<()> {
        let conv = self.conversation_row(conv_id)?;
        let Some(peer) = conv.peer_account_id else { return Ok(()) };
        if peer == self.me()? {
            return Ok(());
        }
        let state = self.sessions_state(conv_id)?;
        self.enqueue(&Job::OwnDevices { content: Content::Sync(SyncMessage::Sessions { peer, state }) })
    }

    // --- received -----------------------------------------------------------------------------

    /// The session a received message (or our own, from another device) is stored in.
    pub(super) fn session_for_received(&self, conv_id: &str, r: Option<&SessionRef>, outgoing: bool, message_id: &str) -> Result<Option<String>> {
        let conv = self.conversation_row(conv_id)?;
        if conv.peer_account_id.is_none() {
            return Ok(None);
        }
        let own = r.and_then(|r| self.own_session(conv_id, &r.id));
        if let (Some(s), Some(r)) = (&own, r) {
            // Our own message from another device names the title it set.
            if outgoing && s.title.is_empty() && !s.legacy {
                if let Some(t) = r.title.as_deref().and_then(clean_title) {
                    self.db.borrow().conn.execute(
                        "UPDATE chat_sessions SET title = ?2, title_source = 'auto', changed_at = MAX(changed_at, ?3) WHERE id = ?1 AND title = ''",
                        params![s.id, t, now_ms()],
                    )?;
                    self.sessions_changed(conv_id, false);
                }
            }
            return Ok(Some(s.id.clone()));
        }
        if self.sessions_enabled(conv_id) {
            if let Some(r) = r.filter(|r| outgoing && !self.is_peer_session(conv_id, &r.id)) {
                // A session another device of ours started (its state may come later).
                if self.session_row(&r.id)?.is_none() && self.session_count(conv_id)? < MAX_SESSIONS {
                    let now = now_ms();
                    let title = r.title.as_deref().and_then(clean_title).unwrap_or_default();
                    self.insert_session(conv_id, &r.id, &title, "auto", false, now, 0)?;
                    self.sessions_changed(conv_id, false);
                    return Ok(Some(r.id.clone()));
                }
            }
            return Ok(Some(self.ensure_current(conv_id)?));
        }
        let Some(r) = r else { return Ok(None) };
        // The peer's session (or ours, as the peer echoes it, while ours are off).
        let title = r.title.as_deref().and_then(clean_title).unwrap_or_default();
        self.db.borrow().conn.execute(
            "INSERT INTO peer_sessions (conversation_id, session_id, title, first_message_id) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (conversation_id, session_id) DO UPDATE SET title = CASE WHEN excluded.title != '' THEN excluded.title ELSE title END",
            params![conv_id, r.id, title, message_id],
        )?;
        Ok(Some(r.id.clone()))
    }

    /// For the `message` event of a message in a session of the peer's: its title and whether
    /// it is the first message seen in it.
    pub(super) fn peer_session_info(&self, row: &MessageRow) -> Option<(String, bool)> {
        let sid = row.session_id.as_deref()?;
        if self.own_session(&row.conversation_id, sid).is_some() {
            return None;
        }
        let (title, first): (String, Option<String>) = self
            .db
            .borrow()
            .conn
            .query_row(
                "SELECT title, first_message_id FROM peer_sessions WHERE conversation_id = ?1 AND session_id = ?2",
                params![row.conversation_id, sid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()?;
        Some((title, first.as_deref() == Some(row.id.as_str())))
    }

    /// `sender` proposes a title for session `t.id` (from the peer), or we did on another
    /// device (`outgoing`: a session of the peer's).
    pub(super) fn apply_session_title(&self, conv_id: &str, t: &SessionTitle, outgoing: bool) -> Result<()> {
        let Some(title) = clean_title(&t.title) else { return Ok(()) };
        if outgoing {
            self.db.borrow().conn.execute(
                "UPDATE peer_sessions SET title = ?3 WHERE conversation_id = ?1 AND session_id = ?2",
                params![conv_id, t.id, title],
            )?;
            return Ok(());
        }
        let Some(s) = self.own_session(conv_id, &t.id) else { return Ok(()) };
        if s.title_source == "user" || s.title == title {
            return Ok(());
        }
        self.db.borrow().conn.execute(
            "UPDATE chat_sessions SET title = ?2, title_source = 'agent', changed_at = ?3 WHERE id = ?1 AND title_source != 'user'",
            params![s.id, title, now_ms()],
        )?;
        // Every device of ours gets the proposal itself: nothing to sync.
        self.sessions_changed(conv_id, false);
        self.emit_conversation(conv_id);
        Ok(())
    }

    /// The state of the sessions of our conversation with `peer`, from another device of ours.
    pub(super) fn apply_sessions_sync(&self, peer: &str, state: SessionsState) -> Result<()> {
        if !is_id(peer) {
            return Ok(());
        }
        let Some(conv_id) = self.conversation_id_for_peer(peer)? else { return Ok(()) };
        let conv = self.conversation_row(&conv_id)?;
        if self.check_sessions_allowed(&conv).is_err() {
            return Ok(());
        }
        let listed: Vec<&SyncedSession> = state.sessions.iter().filter(|s| is_id(&s.id)).take(MAX_SESSIONS as usize).collect();
        for s in &listed {
            let title = clean_title(&s.title).unwrap_or_default();
            let source = if TITLE_SOURCES.contains(&s.title_source.as_str()) { s.title_source.as_str() } else { "auto" };
            match self.session_row(&s.id)? {
                Some(local) if local.conversation_id != conv_id => {}
                // Deleted here: nothing brings it back.
                Some(local) if local.deleted => {}
                Some(local) if s.deleted => {
                    // Deleted on the other device: here too, with its messages.
                    self.delete_session_here(&conv_id, &local, s.changed_at.max(local.changed_at))?;
                }
                Some(local) => {
                    if s.legacy && s.cleared_at > local.cleared_at {
                        self.clear_legacy_here(&conv_id, &local, s.cleared_at)?;
                    }
                    if s.changed_at > local.changed_at {
                        self.db.borrow().conn.execute(
                            "UPDATE chat_sessions SET title = ?2, title_source = ?3, pinned = ?4, changed_at = ?5 WHERE id = ?1",
                            params![s.id, title, source, s.pinned, s.changed_at],
                        )?;
                    }
                }
                None if s.deleted => {
                    // Its tombstone, so that nothing (an older state, a late message) makes it.
                    self.insert_session(&conv_id, &s.id, "", source, s.legacy, s.created_at, s.changed_at)?;
                    self.db.borrow().conn.execute("UPDATE chat_sessions SET deleted = 1 WHERE id = ?1", [&s.id])?;
                    self.delete_messages_local(&self.session_message_ids(&conv_id, &s.id, false)?)?;
                }
                None => {
                    if self.session_count(&conv_id)? < MAX_SESSIONS {
                        self.insert_session(&conv_id, &s.id, &title, source, s.legacy, s.created_at, s.changed_at)?;
                        if s.pinned {
                            self.db.borrow().conn.execute("UPDATE chat_sessions SET pinned = 1 WHERE id = ?1", [&s.id])?;
                        }
                    }
                }
            }
        }
        let local = self.conv_sessions(&conv_id)?;
        if state.at > local.changed_at {
            if state.enabled {
                self.turn_on(&conv_id, state.current.clone().filter(|c| is_id(c)), state.at)?;
            } else {
                if let Some(cur) = state.current.as_deref().filter(|c| self.own_session(&conv_id, c).is_some()) {
                    self.set_current(&conv_id, cur, state.at)?;
                }
                if local.enabled {
                    self.turn_off(&conv_id, state.at.min(now_ms()), state.at)?;
                } else {
                    self.db.borrow().conn.execute("UPDATE conversations SET sessions_changed_at = ?2 WHERE id = ?1", params![conv_id, state.at])?;
                }
            }
        }
        // Sessions the other device removed (they were empty there): gone here too, unless
        // they hold messages here or are current.
        let current = self.conv_sessions(&conv_id)?.current;
        for s in self.session_rows(&conv_id)? {
            if !listed.iter().any(|l| l.id == s.id) && current.as_deref() != Some(s.id.as_str()) && s.changed_at <= state.at {
                self.drop_if_empty(&conv_id, &s.id)?;
            }
        }
        // The current session was deleted (here or there): another one.
        if self.sessions_enabled(&conv_id) {
            self.ensure_live_current(&conv_id)?;
        }
        self.sessions_changed(&conv_id, false);
        self.emit_conversation(&conv_id);
        Ok(())
    }

    /// The ids of a session's messages (the legacy session: its own and those in none of our
    /// sessions; `before`: only those sent up to then).
    fn session_message_ids(&self, conv_id: &str, sid: &str, legacy: bool) -> Result<Vec<String>> {
        self.session_message_ids_before(conv_id, sid, legacy, i64::MAX)
    }

    fn session_message_ids_before(&self, conv_id: &str, sid: &str, legacy: bool, before: i64) -> Result<Vec<String>> {
        let db = self.db.borrow();
        let cond = if legacy { format!("(session_id = ?2 OR {ORPHAN})") } else { "session_id = ?2".to_string() };
        let mut st = db.conn.prepare(&format!("SELECT id FROM messages WHERE conversation_id = ?1 AND {cond} AND sent_at <= ?3"))?;
        let ids = st.query_map(params![conv_id, sid, before], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    /// Deletes a session and its messages on this device (tombstone kept).
    fn delete_session_here(&self, conv_id: &str, s: &SessionRow, at: i64) -> Result<()> {
        let ids = self.session_message_ids(conv_id, &s.id, false)?;
        // Our requests in it that are still open are withdrawn first (the peer sees them
        // cancelled); received ones simply go with their messages.
        for id in &ids {
            if self.message_row(id)?.is_some_and(|m| m.outgoing && !m.deleted) && self.prompt_of(id).is_some() {
                let _ = self.prompt_cancel(id);
            }
        }
        self.db.borrow().conn.execute(
            "UPDATE chat_sessions SET deleted = 1, title = '', pinned = 0, changed_at = ?2 WHERE id = ?1",
            params![s.id, at],
        )?;
        self.delete_messages_local(&ids)
    }

    /// Deletes the legacy session's messages sent up to `before` on this device.
    fn clear_legacy_here(&self, conv_id: &str, s: &SessionRow, before: i64) -> Result<()> {
        let ids = self.session_message_ids_before(conv_id, &s.id, true, before)?;
        for id in &ids {
            if self.message_row(id)?.is_some_and(|m| m.outgoing && !m.deleted) && self.prompt_of(id).is_some() {
                let _ = self.prompt_cancel(id);
            }
        }
        self.db.borrow().conn.execute("UPDATE chat_sessions SET cleared_at = MAX(cleared_at, ?2), pinned = 0 WHERE id = ?1", params![s.id, before])?;
        self.delete_messages_local(&ids)
    }

    /// While sessions are on, the current session is a live one: when it was deleted, the
    /// most recently updated session with messages, else a new empty one.
    fn ensure_live_current(&self, conv_id: &str) -> Result<()> {
        let c = self.conv_sessions(conv_id)?;
        if c.current.as_deref().is_some_and(|cur| self.own_session(conv_id, cur).is_some_and(|s| !s.legacy || self.session_has_messages(conv_id, &s).unwrap_or(false))) {
            return Ok(());
        }
        let mut best: Option<(i64, String)> = None;
        for s in self.session_rows(conv_id)? {
            let stats = self.session_stats(conv_id, &s)?;
            if stats.count > 0 {
                let at = stats.latest.unwrap_or(s.created_at);
                if best.as_ref().is_none_or(|(b, _)| at > *b) {
                    best = Some((at, s.id.clone()));
                }
            }
        }
        let next = match best {
            Some((_, id)) => id,
            None => self.new_empty_session(conv_id)?,
        };
        self.set_current(conv_id, &next, now_ms().max(c.changed_at + 1))
    }

    // --- models -------------------------------------------------------------------------------

    fn session_stats(&self, conv_id: &str, s: &SessionRow) -> Result<Stats> {
        let db = self.db.borrow();
        let cond = if s.legacy { format!("(session_id = ?2 OR {ORPHAN})") } else { "session_id = ?2".to_string() };
        Ok(db.conn.query_row(
            &format!(
                "SELECT COUNT(*), MAX(received_at), COALESCE(SUM(CASE WHEN outgoing = 0 AND read_local = 0 AND kind != 'system' THEN 1 ELSE 0 END), 0)
                 FROM messages WHERE conversation_id = ?1 AND {cond}"
            ),
            params![conv_id, s.id],
            |r| Ok(Stats { count: r.get(0)?, latest: r.get(1)?, unread: r.get(2)? }),
        )?)
    }

    fn latest_text(&self, conv_id: &str, s: &SessionRow) -> Result<Option<String>> {
        let db = self.db.borrow();
        let cond = if s.legacy { format!("(session_id = ?2 OR {ORPHAN})") } else { "session_id = ?2".to_string() };
        let body: Option<Option<String>> = db
            .conn
            .query_row(
                &format!(
                    "SELECT body FROM messages WHERE conversation_id = ?1 AND {cond} AND kind != 'system' AND deleted = 0
                     ORDER BY received_at DESC, rowid DESC LIMIT 1"
                ),
                params![conv_id, s.id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(body.flatten().as_deref().and_then(first_line))
    }

    fn session_model(&self, s: &SessionRow, current: Option<&str>) -> Result<ChatSession> {
        let stats = self.session_stats(&s.conversation_id, s)?;
        Ok(ChatSession {
            id: s.id.clone(),
            conversation_id: s.conversation_id.clone(),
            title: s.title.clone(),
            title_source: s.title_source.clone(),
            pinned: s.pinned,
            legacy: s.legacy,
            created_at: s.created_at,
            updated_at: stats.latest.unwrap_or(s.created_at),
            message_count: stats.count,
            unread_count: stats.unread,
            snippet: self.latest_text(&s.conversation_id, s)?,
            current: current == Some(s.id.as_str()),
        })
    }

    /// `Conversation.sessions_enabled` and `Conversation.session`.
    pub(super) fn conversation_sessions(&self, conv_id: &str) -> (bool, Option<ChatSession>) {
        let Ok(c) = self.conv_sessions(conv_id) else { return (false, None) };
        if !c.enabled {
            return (false, None);
        }
        let session = c
            .current
            .as_deref()
            .and_then(|cur| self.own_session(conv_id, cur))
            .and_then(|s| self.session_model(&s, c.current.as_deref()).map_err(|e| log::warn!("session: {e}")).ok());
        (true, session)
    }

    fn require_own_session(&self, id: &str) -> Result<SessionRow> {
        self.session_row(id)?.filter(|s| !s.deleted).ok_or_else(|| CoreError::not_found("session not found"))
    }

    fn session_changed_model(&self, s: &SessionRow) -> Result<ChatSession> {
        let current = self.conv_sessions(&s.conversation_id)?.current;
        let fresh = self.require_own_session(&s.id)?;
        let model = self.session_model(&fresh, current.as_deref())?;
        self.sessions_changed(&s.conversation_id, true);
        if model.current {
            self.emit_conversation(&s.conversation_id);
        }
        Ok(model)
    }

    // --- commands -----------------------------------------------------------------------------

    pub fn sessions_set_enabled(self: &Rc<Self>, conv_id: &str, enabled: bool) -> Result<Conversation> {
        let conv = self.conversation_row(conv_id)?;
        self.check_sessions_allowed(&conv)?;
        let c = self.conv_sessions(conv_id)?;
        if c.enabled != enabled {
            let at = now_ms().max(c.changed_at + 1);
            if enabled {
                self.turn_on(conv_id, None, at)?;
            } else {
                self.turn_off(conv_id, now_ms(), at)?;
            }
            self.sessions_changed(conv_id, true);
        }
        let model = self.get_conversation(conv_id)?;
        self.emit("conversation_updated", &model);
        Ok(model)
    }

    pub fn sessions_list(&self, conv_id: &str, query: Option<&str>) -> Result<Vec<ChatSession>> {
        let conv = self.conversation_row(conv_id)?;
        self.check_sessions_allowed(&conv)?;
        let c = self.conv_sessions(conv_id)?;
        let current = c.current.clone().filter(|_| c.enabled);
        let rows = self.session_rows(conv_id)?;
        let mut list: Vec<ChatSession> = Vec::new();
        for s in &rows {
            let m = self.session_model(s, current.as_deref())?;
            if m.message_count > 0 || m.current {
                list.push(m);
            }
        }
        let q = fold(query.unwrap_or("").trim());
        if !q.is_empty() {
            let legacy = rows.iter().find(|s| s.legacy).map(|s| s.id.clone());
            let mut matched: std::collections::HashMap<String, Option<String>> = std::collections::HashMap::new();
            for m in &list {
                if find_chars(&fold(&m.title), &q).is_some() {
                    matched.insert(m.id.clone(), None);
                }
            }
            let bodies: Vec<(Option<String>, String)> = {
                let db = self.db.borrow();
                let mut st = db.conn.prepare(
                    "SELECT session_id, body FROM messages WHERE conversation_id = ?1 AND deleted = 0 AND kind != 'system' AND body IS NOT NULL
                     ORDER BY received_at DESC, rowid DESC",
                )?;
                let rows = st.query_map([conv_id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
                rows
            };
            for (sid, body) in bodies {
                let target = match sid.filter(|s| rows.iter().any(|r| r.id == *s)) {
                    Some(s) => Some(s),
                    None => legacy.clone(),
                };
                let Some(target) = target else { continue };
                if matched.contains_key(&target) {
                    continue;
                }
                if let Some(snippet) = snippet_around(&body, &q) {
                    matched.insert(target, Some(snippet));
                }
            }
            list.retain_mut(|m| match matched.get(&m.id) {
                Some(snippet) => {
                    m.snippet = snippet.clone();
                    true
                }
                None => false,
            });
        }
        list.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.updated_at.cmp(&a.updated_at)).then(b.created_at.cmp(&a.created_at)));
        Ok(list)
    }

    pub fn session_new(&self, conv_id: &str) -> Result<Conversation> {
        let conv = self.conversation_row(conv_id)?;
        self.check_sessions_allowed(&conv)?;
        if !self.sessions_enabled(conv_id) {
            return Err(CoreError::invalid("sessions are off in this conversation"));
        }
        let cur = self.ensure_current(conv_id)?;
        let cur_row = self.require_own_session(&cur)?;
        if self.session_has_messages(conv_id, &cur_row)? {
            let id = self.new_empty_session(conv_id)?;
            self.set_current(conv_id, &id, now_ms().max(self.conv_sessions(conv_id)?.changed_at + 1))?;
        }
        self.sessions_changed(conv_id, true);
        let model = self.get_conversation(conv_id)?;
        self.emit("conversation_updated", &model);
        Ok(model)
    }

    pub fn session_open(&self, conv_id: &str, session_id: &str) -> Result<Conversation> {
        let conv = self.conversation_row(conv_id)?;
        self.check_sessions_allowed(&conv)?;
        if !self.sessions_enabled(conv_id) {
            return Err(CoreError::invalid("sessions are off in this conversation"));
        }
        let s = self.own_session(conv_id, session_id).ok_or_else(|| CoreError::not_found("session not found"))?;
        let c = self.conv_sessions(conv_id)?;
        if c.current.as_deref() != Some(s.id.as_str()) {
            self.set_current(conv_id, &s.id, now_ms().max(c.changed_at + 1))?;
            if let Some(old) = c.current {
                self.drop_if_empty(conv_id, &old)?;
            }
            self.sessions_changed(conv_id, true);
        }
        let model = self.get_conversation(conv_id)?;
        self.emit("conversation_updated", &model);
        Ok(model)
    }

    pub fn session_rename(&self, session_id: &str, title: &str) -> Result<ChatSession> {
        let s = self.require_own_session(session_id)?;
        let n = title.trim().chars().count();
        let title = clean_title(title).filter(|_| (1..=MAX_TITLE_CHARS).contains(&n)).ok_or_else(|| CoreError::invalid("a title has 1 to 80 characters"))?;
        self.db.borrow().conn.execute(
            "UPDATE chat_sessions SET title = ?2, title_source = 'user', changed_at = ?3 WHERE id = ?1",
            params![s.id, title, now_ms().max(s.changed_at + 1)],
        )?;
        self.session_changed_model(&s)
    }

    pub fn session_pin(&self, session_id: &str, pinned: bool) -> Result<ChatSession> {
        let s = self.require_own_session(session_id)?;
        self.db.borrow().conn.execute(
            "UPDATE chat_sessions SET pinned = ?2, changed_at = ?3 WHERE id = ?1",
            params![s.id, pinned, now_ms().max(s.changed_at + 1)],
        )?;
        self.session_changed_model(&s)
    }

    /// Deletes one of our sessions and all its messages, here and (through the sessions state
    /// and the vault) on our other devices; the peer keeps its copy. The legacy session keeps
    /// its row: its messages go. A deleted current session gives way to the most recently
    /// updated one with messages, or to a new empty one.
    pub fn session_delete(&self, session_id: &str) -> Result<Conversation> {
        let s = self.require_own_session(session_id)?;
        let conv_id = s.conversation_id.clone();
        let now = now_ms().max(s.changed_at + 1);
        if s.legacy {
            self.clear_legacy_here(&conv_id, &s, now)?;
            self.db.borrow().conn.execute("UPDATE chat_sessions SET changed_at = ?2 WHERE id = ?1", params![s.id, now])?;
        } else {
            self.delete_session_here(&conv_id, &s, now)?;
        }
        if self.sessions_enabled(&conv_id) {
            self.ensure_live_current(&conv_id)?;
        }
        self.sessions_changed(&conv_id, true);
        let model = self.get_conversation(&conv_id)?;
        self.emit("conversation_updated", &model);
        Ok(model)
    }

    /// Proposes a title for a session of the peer's (used by agents, crates/dialog-agent): the
    /// peer's devices apply it unless the peer typed a title themself.
    pub fn session_propose_title(&self, conv_id: &str, session_id: &str, title: &str) -> Result<()> {
        let conv = self.conversation_row(conv_id)?;
        self.check_sessions_allowed(&conv)?;
        if !self.is_peer_session(conv_id, session_id) {
            return Err(CoreError::not_found("no session of the peer's with this id in this conversation"));
        }
        let n = title.trim().chars().count();
        let title = clean_title(title).filter(|_| (1..=MAX_TITLE_CHARS).contains(&n)).ok_or_else(|| CoreError::invalid("a title has 1 to 80 characters"))?;
        self.check_can_send(&conv)?;
        self.db.borrow().conn.execute(
            "UPDATE peer_sessions SET title = ?3 WHERE conversation_id = ?1 AND session_id = ?2",
            params![conv_id, session_id, title],
        )?;
        let dm = DataMessage {
            id: new_id(),
            sent_at: now_ms(),
            expire_timer: conv.disappearing_seconds,
            session_title: Some(SessionTitle { id: session_id.to_string(), title }),
            ..Default::default()
        };
        self.enqueue(&Job::Data { conversation_id: conv.id, data: dm })
    }
}

/// Receive-side limits of the session fields (receive.rs `limit_incoming`): direct chats
/// only, ids are UUIDs, titles are cleaned. Returns false when the message must be dropped.
pub(super) fn limit_session_fields(dm: &mut DataMessage) -> bool {
    if dm.group_id.is_some() {
        dm.session = None;
        dm.session_title = None;
        return true;
    }
    if let Some(r) = dm.session.as_mut() {
        if !is_id(&r.id) {
            dm.session = None;
        } else {
            r.title = r.title.as_deref().and_then(clean_title);
        }
    }
    if let Some(t) = dm.session_title.as_mut() {
        match clean_title(&t.title) {
            Some(title) if is_id(&t.id) => t.title = title,
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_titles() {
        assert_eq!(auto_title("  Fix the   login\nbug ").as_deref(), Some("Fix the login bug"));
        assert_eq!(auto_title(" \n ").as_deref(), None);
        let t = auto_title("Can you refactor the authentication module so that it uses tokens").unwrap();
        assert_eq!(t, "Can you refactor the authentication…");
        assert!(t.chars().count() <= AUTO_TITLE_CHARS + 1, "{t}");
        // Exactly at a word end.
        assert_eq!(auto_title("abcdefghij abcdefghij abcdefghij abcde fgh").as_deref(), Some("abcdefghij abcdefghij abcdefghij abcde…"));
        // One long word is cut inside.
        let long = "x".repeat(50);
        assert_eq!(auto_title(&long).unwrap(), format!("{}…", "x".repeat(AUTO_TITLE_CHARS)));
        // No punctuation left dangling before the ellipsis, and bidi controls go.
        assert_eq!(auto_title("Deploy the new build to staging, then run all the checks").as_deref(), Some("Deploy the new build to staging, then…"));
        assert_eq!(auto_title("a\u{202e}b").as_deref(), Some("ab"));
    }

    #[test]
    fn titles_and_snippets() {
        assert_eq!(clean_title("  Plan\n for  Q3 ").as_deref(), Some("Plan for Q3"));
        assert_eq!(clean_title(" \u{200f} "), None);
        assert_eq!(clean_title(&"y".repeat(200)).unwrap().chars().count(), MAX_TITLE_CHARS);
        assert_eq!(first_line("\n  first line \nsecond").as_deref(), Some("first line"));
        let q = fold("ȘTEFAN");
        let s = snippet_around("Am vorbit cu ștefan ieri despre buget", &q).unwrap();
        assert_eq!(s, "Am vorbit cu ștefan ieri despre buget");
        let long = format!("{} needle {}", "a ".repeat(40), "b ".repeat(60));
        let s = snippet_around(&long, &fold("NEEDLE")).unwrap();
        assert!(s.starts_with('…') && s.ends_with('…') && s.contains("needle"), "{s}");
        assert!(snippet_around("nothing here", &fold("absent")).is_none());
    }

    mod engine {
        use std::sync::{Arc, Mutex};

        use super::super::*;
        use crate::engine::messages::NewMessage;
        use crate::engine::{Core, CoreConfig, EventSink};
        use serde_json::json;

        #[derive(Default)]
        struct Events(Mutex<Vec<(String, serde_json::Value)>>);
        impl EventSink for Events {
            fn emit(&self, e: &str, v: serde_json::Value) {
                self.0.lock().unwrap().push((e.to_string(), v));
            }
        }

        const PEER: &str = "11111111-2222-4333-8444-555555555555";

        fn core(dir: &std::path::Path, events: Arc<Events>) -> Core {
            Core::start(CoreConfig { data_dir: dir.to_path_buf(), db_key: [6u8; 32], default_server_url: String::new(), platform: "test".into(), events })
                .unwrap()
        }

        fn msg(id: &str, outgoing: bool, at: i64, body: &str, session_id: Option<String>) -> NewMessage {
            NewMessage {
                id: id.into(),
                conversation_id: "c".into(),
                sender_account_id: if outgoing { "me".into() } else { PEER.into() },
                sender_device: 1,
                outgoing,
                body: Some(body.into()),
                attachments: vec![],
                location: None,
                contacts: vec![],
                mentions: vec![],
                reply_to_id: None,
                forwarded: false,
                status: "sent".into(),
                sent_at: at,
                received_at: at,
                expires_in: 0,
                expires_at: None,
                system: None,
                assistant: None,
                wants_human: false,
                assistant_meta: None,
                session_id,
            }
        }

        fn ids(v: &[crate::model::Message]) -> Vec<String> {
            let mut out: Vec<String> = v.iter().map(|m| m.id.clone()).collect();
            out.sort();
            out
        }

        fn setup(i: &Inner) -> Result<()> {
            i.db.borrow().conn.execute_batch(&format!(
                "INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES ('c', 'direct', '{PEER}', 0, 0, 1);
                 INSERT INTO conversations (id, kind, group_id, created_at, updated_at) VALUES ('g', 'group', 'aaaaaaaa-2222-4333-8444-555555555555', 0, 0);
                 INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at) VALUES ('b', 'direct', 'bbbbbbbb-2222-4333-8444-555555555555', 0, 0);
                 INSERT INTO bots (account_id, username, name) VALUES ('bbbbbbbb-2222-4333-8444-555555555555', 'somebot', 'Bot');"
            ))?;
            Ok(())
        }

        /// The whole life of sessions in one conversation, on one device.
        #[tokio::test]
        async fn sessions_in_a_conversation() {
            let dir = tempfile::tempdir().unwrap();
            let events = Arc::new(Events::default());
            let c = core(dir.path(), events.clone());
            c.run(|i| async move {
                setup(&i)?;
                assert!(i.sessions_set_enabled("g", true).is_err(), "no sessions in groups");
                assert!(i.sessions_set_enabled("b", true).is_err(), "no sessions with bots");
                i.insert_message(msg("m1", false, 10, "hello there", None))?;
                i.insert_message(msg("m2", true, 20, "hi", None))?;

                // On with messages: they become the legacy session, which is current.
                let conv = i.sessions_set_enabled("c", true)?;
                assert!(conv.sessions_enabled);
                let legacy = conv.session.clone().unwrap();
                assert!(legacy.legacy && legacy.current && legacy.title.is_empty());
                assert_eq!((legacy.message_count, legacy.unread_count, legacy.updated_at), (2, 1, 20));
                assert_eq!(ids(&i.get_messages_in("c", None, None, Some(&legacy.id))?), ["m1", "m2"]);

                // A new session empties the screen; asking again while it is empty makes no other.
                let s1 = i.session_new("c")?.session.unwrap();
                assert!(!s1.legacy && s1.current && s1.message_count == 0);
                assert_eq!(i.session_new("c")?.session.unwrap().id, s1.id);
                assert!(i.get_messages_in("c", None, None, Some(&s1.id))?.is_empty());

                // What we send goes to the current session and names it.
                let sid = i.session_for_send("c", None)?.unwrap();
                assert_eq!(sid, s1.id);
                i.auto_title_session("c", &sid, "Can you refactor the authentication module so that it uses tokens")?;
                i.insert_message(msg("m3", true, 30, "Can you refactor…", Some(sid.clone())))?;
                let r = i.session_ref_for("c", Some(&sid)).unwrap();
                assert_eq!(r.title.as_deref(), Some("Can you refactor the authentication…"));
                // An untitled session keeps the first title only.
                i.auto_title_session("c", &sid, "something else")?;
                assert_eq!(i.session_ref_for("c", Some(&sid)).unwrap().title.as_deref(), Some("Can you refactor the authentication…"));

                // Received: into the session named when it is ours, else the current one.
                let into = |id: &str| SessionRef { id: id.into(), title: None };
                i.session_open("c", &legacy.id)?;
                let routed = i.session_for_received("c", Some(&into(&s1.id)), false, "m4")?;
                assert_eq!(routed.as_deref(), Some(s1.id.as_str()));
                i.insert_message(msg("m4", false, 40, "Sure, on it", routed))?;
                let stranger = "99999999-2222-4333-8444-555555555555";
                let routed = i.session_for_received("c", Some(&into(stranger)), false, "m5")?;
                assert_eq!(routed.as_deref(), Some(legacy.id.as_str()), "an unknown session: the current one");
                i.insert_message(msg("m5", false, 50, "and also this", routed))?;
                assert_eq!(ids(&i.get_messages_in("c", None, None, Some(&s1.id))?), ["m3", "m4"]);
                assert_eq!(ids(&i.get_messages_in("c", None, None, Some(&legacy.id))?), ["m1", "m2", "m5"]);
                assert_eq!(i.get_messages("c", None, None)?.len(), 5, "without a session: everything");

                // Reading the current session leaves the other one unread.
                i.mark_read("c")?;
                let list = i.sessions_list("c", None)?;
                let get = |l: &[crate::model::Session], id: &str| l.iter().find(|s| s.id == id).cloned().unwrap();
                assert_eq!((get(&list, &s1.id).unread_count, get(&list, &legacy.id).unread_count), (1, 0));
                assert_eq!(i.conversation_row("c")?.unread_count, 1);
                assert_eq!(get(&list, &s1.id).snippet.as_deref(), Some("Sure, on it"));
                // Newest first, pinned before everything.
                assert_eq!(list.iter().map(|s| s.id.clone()).collect::<Vec<_>>(), [legacy.id.clone(), s1.id.clone()]);
                i.session_pin(&s1.id, true)?;
                assert_eq!(i.sessions_list("c", None)?[0].id, s1.id);

                // Search: in titles (no snippet) and in texts (the text around the match).
                let found = i.sessions_list("c", Some(" AUTHENTICATION "))?;
                assert_eq!((found.len(), found[0].snippet.clone()), (1, None));
                let found = i.sessions_list("c", Some("also"))?;
                assert_eq!((found.len(), found[0].id.clone(), found[0].snippet.as_deref()), (1, legacy.id.clone(), Some("and also this")));
                assert!(i.sessions_list("c", Some("nowhere"))?.is_empty());

                // A typed title is never replaced by a proposal; an automatic one is.
                i.apply_session_title("c", &SessionTitle { id: s1.id.clone(), title: "Auth refactor".into() }, false)?;
                assert_eq!(i.session_ref_for("c", Some(&s1.id)).unwrap().title.as_deref(), Some("Auth refactor"));
                let renamed = i.session_rename(&s1.id, "  My  tokens ")?;
                assert_eq!((renamed.title.as_str(), renamed.title_source.as_str()), ("My tokens", "user"));
                i.apply_session_title("c", &SessionTitle { id: s1.id.clone(), title: "Something".into() }, false)?;
                assert_eq!(i.session_ref_for("c", Some(&s1.id)).unwrap().title.as_deref(), Some("My tokens"));
                assert!(i.session_rename(&s1.id, "   ").is_err() && i.session_rename(&s1.id, &"x".repeat(81)).is_err());

                // An empty session that stops being current goes away.
                let s2 = i.session_new("c")?.session.unwrap();
                i.session_open("c", &s1.id)?;
                assert!(i.sessions_list("c", None)?.iter().all(|s| s.id != s2.id));
                assert!(i.session_open("c", &s2.id).is_err());

                // Off: one chat again, and what comes meanwhile has no session.
                let conv = i.sessions_set_enabled("c", false)?;
                assert!(!conv.sessions_enabled && conv.session.is_none());
                assert_eq!(i.session_for_send("c", None)?, None, "nothing to echo: the peer's last message named our session");
                let routed = i.session_for_received("c", None, false, "m6")?;
                assert_eq!(routed, None);
                i.insert_message(msg("m6", false, now_ms(), "while off", routed))?;
                // On again: the sessions are back and the conversation went on in the current one.
                let conv = i.sessions_set_enabled("c", true)?;
                assert_eq!(conv.session.unwrap().id, s1.id);
                assert_eq!(ids(&i.get_messages_in("c", None, None, Some(&s1.id))?), ["m3", "m4", "m6"]);
                assert_eq!(ids(&i.get_messages_in("c", None, None, Some(&legacy.id))?), ["m1", "m2", "m5"]);
                Ok(())
            })
            .await
            .unwrap();
            let seen: Vec<String> = events.0.lock().unwrap().iter().map(|(e, _)| e.clone()).collect();
            assert!(seen.iter().any(|e| e == "sessions_changed"));
            c.shutdown().await;
        }

        /// The other side: the ids are stored, replies echo the peer's latest session, the
        /// `message` event names the session's title and its first message.
        #[tokio::test]
        async fn the_other_side_echoes() {
            let dir = tempfile::tempdir().unwrap();
            let events = Arc::new(Events::default());
            let c = core(dir.path(), events.clone());
            let s = "77777777-2222-4333-8444-555555555555".to_string();
            let s2 = "88888888-2222-4333-8444-555555555555".to_string();
            c.run(move |i| async move {
                setup(&i)?;
                assert_eq!(i.session_for_send("c", None)?, None);
                let r = SessionRef { id: s.clone(), title: Some("Plan".into()) };
                let routed = i.session_for_received("c", Some(&r), false, "a1")?;
                assert_eq!(routed.as_deref(), Some(s.as_str()));
                i.insert_message(msg("a1", false, 10, "first", routed))?;
                let routed = i.session_for_received("c", Some(&SessionRef { id: s.clone(), title: None }), false, "a2")?;
                i.insert_message(msg("a2", false, 20, "second", routed))?;
                let row = i.message_row("a1")?.unwrap();
                assert_eq!(i.peer_session_info(&row), Some(("Plan".into(), true)));
                assert_eq!(i.peer_session_info(&i.message_row("a2")?.unwrap()), Some(("Plan".into(), false)), "an echo keeps the title");
                assert_eq!(i.session_for_send("c", None)?.as_deref(), Some(s.as_str()), "replies echo the latest session");
                assert_eq!(i.session_ref_for("c", Some(&s)), Some(SessionRef { id: s.clone(), title: None }));
                // Named explicitly: one the peer used, never an unknown one.
                assert!(i.session_for_send("c", Some(&s2)).is_err());
                let routed = i.session_for_received("c", Some(&SessionRef { id: s2.clone(), title: None }), false, "a3")?;
                i.insert_message(msg("a3", false, 30, "third", routed))?;
                assert_eq!(i.session_for_send("c", Some(&s))?.as_deref(), Some(s.as_str()));
                assert_eq!(i.session_for_send("c", None)?.as_deref(), Some(s2.as_str()));
                // A title proposal for a session of the peer's.
                i.session_propose_title("c", &s, "Quarterly plan")?;
                assert_eq!(i.peer_session_info(&i.message_row("a1")?.unwrap()).unwrap().0, "Quarterly plan");
                assert!(i.session_propose_title("c", "99999999-2222-4333-8444-555555555555", "x").is_err());
                // A latest incoming message without a session: no echo.
                i.insert_message(msg("a4", false, 40, "plain", None))?;
                assert_eq!(i.session_for_send("c", None)?, None);
                // Turning sessions on here: all of that is the legacy session.
                let conv = i.sessions_set_enabled("c", true)?;
                let legacy = conv.session.unwrap();
                assert!(legacy.legacy);
                assert_eq!(ids(&i.get_messages_in("c", None, None, Some(&legacy.id))?), ["a1", "a2", "a3", "a4"]);
                Ok(())
            })
            .await
            .unwrap();
            // The owner's list never changed here: that side has no sessions of its own.
            let n = events.0.lock().unwrap().iter().filter(|(e, _)| e == "sessions_changed").count();
            assert_eq!(n, 1, "only from turning them on at the end");
            c.shutdown().await;
        }

        /// The state of one device applied on another: sessions, titles, pins, current, on/off.
        #[tokio::test]
        async fn state_from_another_device() {
            let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let a = core(da.path(), Arc::new(Events::default()));
            let b = core(db.path(), Arc::new(Events::default()));
            for c in [&a, &b] {
                c.run(|i| async move {
                    setup(&i)?;
                    i.insert_message(msg("m1", false, 10, "hello", None))
                })
                .await
                .unwrap();
            }
            let state = a
                .run(|i| async move {
                    let legacy = i.sessions_set_enabled("c", true)?.session.unwrap();
                    let s1 = i.session_new("c")?.session.unwrap();
                    i.auto_title_session("c", &s1.id, "Build the release")?;
                    i.insert_message(msg("m2", true, 20, "Build the release", Some(s1.id.clone())))?;
                    i.session_pin(&legacy.id, true)?;
                    i.sessions_state("c")
                })
                .await
                .unwrap();
            assert_eq!(state.sessions.len(), 2);
            let st = state.clone();
            b.run(move |i| async move {
                i.apply_sessions_sync(PEER, st.clone())?;
                let conv = i.get_conversation("c")?;
                assert!(conv.sessions_enabled);
                let cur = conv.session.unwrap();
                assert_eq!((cur.id.as_str(), cur.title.as_str()), (st.current.as_deref().unwrap(), "Build the release"));
                // The message from before is in the legacy session there too, pinned.
                let legacy = st.sessions.iter().find(|s| s.legacy).unwrap();
                assert_eq!(ids(&i.get_messages_in("c", None, None, Some(&legacy.id))?), ["m1"]);
                assert!(i.sessions_list("c", None)?.iter().any(|s| s.id == legacy.id && s.pinned));
                // An older state changes nothing.
                let mut old = st.clone();
                old.enabled = false;
                old.at -= 1;
                i.apply_sessions_sync(PEER, old)?;
                assert!(i.get_conversation("c")?.sessions_enabled);
                // A newer "off" turns them off.
                let mut off = st.clone();
                off.enabled = false;
                off.at += 1;
                i.apply_sessions_sync(PEER, off)?;
                assert!(!i.get_conversation("c")?.sessions_enabled);
                Ok(())
            })
            .await
            .unwrap();
            a.shutdown().await;
            b.shutdown().await;
        }
        /// Deleting sessions: the messages go, the session stays deleted whatever an older state
        /// or a late message says, the current one gives way; on another device the state
        /// deletes it too.
        #[tokio::test]
        async fn deleting_sessions() {
            let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            let a = core(da.path(), Arc::new(Events::default()));
            let b = core(db.path(), Arc::new(Events::default()));
            for c in [&a, &b] {
                c.run(|i| async move {
                    setup(&i)?;
                    i.insert_message(msg("m1", false, 10, "old", None))
                })
                .await
                .unwrap();
            }
            // A: legacy (m1), s1 (m2, m3), s2 (m4, current).
            let (legacy, s1, s2, old_state) = a
                .run(|i| async move {
                    let legacy = i.sessions_set_enabled("c", true)?.session.unwrap().id;
                    let s1 = i.session_new("c")?.session.unwrap().id;
                    i.insert_message(msg("m2", true, 20, "first", Some(s1.clone())))?;
                    i.insert_message(msg("m3", false, 30, "reply", Some(s1.clone())))?;
                    let s2 = i.session_new("c")?.session.unwrap().id;
                    i.insert_message(msg("m4", true, 40, "second", Some(s2.clone())))?;
                    let old_state = i.sessions_state("c")?;
                    Ok((legacy, s1, s2, old_state))
                })
                .await
                .unwrap();
            let st = old_state.clone();
            b.run(move |i| async move {
                i.insert_message(msg("m2", true, 20, "first", Some(st.sessions[1].id.clone())))?;
                i.insert_message(msg("m3", false, 30, "reply", Some(st.sessions[1].id.clone())))?;
                i.apply_sessions_sync(PEER, st)
            })
            .await
            .unwrap();
            let (s1c, s2c, legacyc) = (s1.clone(), s2.clone(), legacy.clone());
            let new_state = a
                .run(move |i| async move {
                    // A session that is not current: its messages go, the current one stays.
                    let conv = i.session_delete(&s1c)?;
                    assert_eq!(conv.session.as_ref().unwrap().id, s2c);
                    assert!(i.message_row("m2")?.is_none() && i.message_row("m3")?.is_none());
                    assert!(i.sessions_list("c", None)?.iter().all(|s| s.id != s1c));
                    assert!(i.session_rename(&s1c, "x").is_err() && i.session_open("c", &s1c).is_err());
                    // A late reply naming it lands in the current session; nothing makes it again.
                    let routed = i.session_for_received("c", Some(&SessionRef { id: s1c.clone(), title: None }), false, "m5")?;
                    assert_eq!(routed.as_deref(), Some(s2c.as_str()));
                    let routed = i.session_for_received("c", Some(&SessionRef { id: s1c.clone(), title: Some("again".into()) }), true, "m6")?;
                    assert_eq!(routed.as_deref(), Some(s2c.as_str()), "not even from another device of ours");
                    // An older state does not bring it back.
                    i.apply_sessions_sync(PEER, old_state.clone())?;
                    assert!(i.sessions_list("c", None)?.iter().all(|s| s.id != s1c));
                    assert_eq!(i.session_count("c")?, 2, "legacy and s2");
                    let state = i.sessions_state("c")?;
                    assert!(state.sessions.iter().any(|s| s.id == s1c && s.deleted && s.title.is_empty()));
                    // The current one: the most recently updated remaining one with messages.
                    let conv = i.session_delete(&s2c)?;
                    assert_eq!(conv.session.as_ref().unwrap().id, legacyc);
                    // The legacy one keeps its row, without messages, and gives way to a new empty one.
                    let conv = i.session_delete(&legacyc)?;
                    let fresh = conv.session.unwrap();
                    assert!(!fresh.legacy && fresh.message_count == 0 && fresh.title.is_empty() && conv.sessions_enabled);
                    assert!(i.message_row("m1")?.is_none());
                    assert_eq!(i.sessions_list("c", None)?.len(), 1);
                    i.sessions_state("c")
                })
                .await
                .unwrap();
            let (s1c, legacyc) = (s1.clone(), legacy.clone());
            b.run(move |i| async move {
                assert_eq!(ids(&i.get_messages("c", None, None)?), ["m1", "m2", "m3"]);
                i.apply_sessions_sync(PEER, new_state.clone())?;
                assert!(i.get_messages("c", None, None)?.is_empty(), "the other device deletes them too");
                assert!(i.sessions_list("c", None)?.iter().all(|s| s.id != s1c && s.id != legacyc));
                assert_eq!(i.get_conversation("c")?.session.unwrap().id, new_state.current.clone().unwrap());
                Ok(())
            })
            .await
            .unwrap();
            a.shutdown().await;
            b.shutdown().await;
        }

        /// The jobs waiting in the outbox (as JSON).
        fn outbox(i: &Inner) -> Vec<serde_json::Value> {
            let db = i.db.borrow();
            let mut st = db.conn.prepare("SELECT job FROM outbox ORDER BY id").unwrap();
            st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|j| serde_json::from_str(&j.unwrap()).unwrap()).collect()
        }

        /// The first message of a new session tells the peer (only the peer) so that an app
        /// from before sessions clears the chat; an app of ours that knows sessions keeps
        /// everything; the old app's clearing stops short of the new message.
        #[tokio::test]
        async fn a_new_session_clears_the_chat_of_older_apps_only() {
            let dir = tempfile::tempdir().unwrap();
            let c = core(dir.path(), Arc::new(Events::default()));
            c.run(|i| async move {
                setup(&i)?;
                i.insert_message(msg("m1", false, 10, "old", None))?;
                i.insert_message(msg("m2", true, 20, "older reply", None))?;
                let legacy = i.sessions_set_enabled("c", true)?.session.unwrap();
                i.db.borrow().conn.execute("DELETE FROM outbox", [])?;
                // The legacy session and a session merely opened announce nothing.
                i.announce_session_start("c", &legacy.id, 30)?;
                let s1 = i.session_new("c")?.session.unwrap().id;
                let wipes = |i: &Inner| outbox(i).into_iter().filter(|j| j["content"]["t"] == "conversation_wiped").collect::<Vec<_>>();
                assert!(wipes(&i).is_empty());
                // Its first message does, to the peer's account, before the message.
                i.announce_session_start("c", &s1, 40)?;
                let w = wipes(&i);
                assert_eq!(w.len(), 1, "{w:?}");
                assert_eq!(w[0]["k"], "account");
                assert_eq!(w[0]["account_id"], PEER, "to the peer, never to our own devices");
                assert_eq!(w[0]["content"], json!({"t": "conversation_wiped", "before": 39, "session": s1}));
                i.insert_message(msg("m3", true, 40, "new topic", Some(s1.clone())))?;
                // Once per session.
                i.announce_session_start("c", &s1, 50)?;
                assert_eq!(wipes(&i).len(), 1);
                // A session whose conversation has nothing earlier announces nothing.
                i.db.borrow().conn.execute("UPDATE messages SET session_id = ?1", [&s1])?;
                let s2 = i.session_new("c")?.session.unwrap().id;
                i.db.borrow().conn.execute("DELETE FROM messages", [])?;
                i.announce_session_start("c", &s2, 60)?;
                assert_eq!(wipes(&i).len(), 1);
                Ok(())
            })
            .await
            .unwrap();
            c.shutdown().await;
        }

        /// What an app from before sessions does with that announcement: the old shape of the
        /// variant decodes it (the new field is unknown), and its wipe up to `before` clears
        /// the earlier messages and keeps the new session's first message.
        #[tokio::test]
        async fn an_older_peer_app_clears_up_to_the_new_session() {
            #[derive(serde::Deserialize, Debug)]
            #[serde(tag = "t", rename_all = "snake_case")]
            enum OldContent {
                ConversationWiped {
                    before: i64,
                    #[serde(default)]
                    peer: Option<String>,
                },
            }
            let sid = "0b0e7a52-2f1c-4c58-9d1e-5a1d4a1f0c11";
            let wire = Content::ConversationWiped { before: 39, peer: None, session: Some(sid.into()) }.encode();
            let plain = crate::crypto::unpad(&wire).unwrap().to_vec();
            assert_eq!(String::from_utf8(plain.clone()).unwrap(), format!(r#"{{"t":"conversation_wiped","before":39,"session":"{sid}"}}"#));
            let OldContent::ConversationWiped { before, peer } = serde_json::from_slice::<OldContent>(&plain).unwrap();
            assert_eq!((before, peer), (39, None));
            // And the other way: what older apps send still decodes here, without a session.
            match Content::decode(&Content::ConversationWiped { before: 5, peer: None, session: None }.encode()).unwrap() {
                Content::ConversationWiped { before, peer, session } => assert_eq!((before, peer, session), (5, None, None)),
                other => panic!("{other:?}"),
            }
            let old_json: Content = serde_json::from_str(r#"{"t":"conversation_wiped","before":7,"peer":"p"}"#).unwrap();
            assert!(matches!(old_json, Content::ConversationWiped { before: 7, session: None, .. }));
            // The old app's handling (receive.rs before sessions: apply_conversation_wiped).
            let dir = tempfile::tempdir().unwrap();
            let c = core(dir.path(), Arc::new(Events::default()));
            c.run(move |i| async move {
                setup(&i)?;
                i.insert_message(msg("m1", false, 10, "old", None))?;
                i.insert_message(msg("m2", true, 20, "older reply", None))?;
                i.insert_message(msg("m3", false, 40, "new topic", Some(sid.into())))?;
                i.apply_conversation_wiped(PEER, before)?;
                assert_eq!(ids(&i.get_messages("c", None, None)?), ["m3"]);
                Ok(())
            })
            .await
            .unwrap();
            c.shutdown().await;
        }
    }

    /// Received session fields are held to the same rules.
    #[test]
    fn received_session_fields_are_limited() {
        let id = "0b0e7a52-2f1c-4c58-9d1e-5a1d4a1f0c11";
        let mut dm = DataMessage { id: id.into(), session: Some(SessionRef { id: id.into(), title: Some(" T\u{202e}itle ".into()) }), ..Default::default() };
        assert!(limit_session_fields(&mut dm));
        assert_eq!(dm.session, Some(SessionRef { id: id.into(), title: Some("Title".into()) }));
        let mut dm = DataMessage { session: Some(SessionRef { id: "../x".into(), title: None }), ..Default::default() };
        assert!(limit_session_fields(&mut dm) && dm.session.is_none(), "a malformed id is dropped");
        let mut dm = DataMessage { group_id: Some(id.into()), session: Some(SessionRef { id: id.into(), title: None }), ..Default::default() };
        assert!(limit_session_fields(&mut dm) && dm.session.is_none(), "not in groups");
        let mut dm = DataMessage { session_title: Some(SessionTitle { id: id.into(), title: "  ".into() }), ..Default::default() };
        assert!(!limit_session_fields(&mut dm), "an empty proposal is dropped");
        let mut dm = DataMessage { session_title: Some(SessionTitle { id: "nope".into(), title: "x".into() }), ..Default::default() };
        assert!(!limit_session_fields(&mut dm));
    }

    /// What older apps of ours do with what sessions put on the wire: the new `DataMessage`
    /// fields are unknown fields (ignored), a title proposal has no text (an older app drops a
    /// message with nothing to show), and the new sync variant does not decode at all, which
    /// receive.rs answers by dropping the payload ("undecodable content") and nothing else.
    #[test]
    fn older_apps_ignore_sessions() {
        use serde::Deserialize;
        // The shapes as they were before sessions (the fields and variants an old app has).
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        struct OldDataMessage {
            id: String,
            #[serde(default)]
            group_id: Option<String>,
            #[serde(default)]
            body: Option<String>,
            #[serde(default)]
            expire_timer: i64,
            sent_at: i64,
        }
        #[derive(Deserialize, Debug)]
        #[serde(tag = "s", rename_all = "snake_case")]
        #[allow(dead_code)]
        enum OldSyncMessage {
            Sent { destination: String, message: OldDataMessage },
            Read { entries: Vec<(String, String)> },
            VaultUpdated,
            ProfileUpdated,
            ViewOnceOpened { sender: String, id: String },
            ProfileKey { key: String },
            VaultResend,
        }
        #[derive(Deserialize, Debug)]
        #[serde(tag = "t", rename_all = "snake_case")]
        #[allow(dead_code)]
        enum OldContent {
            Data(OldDataMessage),
            Sync(OldSyncMessage),
        }
        let sid = "0b0e7a52-2f1c-4c58-9d1e-5a1d4a1f0c11";
        let msg = DataMessage {
            id: "m".into(),
            body: Some("hi".into()),
            session: Some(SessionRef { id: sid.into(), title: Some("Plan".into()) }),
            sent_at: 7,
            ..Default::default()
        };
        let wire = String::from_utf8(crate::crypto::unpad(&Content::Data(msg.clone()).encode()).unwrap().to_vec()).unwrap();
        assert!(wire.contains("\"session\""), "{wire}");
        let OldContent::Data(old) = serde_json::from_str::<OldContent>(&wire).unwrap() else { panic!() };
        assert_eq!((old.id.as_str(), old.body.as_deref(), old.sent_at), ("m", Some("hi"), 7));
        // A synced copy of the same message reads as before too.
        let sent = serde_json::to_string(&Content::Sync(SyncMessage::Sent { destination: "p".into(), message: msg })).unwrap();
        assert!(matches!(serde_json::from_str::<OldContent>(&sent).unwrap(), OldContent::Sync(OldSyncMessage::Sent { .. })));
        // A title proposal: no body, so nothing for an old app to store.
        let proposal = DataMessage { id: "p".into(), session_title: Some(SessionTitle { id: sid.into(), title: "T".into() }), sent_at: 8, ..Default::default() };
        let OldContent::Data(old) = serde_json::from_str::<OldContent>(&serde_json::to_string(&Content::Data(proposal)).unwrap()).unwrap() else { panic!() };
        assert!(old.body.is_none());
        // The sync of the sessions' state: undecodable for an old app (dropped there).
        let state = SessionsState { enabled: true, current: Some(sid.into()), at: 9, sessions: vec![SyncedSession { id: sid.into(), created_at: 1, ..Default::default() }] };
        let sync = String::from_utf8(crate::crypto::unpad(&Content::Sync(SyncMessage::Sessions { peer: "p".into(), state: state.clone() }).encode()).unwrap().to_vec()).unwrap();
        assert!(serde_json::from_str::<OldContent>(&sync).is_err(), "old apps cannot decode it: {sync}");
        // ... and the current app reads it back whole.
        match Content::decode(&Content::Sync(SyncMessage::Sessions { peer: "p".into(), state: state.clone() }).encode()).unwrap() {
            Content::Sync(SyncMessage::Sessions { peer, state: back }) => assert_eq!((peer.as_str(), back), ("p", state)),
            other => panic!("{other:?}"),
        }
        // Messages without sessions carry none of the new fields, and messages from older
        // apps decode as before.
        let plain = serde_json::to_string(&DataMessage { id: "m".into(), body: Some("hi".into()), sent_at: 7, ..Default::default() }).unwrap();
        assert!(!plain.contains("session"), "{plain}");
        let from_old: DataMessage = serde_json::from_str(r#"{"id":"m","body":"hi","sent_at":7}"#).unwrap();
        assert!(from_old.session.is_none() && from_old.session_title.is_none());
    }
}
