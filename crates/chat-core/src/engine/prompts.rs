//! Structured requests: a question with options that the other side of a direct conversation
//! answers with buttons, the way an AI agent asks for a permission or a choice.
//!
//! A request is an ordinary end-to-end encrypted message (`DataMessage.prompt`) whose `body`
//! says the same in plain text, so an app that does not know requests shows the question and
//! its options as a message. The answer (`DataMessage.prompt_answer`) and the withdrawal
//! (`DataMessage.prompt_cancel`) are modifications of that message, like a reaction; the
//! answer's `body` names what was chosen, for the same older apps.
//!
//! Rules, enforced on both sides:
//! * direct conversations only, and never to or from a bot;
//! * only the recipient answers, once: an answer is final;
//! * only the sender withdraws, and only while the request is open;
//! * past `expires_at` nothing is accepted (a minute of grace for the answerer's clock).
//!
//! The apps do not compose requests; they are sent with `prompt_send` by programs that use
//! an account (crates/dialog-agent).

use std::rc::Rc;

use rusqlite::{params, OptionalExtension};

use super::messages::{MessageRow, NewMessage};
use super::send::Job;
use super::Inner;
use crate::content::{DataMessage, Prompt, PromptAnswer, PromptOption};
use crate::error::{CoreError, Result};
use crate::model::{Message, PromptAnswerView, PromptSendRequest, PromptView};
use crate::sanitize::clean_display_text;
use crate::util::{new_id, now_ms};

pub const MAX_OPTIONS: usize = 10;
pub const MAX_LABEL_CHARS: usize = 64;
pub const MAX_OPTION_ID_BYTES: usize = 32;
pub const MAX_QUESTION_CHARS: usize = 2000;
pub const MAX_ANSWER_TEXT_CHARS: usize = 1000;
/// Longest time a request may stay open when it has a deadline.
pub const MAX_EXPIRES_SECONDS: i64 = 30 * 24 * 3600;
/// Requests of ours that one conversation may have open at once.
pub const MAX_OPEN_PER_CONVERSATION: i64 = 20;
/// An answer stamped this long after the deadline is still taken (clocks differ).
const EXPIRY_GRACE_MS: i64 = 60_000;

const KINDS: [&str; 4] = ["confirm", "single", "multi", "text"];
/// The answers of a "confirm" request ("always": approve, and do not ask again).
const CONFIRM_IDS: [&str; 3] = ["approve", "always", "deny"];

fn valid_option_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_OPTION_ID_BYTES && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
}

/// A request as it may be stored and shown, or None when it is not one (unknown kind, no
/// question, wrong options). Used for what we send and for what we receive.
pub fn sanitize(p: &Prompt) -> Option<Prompt> {
    if !KINDS.contains(&p.kind.as_str()) {
        return None;
    }
    let text: String = p.text.chars().filter(|c| *c == '\n' || !c.is_control()).take(MAX_QUESTION_CHARS).collect();
    let text = text.trim().to_string();
    if text.is_empty() {
        return None;
    }
    if p.options.len() > MAX_OPTIONS {
        return None;
    }
    let mut options: Vec<PromptOption> = Vec::with_capacity(p.options.len());
    for o in &p.options {
        let label = clean_display_text(&o.label, MAX_LABEL_CHARS).trim().to_string();
        if !valid_option_id(&o.id) || options.iter().any(|x| x.id == o.id) {
            return None;
        }
        options.push(PromptOption { id: o.id.clone(), label });
    }
    let (options, allow_text) = match p.kind.as_str() {
        "confirm" => {
            // Approve and deny always, "always approve" when the sender offers it, in that
            // order; the labels may be the sender's own words.
            let label = |id: &str| options.iter().find(|o| o.id == id).map(|o| o.label.clone()).unwrap_or_default();
            if options.iter().any(|o| !CONFIRM_IDS.contains(&o.id.as_str())) {
                return None;
            }
            let mut out = vec![PromptOption { id: "approve".into(), label: label("approve") }];
            if options.iter().any(|o| o.id == "always") {
                out.push(PromptOption { id: "always".into(), label: label("always") });
            }
            out.push(PromptOption { id: "deny".into(), label: label("deny") });
            (out, p.allow_text)
        }
        "text" => (Vec::new(), true),
        _ => {
            if options.is_empty() || options.iter().any(|o| o.label.is_empty()) {
                return None;
            }
            (options, p.allow_text)
        }
    };
    Some(Prompt { text, kind: p.kind.clone(), options, allow_text, expires_at: p.expires_at.filter(|t| *t > 0) })
}

