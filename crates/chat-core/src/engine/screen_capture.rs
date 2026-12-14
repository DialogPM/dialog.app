//! Screenshot notices: when the app can tell that a screenshot was taken, or the screen started
//! being recorded, while a view-once or disappearing message was on screen, the other members of
//! the chat are told with a line in the chat ("Ana took a screenshot").
//!
//! Only the app can know what was on screen, so it calls `report_screen_capture` with the chat
//! and whether a view-once message was open. The rule is decided here:
//! * a view-once message open: always announced;
//! * otherwise only when the chat has disappearing messages (its timer, or a message with a
//!   timer in it) and the chat's screenshot notices are on (`conversations.screenshot_notices`,
//!   on by default).
//!
//! The notice is a `DataMessage.screen_capture` ("screenshot" | "recording") without a body:
//! apps from before this feature drop it. It is stored as a system message "screen_captured"
//! (actor: who took it) on every device of the chat, ours included, and goes away with the chat's
//! disappearing timer like the messages around it. One person's notices show at most once every
//! [`NOTICE_GAP_MS`] per kind (an app or a modified client cannot flood the chat with them).
//!
//! The setting is the chat's, seen by all its members: in a direct chat either person changes it,
//! in a group the admins of the end-to-end attested member list (engine/attest.rs). A change is a
//! `DataMessage.screenshot_notices` and a "screenshot_notices_changed" line in the chat (value
//! "on" | "off"). Members who join a group later, and devices linked later, start from "on" (the
//! setting of a group is not part of the group state the server keeps); a device linked later
//! takes the value from the vault record of the conversation.
//!
//! What the apps can detect (the apps document it where they report):
//! * iOS: screenshots (`userDidTakeScreenshotNotification`, after the fact) and recording,
//!   mirroring or AirPlay (`UIScreen.capturedDidChangeNotification`);
//! * Android 14 and newer: screenshots (`Activity.registerScreenCaptureCallback`), not
//!   recordings; older Android versions give no reliable signal. While "Block screenshots" is on
//!   (the default, and always while a view-once message is open) Android blocks the capture
//!   itself and there is nothing to announce;
//! * desktop (macOS, Windows, Linux): no reliable signal, nothing is announced; "Block
//!   screenshots" keeps the window out of captures where the system allows it.
//!
//! This is a courtesy between cooperating apps: a modified app, another device's camera or a
//! system without these signals takes pictures without any notice.

use rusqlite::{params, OptionalExtension};
use serde::Deserialize;

use super::conversations::ConversationRow;
use super::send::Job;
use super::Inner;
use crate::content::DataMessage;
use crate::error::{CoreError, Result};
use crate::util::{new_id, now_ms};

/// What can be announced.
pub const KINDS: &[&str] = &["screenshot", "recording"];

/// One person's notices of one kind show at most once in this long, per chat.
pub const NOTICE_GAP_MS: i64 = 10_000;

/// System message of a notice (value: the kind).
pub const NOTICE_EVENT: &str = "screen_captured";
/// System message of a change of the setting (value: "on" | "off").
pub const SETTING_EVENT: &str = "screenshot_notices_changed";

#[derive(Debug, Clone, Deserialize)]
pub struct ScreenCaptureRequest {
    pub conversation_id: String,
    /// "screenshot" | "recording".
    pub kind: String,
    /// A view-once message was open (its viewer was on screen).
    #[serde(default)]
    pub view_once: bool,
}

/// Receive-side rule (engine/receive.rs `limit_incoming`): a notice names one of [`KINDS`],
/// and is nothing else. Returns false when the message must be dropped.
pub(super) fn limit_screen_capture_fields(dm: &mut DataMessage) -> bool {
    match &dm.screen_capture {
        None => true,
        Some(k) => KINDS.contains(&k.as_str()) && dm.body.is_none() && dm.attachments.is_empty() && dm.once_text.is_none(),
    }
}

impl Inner {
    /// The app saw a screenshot or a screen recording start while this chat was on screen.
    /// Returns whether a notice was sent (false: the rule says nothing is announced here).
    pub fn report_screen_capture(&self, req: ScreenCaptureRequest) -> Result<bool> {
        if !KINDS.contains(&req.kind.as_str()) {
            return Err(CoreError::invalid("kind must be \"screenshot\" or \"recording\""));
        }
        let conv = self.conversation_row(&req.conversation_id)?;
        if !self.screen_capture_applies(&conv, req.view_once)? {
            return Ok(false);
        }
        // A chat we cannot write to (blocked, left the group, a bot): nobody to tell.
        if self.check_can_send(&conv).is_err() || conv.peer_account_id.as_deref().is_some_and(|p| self.is_bot(p)) {
            return Ok(false);
        }
        let me = self.me()?;
        let now = now_ms();
        if self.recent_notice(&conv.id, &me, &req.kind, now)? {
            return Ok(false);
        }
        let dm = DataMessage {
            id: new_id(),
            sent_at: now,
            expire_timer: conv.disappearing_seconds,
            screen_capture: Some(req.kind.clone()),
            ..Default::default()
        };
        self.insert_system_message_expiring(&conv.id, NOTICE_EVENT, Some(me), vec![], Some(req.kind), Some(dm.id.clone()), now, conv.disappearing_seconds)?;
        self.enqueue(&Job::Data { conversation_id: conv.id.clone(), data: dm })?;
        Ok(true)
    }