/// The label of an option in the plain-text form (English, like every text the core writes
/// for apps that cannot show the real thing).
fn plain_label(o: &PromptOption) -> &str {
    match (o.label.as_str(), o.id.as_str()) {
        ("", "approve") => "Approve",
        ("", "always") => "Always approve",
        ("", "deny") => "Deny",
        (l, _) => l,
    }
}

/// The request as a text message, for apps that do not know requests.
pub fn fallback_body(p: &Prompt) -> String {
    let mut out = p.text.clone();
    match p.kind.as_str() {
        "confirm" => {
            let labels: Vec<&str> = p.options.iter().map(plain_label).collect();
            out.push_str(&format!("\n\n[{}]", labels.join(" / ")));
        }
        "text" => {}
        _ => {
            out.push('\n');
            for (i, o) in p.options.iter().enumerate() {
                out.push_str(&format!("\n{}. {}", i + 1, plain_label(o)));
            }
        }
    }
    out
}

/// The answer as a text message, for apps that do not know requests.
fn answer_body(p: &Prompt, options: &[String], text: Option<&str>) -> String {
    let mut parts: Vec<String> = options.iter().filter_map(|id| p.options.iter().find(|o| o.id == *id)).map(|o| plain_label(o).to_string()).collect();
    if let Some(t) = text {
        parts.push(t.to_string());
    }
    parts.join(", ")
}

/// Checks an answer against its request; returns it cleaned. `None`: not an answer to it.
fn clean_answer(p: &Prompt, options: &[String], text: Option<&str>) -> Option<(Vec<String>, Option<String>)> {
    let mut chosen: Vec<String> = Vec::new();
    for id in options {
        if !p.options.iter().any(|o| o.id == *id) {
            return None;
        }
        if !chosen.contains(id) {
            chosen.push(id.clone());
        }
    }
    // In the order of the request, whatever order they were pressed in.
    chosen.sort_by_key(|id| p.options.iter().position(|o| o.id == *id));
    if p.kind != "multi" && chosen.len() > 1 {
        return None;
    }
    let text = text
        .map(|t| t.chars().filter(|c| *c == '\n' || !c.is_control()).take(MAX_ANSWER_TEXT_CHARS).collect::<String>().trim().to_string())
        .filter(|t| !t.is_empty());
    if text.is_some() && !p.allow_text {
        return None;
    }
    if chosen.is_empty() && text.is_none() {
        return None;
    }
    Some((chosen, text))
}

struct Stored {
    prompt: Prompt,
    state: String,
    answer: Option<PromptAnswerView>,
}

impl Stored {
    fn expired(&self, at: i64) -> bool {
        self.state == "open" && self.prompt.expires_at.is_some_and(|t| t <= at)
    }
}