    /// Whether a capture in this chat is announced: a view-once message of the chat was open,
    /// or the chat has disappearing messages and its notices are on.
    fn screen_capture_applies(&self, conv: &ConversationRow, view_once: bool) -> Result<bool> {
        let db = self.db.borrow();
        if view_once {
            let any: Option<i64> = db
                .conn
                .query_row("SELECT 1 FROM messages WHERE conversation_id = ?1 AND view_once != 0 LIMIT 1", [&conv.id], |r| r.get(0))
                .optional()?;
            return Ok(any.is_some());
        }
        if !conv.screenshot_notices {
            return Ok(false);
        }
        if conv.disappearing_seconds > 0 {
            return Ok(true);
        }
        let any: Option<i64> = db
            .conn
            .query_row(
                "SELECT 1 FROM messages WHERE conversation_id = ?1 AND kind != 'system' AND deleted = 0
                   AND (expires_in > 0 OR expires_at IS NOT NULL) LIMIT 1",
                [&conv.id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(any.is_some())
    }

    /// A notice of this kind from `who` was recorded in the chat within [`NOTICE_GAP_MS`].
    fn recent_notice(&self, conv_id: &str, who: &str, kind: &str, now: i64) -> Result<bool> {
        let rows: Vec<Option<String>> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(
                "SELECT system_json FROM messages WHERE conversation_id = ?1 AND kind = 'system' AND sender_account_id = ?2
                   AND received_at > ?3 AND system_json LIKE '%\"screen_captured\"%'",
            )?;
            let rows = st.query_map(params![conv_id, who, now - NOTICE_GAP_MS], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        Ok(rows.into_iter().flatten().any(|j| {
            serde_json::from_str::<crate::model::StoredSystemEvent>(&j)
                .is_ok_and(|e| e.kind == NOTICE_EVENT && e.value.as_deref() == Some(kind))
        }))
    }

    /// A notice from a member of the chat (or from another device of ours).
    pub(super) fn apply_screen_capture(&self, conv_id: &str, sender: &str, kind: &str, id: &str, sent_at: i64, outgoing: bool) -> Result<()> {
        let conv = self.conversation_row(conv_id)?;
        if let Some(g) = &conv.group_id {
            if !outgoing && !self.is_attested_member(g, sender) {
                log::warn!("ignoring a screenshot notice from {sender}: not a member");
                return Ok(());
            }
        }
        if self.recent_notice(conv_id, sender, kind, now_ms())? {
            return Ok(());
        }
        self.insert_system_message_expiring(
            conv_id,
            NOTICE_EVENT,
            Some(sender.to_string()),
            vec![],
            Some(kind.to_string()),
            Some(id.to_string()),
            sent_at,
            conv.disappearing_seconds,
        )
    }

    /// Turns the chat's screenshot notices on or off, for every member (set_conversation_settings).
    pub(super) fn set_screenshot_notices(&self, row: &ConversationRow, on: bool) -> Result<()> {
        if row.screenshot_notices == on {
            return Ok(());
        }
        let me = self.me()?;
        if let Some(g) = &row.group_id {
            if !self.is_attested_admin(g, &me) {
                return Err(CoreError::new(crate::error::ErrorCode::Forbidden, "only group admins change screenshot notices"));
            }
        }
        self.check_can_send(row)?;
        self.db.borrow().conn.execute("UPDATE conversations SET screenshot_notices = ?2 WHERE id = ?1", params![row.id, on])?;
        let now = now_ms();
        let dm = DataMessage {
            id: new_id(),
            sent_at: now,
            expire_timer: row.disappearing_seconds,
            screenshot_notices: Some(on),
            ..Default::default()
        };
        self.insert_system_message(&row.id, SETTING_EVENT, Some(me), vec![], Some(on_off(on).into()), Some(dm.id.clone()), now)?;
        self.enqueue(&Job::Data { conversation_id: row.id.clone(), data: dm })
    }

    /// A member (or another device of ours) changed the chat's screenshot notices.
    pub(super) fn apply_screenshot_notices(&self, conv_id: &str, sender: &str, on: bool, id: &str, sent_at: i64, outgoing: bool) -> Result<()> {
        let row = self.conversation_row(conv_id)?;
        if let Some(g) = &row.group_id {
            if !self.is_attested_admin(g, sender) {
                if !outgoing {
                    log::warn!("ignoring a change of screenshot notices from {sender}: not an attested admin");
                }
                return Ok(());
            }
        }
        if row.screenshot_notices == on {
            return Ok(());
        }
        self.db.borrow().conn.execute("UPDATE conversations SET screenshot_notices = ?2 WHERE id = ?1", params![conv_id, on])?;
        self.insert_system_message(conv_id, SETTING_EVENT, Some(sender.to_string()), vec![], Some(on_off(on).into()), Some(id.to_string()), sent_at)?;
        self.vault_put_conversation(conv_id);
        self.emit_conversation(conv_id);
        Ok(())
    }
}

fn on_off(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_are_checked() {
        let notice = |k: &str| DataMessage { id: "n".into(), screen_capture: Some(k.into()), sent_at: 1, ..Default::default() };
        for k in KINDS {
            assert!(limit_screen_capture_fields(&mut notice(k)), "{k}");
        }
        for k in ["", "photo", "SCREENSHOT", "screenshot "] {
            assert!(!limit_screen_capture_fields(&mut notice(k)), "{k:?} accepted");
        }
        // A notice carries nothing else.
        let mut with_body = notice("screenshot");
        with_body.body = Some("look".into());
        assert!(!limit_screen_capture_fields(&mut with_body));
        let mut with_text = notice("screenshot");
        with_text.once_text = Some("x".into());
        assert!(!limit_screen_capture_fields(&mut with_text));
        // Ordinary messages pass.
        let mut plain = DataMessage { id: "p".into(), body: Some("hi".into()), ..Default::default() };
        assert!(limit_screen_capture_fields(&mut plain));
        // Older apps: no body, so they drop it (engine/receive.rs "empty message").
        let wire = serde_json::to_value(notice("recording")).unwrap();
        assert!(wire.get("body").is_none());
        assert_eq!(wire["screen_capture"], "recording");
    }
}