impl Inner {
    fn stored_prompt(&self, message_id: &str) -> Option<Stored> {
        let row: Option<(String, String, Option<String>)> = self
            .db
            .borrow()
            .conn
            .query_row("SELECT json, state, answer_json FROM prompts WHERE message_id = ?1", [message_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .ok()
            .flatten();
        let (json, state, answer) = row?;
        Some(Stored { prompt: serde_json::from_str(&json).ok()?, state, answer: answer.and_then(|a| serde_json::from_str(&a).ok()) })
    }

    /// Records the request of a message that was just stored.
    pub(super) fn store_prompt(&self, message_id: &str, prompt: &Prompt) -> Result<()> {
        self.db.borrow().conn.execute(
            "INSERT OR IGNORE INTO prompts (message_id, json) VALUES (?1, ?2)",
            params![message_id, serde_json::to_string(prompt)?],
        )?;
        Ok(())
    }

    /// The request to put into the wire message of a stored outgoing message.
    pub(super) fn prompt_of(&self, message_id: &str) -> Option<Prompt> {
        self.stored_prompt(message_id).map(|s| s.prompt)
    }

    /// The request of a message for the UI (none for any other message).
    pub(super) fn prompt_view(&self, row: &MessageRow) -> Option<PromptView> {
        if row.deleted {
            return None;
        }
        let s = self.stored_prompt(&row.id)?;
        let state = if s.expired(now_ms()) { "expired".to_string() } else { s.state.clone() };
        Some(PromptView {
            kind: s.prompt.kind,
            text: s.prompt.text,
            options: s.prompt.options,
            allow_text: s.prompt.allow_text,
            expires_at: s.prompt.expires_at,
            state,
            answer: s.answer,
        })
    }

    fn close_prompt(&self, message_id: &str, state: &str, answer: Option<&PromptAnswerView>, at: i64) -> Result<bool> {
        let n = self.db.borrow().conn.execute(
            "UPDATE prompts SET state = ?2, answer_json = ?3, closed_at = ?4 WHERE message_id = ?1 AND state = 'open'",
            params![message_id, state, answer.map(serde_json::to_string).transpose()?, at],
        )?;
        Ok(n > 0)
    }

    fn prompt_changed(&self, row: &MessageRow) {
        self.emit_message(&row.id, false);
        self.emit_conversation(&row.conversation_id);
    }

    // --- commands -------------------------------------------------------------------------

    /// Sends a structured request to the peer of a direct conversation.
    pub async fn prompt_send(self: &Rc<Self>, req: PromptSendRequest) -> Result<Message> {
        let conv = self.conversation_row(&req.conversation_id)?;
        let Some(peer) = conv.peer_account_id.clone() else {
            return Err(CoreError::invalid("requests are sent in direct conversations only"));
        };
        if self.is_bot(&peer) {
            return Err(CoreError::invalid("bots receive text messages only"));
        }
        self.check_can_send(&conv)?;
        let now = now_ms();
        let kind = req.kind.unwrap_or_else(|| "confirm".into());
        let options: Vec<PromptOption> = req
            .options
            .into_iter()
            .enumerate()
            .map(|(i, o)| PromptOption { id: o.id.unwrap_or_else(|| (i + 1).to_string()), label: o.label })
            .collect();
        let expires_at = match req.expires_in {
            Some(s) if s > 0 => Some(now + s.min(MAX_EXPIRES_SECONDS) * 1000),
            _ => None,
        };
        let prompt = sanitize(&Prompt { text: req.text, kind, options, allow_text: req.allow_text, expires_at })
            .ok_or_else(|| CoreError::invalid("invalid request: a question, a known kind, and for \"single\" and \"multi\" 1-10 options with unique ids and labels"))?;
        let open: i64 = self.db.borrow().conn.query_row(
            "SELECT COUNT(*) FROM prompts p JOIN messages m ON m.id = p.message_id
             WHERE m.conversation_id = ?1 AND m.outgoing = 1 AND m.deleted = 0 AND p.state = 'open'
               AND (json_extract(p.json, '$.expires_at') IS NULL OR json_extract(p.json, '$.expires_at') > ?2)",
            params![conv.id, now],
            |r| r.get(0),
        )?;
        if open >= MAX_OPEN_PER_CONVERSATION {
            return Err(CoreError::invalid("too many open requests in this conversation: wait for answers or cancel some"));
        }
        self.accept_on_send(&conv.id)?;
        let session_id = self.session_for_send(&conv.id, req.session_id.as_deref())?;
        if let Some(s) = &session_id {
            self.auto_title_session(&conv.id, s, &prompt.text)?;
        }
        if let Some(s) = &session_id {
            self.announce_session_start(&conv.id, s, now)?;
        }
        let id = new_id();
        self.insert_message(NewMessage {
            id: id.clone(),
            conversation_id: conv.id.clone(),
            sender_account_id: self.me()?,
            sender_device: self.session()?.account.device_id,
            outgoing: true,
            body: Some(fallback_body(&prompt)),
            attachments: vec![],
            location: None,
            contacts: vec![],
            mentions: vec![],
            reply_to_id: None,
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
        self.store_prompt(&id, &prompt)?;
        if req.silent {
            self.mark_silent(&id)?;
        }
        self.enqueue(&Job::Message { message_id: id.clone() })?;
        self.emit_conversation(&conv.id);
        self.get_message(&id)
    }

    /// Answers a request we received. Final: a request is answered once.
    pub fn prompt_answer(self: &Rc<Self>, message_id: &str, options: &[String], text: Option<&str>) -> Result<Message> {
        let row = self.message_row(message_id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        let stored = self.stored_prompt(message_id).filter(|_| !row.deleted).ok_or_else(|| CoreError::invalid("this message is not a request"))?;
        if row.outgoing {
            return Err(CoreError::invalid("only the recipient answers a request"));
        }
        let now = now_ms();
        if stored.expired(now) {
            return Err(CoreError::invalid("this request has expired"));
        }
        if stored.state != "open" {
            return Err(CoreError::invalid("this request is closed"));
        }
        let (options, text) = clean_answer(&stored.prompt, options, text).ok_or_else(|| CoreError::invalid("this is not an answer to the request"))?;
        let conv = self.conversation_row(&row.conversation_id)?;
        self.check_can_send(&conv)?;
        // Answering a message request accepts it, like any reply.
        self.accept_on_send(&conv.id)?;
        let answer = PromptAnswerView { options: options.clone(), text: text.clone(), at: now };
        if !self.close_prompt(message_id, "answered", Some(&answer), now)? {
            return Err(CoreError::invalid("this request is closed"));
        }
        let dm = DataMessage {
            id: new_id(),
            sent_at: now,
            expire_timer: conv.disappearing_seconds,
            body: Some(answer_body(&stored.prompt, &options, text.as_deref())),
            prompt_answer: Some(PromptAnswer { target_id: message_id.to_string(), options, text }),
            session: self.session_ref_for(&conv.id, self.session_for_send(&conv.id, None)?.as_deref()),
            ..Default::default()
        };
        self.enqueue(&Job::Data { conversation_id: conv.id.clone(), data: dm })?;
        self.assistant_on_human_outgoing(&conv.id);
        self.prompt_changed(&row);
        self.get_message(message_id)
    }

    /// Withdraws a request of ours that is still open.
    pub fn prompt_cancel(&self, message_id: &str) -> Result<Message> {
        let row = self.message_row(message_id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        let stored = self.stored_prompt(message_id).ok_or_else(|| CoreError::invalid("this message is not a request"))?;
        if !row.outgoing {
            return Err(CoreError::invalid("only the sender cancels a request"));
        }
        let now = now_ms();
        if stored.state != "open" || stored.expired(now) || !self.close_prompt(message_id, "cancelled", None, now)? {
            return Err(CoreError::invalid("this request is closed"));
        }
        let conv = self.conversation_row(&row.conversation_id)?;
        let dm = DataMessage {
            id: new_id(),
            sent_at: now,
            expire_timer: conv.disappearing_seconds,
            prompt_cancel: Some(message_id.to_string()),
            ..Default::default()
        };
        self.enqueue(&Job::Data { conversation_id: conv.id, data: dm })?;
        self.prompt_changed(&row);
        self.get_message(message_id)
    }

    // --- received -------------------------------------------------------------------------

    /// `sender` (the peer, or we on another device) answered the request `a.target_id`.
    pub(super) fn apply_prompt_answer(&self, conv_id: &str, sender: &str, a: &PromptAnswer, sent_at: i64) -> Result<()> {
        let Some(row) = self.message_row(&a.target_id)?.filter(|r| r.conversation_id == conv_id && !r.deleted) else { return Ok(()) };
        let Some(stored) = self.stored_prompt(&row.id) else { return Ok(()) };
        // Never the author's own answer, and only in a direct conversation.
        if row.sender_account_id == sender || self.conversation_row(conv_id)?.peer_account_id.is_none() {
            return Ok(());
        }
        if stored.state != "open" || stored.prompt.expires_at.is_some_and(|t| sent_at > t + EXPIRY_GRACE_MS) {
            return Ok(());
        }
        let Some((options, text)) = clean_answer(&stored.prompt, &a.options, a.text.as_deref()) else {
            log::warn!("dropping an answer that does not fit its request");
            return Ok(());
        };
        if self.close_prompt(&row.id, "answered", Some(&PromptAnswerView { options, text, at: sent_at }), sent_at)? {
            self.prompt_changed(&row);
        }
        Ok(())
    }

    /// `sender` withdrew their own request `target`.
    pub(super) fn apply_prompt_cancel(&self, conv_id: &str, sender: &str, target: &str, sent_at: i64) -> Result<()> {
        let Some(row) = self.message_row(target)?.filter(|r| r.conversation_id == conv_id) else { return Ok(()) };
        if row.sender_account_id != sender {
            return Ok(());
        }
        if self.close_prompt(&row.id, "cancelled", None, sent_at)? {
            self.prompt_changed(&row);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opt(id: &str, label: &str) -> PromptOption {
        PromptOption { id: id.into(), label: label.into() }
    }

    fn prompt(kind: &str, options: Vec<PromptOption>, allow_text: bool) -> Prompt {
        Prompt { text: "Deploy to production?".into(), kind: kind.into(), options, allow_text, expires_at: None }
    }

    #[test]
    fn confirm_always_has_approve_and_deny() {
        let p = sanitize(&prompt("confirm", vec![], false)).unwrap();
        assert_eq!(p.options, vec![opt("approve", ""), opt("deny", "")]);
        assert_eq!(fallback_body(&p), "Deploy to production?\n\n[Approve / Deny]");
        let p = sanitize(&prompt("confirm", vec![opt("deny", "No way"), opt("approve", "Pay 200 lei")], false)).unwrap();
        assert_eq!(p.options, vec![opt("approve", "Pay 200 lei"), opt("deny", "No way")]);
        assert!(sanitize(&prompt("confirm", vec![opt("maybe", "Maybe")], false)).is_none());
    }

    /// "Always approve": a third answer of a confirm request, only when the sender offers it.
    #[test]
    fn confirm_may_offer_always() {
        let p = sanitize(&prompt("confirm", vec![opt("deny", ""), opt("always", ""), opt("approve", "")], false)).unwrap();
        assert_eq!(p.options, vec![opt("approve", ""), opt("always", ""), opt("deny", "")]);
        assert_eq!(fallback_body(&p), "Deploy to production?\n\n[Approve / Always approve / Deny]");
        let p = sanitize(&prompt("confirm", vec![opt("always", "Allow Bash for this session")], false)).unwrap();
        assert_eq!(p.options, vec![opt("approve", ""), opt("always", "Allow Bash for this session"), opt("deny", "")]);
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(clean_answer(&p, &ids(&["always"]), None), Some((ids(&["always"]), None)));
        assert!(clean_answer(&p, &ids(&["approve", "always"]), None).is_none(), "one answer only");
        assert_eq!(answer_body(&p, &ids(&["always"]), None), "Allow Bash for this session");
        let plain = sanitize(&prompt("confirm", vec![], false)).unwrap();
        assert!(clean_answer(&plain, &ids(&["always"]), None).is_none(), "not offered, not accepted");
        // An older app reads the request as text and the answer as its body.
        assert_eq!(answer_body(&sanitize(&prompt("confirm", vec![opt("always", "")], false)).unwrap(), &ids(&["always"]), None), "Always approve");
    }

    #[test]
    fn options_are_checked() {
        assert!(sanitize(&prompt("single", vec![], false)).is_none(), "a choice needs options");
        assert!(sanitize(&prompt("single", vec![opt("a", "A"), opt("a", "B")], false)).is_none(), "duplicate id");
        assert!(sanitize(&prompt("single", vec![opt("a b", "A")], false)).is_none(), "id with a space");
        assert!(sanitize(&prompt("single", vec![opt("a", "  ")], false)).is_none(), "empty label");
        assert!(sanitize(&prompt("single", (0..11).map(|i| opt(&i.to_string(), "x")).collect(), false)).is_none(), "too many");
        assert!(sanitize(&prompt("poll", vec![opt("a", "A")], false)).is_none(), "unknown kind");
        assert!(sanitize(&Prompt { text: " \n ".into(), ..prompt("confirm", vec![], false) }).is_none(), "no question");
        let p = sanitize(&prompt("multi", vec![opt("a", &"x".repeat(100)), opt("b", "B\u{202e}")], false)).unwrap();
        assert_eq!(p.options[0].label.chars().count(), MAX_LABEL_CHARS);
        assert_eq!(p.options[1].label, "B");
        let p = sanitize(&prompt("text", vec![opt("a", "A")], false)).unwrap();
        assert!(p.options.is_empty() && p.allow_text, "a text request has no options and takes text");
        assert_eq!(fallback_body(&sanitize(&prompt("single", vec![opt("a", "Red"), opt("b", "Blue")], false)).unwrap()), "Deploy to production?\n\n1. Red\n2. Blue");
    }

    #[test]
    fn answers_fit_the_request() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let single = sanitize(&prompt("single", vec![opt("a", "A"), opt("b", "B")], false)).unwrap();
        assert_eq!(clean_answer(&single, &ids(&["b"]), None), Some((ids(&["b"]), None)));
        assert!(clean_answer(&single, &ids(&["a", "b"]), None).is_none(), "one choice only");
        assert!(clean_answer(&single, &ids(&["z"]), None).is_none(), "unknown option");
        assert!(clean_answer(&single, &ids(&[]), None).is_none(), "nothing chosen");
        assert!(clean_answer(&single, &ids(&["a"]), Some("why")).is_none(), "text was not asked for");
        let multi = sanitize(&prompt("multi", vec![opt("a", "A"), opt("b", "B")], true)).unwrap();
        assert_eq!(clean_answer(&multi, &ids(&["b", "a", "b"]), Some(" both ")), Some((ids(&["a", "b"]), Some("both".into()))));
        assert_eq!(clean_answer(&multi, &ids(&[]), Some("neither")), Some((ids(&[]), Some("neither".into()))));
        let text = sanitize(&prompt("text", vec![], false)).unwrap();
        assert!(clean_answer(&text, &ids(&[]), Some("  ")).is_none());
        assert_eq!(answer_body(&multi, &ids(&["a", "b"]), Some("both")), "A, B, both");
        let confirm = sanitize(&prompt("confirm", vec![], false)).unwrap();
        assert_eq!(answer_body(&confirm, &ids(&["deny"]), None), "Deny");
    }

    /// What arrives is held to the same rules, and what does not hold stays a text message.
    #[test]
    fn received_requests_are_limited() {
        use super::super::receive::limit_incoming;
        let id = "0b0e7a52-2f1c-4c58-9d1e-5a1d4a1f0c11";
        let with = |f: &dyn Fn(&mut DataMessage)| {
            let mut dm = DataMessage { id: id.into(), prompt: Some(prompt("single", vec![opt("a", "A")], false)), sent_at: 1, ..Default::default() };
            f(&mut dm);
            let kept = limit_incoming(&mut dm);
            (kept, dm)
        };
        let (kept, dm) = with(&|_| {});
        assert!(kept && dm.prompt.is_some());
        assert_eq!(dm.body.as_deref(), Some("Deploy to production?\n\n1. A"), "a request always has its text");
        let (_, dm) = with(&|d| d.body = Some("the sender's own words".into()));
        assert_eq!(dm.body.as_deref(), Some("the sender's own words"));
        let (kept, dm) = with(&|d| d.group_id = Some(id.into()));
        assert!(kept && dm.prompt.is_none(), "not in groups");
        let (kept, dm) = with(&|d| d.prompt.as_mut().unwrap().kind = "poll".into());
        assert!(kept && dm.prompt.is_none() && dm.body.is_none(), "an unknown kind is not a request");
        let (kept, _) = with(&|d| d.prompt_answer = Some(PromptAnswer { target_id: "../x".into(), ..Default::default() }));
        assert!(!kept, "an answer names a message id");
        let (kept, _) = with(&|d| d.prompt_cancel = Some("not an id".into()));
        assert!(!kept);
        let (kept, _) = with(&|d| d.prompt_answer = Some(PromptAnswer { target_id: id.into(), options: vec!["a".into(); 11], text: None }));
        assert!(!kept, "more options than a request can have");
    }

    /// Apps from before requests read the same messages: a request is a message with a
    /// text, and a message without a request has none of the new fields.
    #[test]
    fn older_apps_read_the_same_messages() {
        #[derive(serde::Deserialize)]
        struct OldDataMessage {
            id: String,
            body: Option<String>,
            sent_at: i64,
        }
        let p = sanitize(&prompt("confirm", vec![], false)).unwrap();
        let dm = DataMessage { id: "m".into(), body: Some(fallback_body(&p)), prompt: Some(p), sent_at: 7, ..Default::default() };
        let wire = serde_json::to_string(&dm).unwrap();
        let old: OldDataMessage = serde_json::from_str(&wire).unwrap();
        assert_eq!((old.id.as_str(), old.body.as_deref(), old.sent_at), ("m", Some("Deploy to production?\n\n[Approve / Deny]"), 7));
        let plain = serde_json::to_string(&DataMessage { id: "m".into(), body: Some("hi".into()), sent_at: 7, ..Default::default() }).unwrap();
        assert!(!plain.contains("prompt"), "{plain}");
        // And a message from an older app, without the fields, is read as before.
        let from_old: DataMessage = serde_json::from_str(r#"{"id":"m","body":"hi","sent_at":7}"#).unwrap();
        assert!(from_old.prompt.is_none() && from_old.prompt_answer.is_none() && from_old.prompt_cancel.is_none());
    }
}
