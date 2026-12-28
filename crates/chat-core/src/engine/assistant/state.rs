//! Our assistant's state in each direct conversation: whether it answers ("ai"), handed the
//! chat to the user ("escalated") or stepped back because the user writes themself ("human").
//! Stored on the conversation row (`assistant_json`), so it goes wherever the row goes
//! (deletion, temporary mode); never in the vault, never sent. Every change emits
//! `conversation_updated` and `assistant_state`, and adds a local system message.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::llm::{approval_arguments, Paused};
use super::tools::HelpRequest;
use crate::engine::messages::NewMessage;
use crate::engine::Inner;
use crate::error::Result;
use crate::model::StoredSystemEvent;
use crate::util::{new_id, now_ms};

/// As stored.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct ConvState {
    /// "ai" | "escalated" | "human"; None: never engaged here.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub reason_code: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub suggestion: Option<String>,
    /// Consecutive provider failures (the second one escalates).
    #[serde(default)]
    pub failures: u32,
    /// When the last notice was sent (ms).
    #[serde(default)]
    pub notice_at: Option<i64>,
    /// When the user last wrote here themself (ms), for the automatic hand-back.
    #[serde(default)]
    pub human_at: Option<i64>,
    /// When the chat was last handed back (ms): a "talk to a human" request from before was
    /// already dealt with.
    #[serde(default)]
    pub handed_back_at: Option<i64>,
    /// A reply paused at a tool call that waits for the owner's approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<PendingApproval>,
}

/// A paused reply (stored with the conversation, so it survives a restart).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct PendingApproval {
    pub id: String,
    pub created_at: i64,
    /// The assistant that was answering.
    pub assistant_id: String,
    pub connector_name: String,
    /// The tool's original name.
    pub tool: String,
    /// The call's arguments, pretty JSON.
    pub arguments: String,
    /// The newest message when the reply started.
    pub message_id: String,
    pub paused: Paused,
    /// `ask_for_help` was called earlier in this reply.
    #[serde(default)]
    pub help: Option<HelpRequest>,
    /// The owner's answer, once given (the reply then continues).
    #[serde(default)]
    pub decision: Option<bool>,
}

/// A tool call waiting for the owner's approval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub id: String,
    pub connector_name: String,
    pub tool: String,
    /// The call's arguments as JSON text.
    pub arguments: String,
}

/// `assistant_conversation_state` and the `assistant_state` event.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AssistantConvState {
    pub conversation_id: String,
    pub mode: Option<String>,
    pub reason_code: Option<String>,
    pub reason: Option<String>,
    pub suggestion: Option<String>,
    pub approval: Option<Approval>,
}

impl Inner {
    pub(crate) fn assistant_conv_state(&self, conv_id: &str) -> ConvState {
        let json: Option<Option<String>> = self
            .db
            .borrow()
            .conn
            .query_row("SELECT assistant_json FROM conversations WHERE id = ?1", [conv_id], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        json.flatten().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
    }

    /// Stores the state; with `announce`, tells the UI (conversation and state events).
    pub(crate) fn assistant_put_state(&self, conv_id: &str, st: &ConvState, announce: bool) -> Result<()> {
        self.db
            .borrow()
            .conn
            .execute("UPDATE conversations SET assistant_json = ?2 WHERE id = ?1", params![conv_id, serde_json::to_string(st)?])?;
        if announce {
            self.emit_conversation(conv_id);
            self.emit("assistant_state", &self.assistant_state_view(conv_id, st));
        }
        Ok(())
    }

    pub(crate) fn assistant_state_view(&self, conv_id: &str, st: &ConvState) -> AssistantConvState {
        let escalated = st.mode.as_deref() == Some("escalated");
        AssistantConvState {
            conversation_id: conv_id.to_string(),
            mode: st.mode.clone(),
            reason_code: if escalated { st.reason_code.clone() } else { None },
            reason: if escalated { st.reason.clone() } else { None },
            suggestion: if escalated { st.suggestion.clone() } else { None },
            approval: st.pending.as_ref().filter(|p| escalated && p.decision.is_none()).map(|p| Approval {
                id: p.id.clone(),
                connector_name: p.connector_name.clone(),
                tool: p.tool.clone(),
                // From the call that will run, not from the stored text: an older version stored
                // long arguments shortened.
                arguments: p.paused.waiting().map(|c| approval_arguments(&c.input)).unwrap_or_else(|| p.arguments.clone()),
            }),
        }
    }

    /// `Conversation.assistant_mode`: null while the assistant is off.
    pub(crate) fn assistant_mode_label(&self, conv_id: &str) -> Option<String> {
        if !self.assistant_settings().enabled {
            return None;
        }
        self.assistant_conv_state(conv_id).mode
    }

    /// `Conversation.peer_assistant`: the newest incoming message carries the assistant label.
    pub(crate) fn peer_assistant_answering(&self, conv_id: &str) -> bool {
        self.db
            .borrow()
            .conn
            .query_row(
                "SELECT assistant FROM messages WHERE conversation_id = ?1 AND outgoing = 0 AND kind != 'system'
                 ORDER BY received_at DESC, rowid DESC LIMIT 1",
                [conv_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .ok()
            .flatten()
            .flatten()
            .is_some()
    }

    /// A local system message about the assistant (owner side only: never sent, never in
    /// the vault).
    pub(crate) fn assistant_system_message(&self, conv_id: &str, kind: &str, value: Option<String>) -> Result<()> {
        let id = new_id();
        let now = now_ms();
        let inserted = self.insert_message(NewMessage {
            id: id.clone(),
            conversation_id: conv_id.to_string(),
            sender_account_id: String::new(),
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
            sent_at: now,
            received_at: now,
            expires_in: 0,
            expires_at: None,
            system: Some(StoredSystemEvent { kind: kind.to_string(), actor: None, targets: vec![], value }),
            assistant: None,
            wants_human: false,
            assistant_meta: None,
            session_id: self.session_for_local(conv_id),
        })?;
        if inserted {
            self.emit_message(&id, false);
        }
        Ok(())
    }

    /// The user wrote in the conversation themself (here or on another device): an engaged
    /// assistant steps back. Where it never engaged nothing changes.
    pub(crate) fn assistant_on_human_outgoing(&self, conv_id: &str) {
        let mut st = self.assistant_conv_state(conv_id);
        let Some(mode) = st.mode.clone() else { return };
        st.human_at = Some(now_ms());
        let res = if mode == "human" {
            self.assistant_put_state(conv_id, &st, false)
        } else {
            st.mode = Some("human".into());
            st.reason_code = None;
            st.reason = None;
            st.suggestion = None;
            st.failures = 0;
            st.pending = None;
            self.assistant_system_message(conv_id, "assistant_taken_over", None).and_then(|_| self.assistant_put_state(conv_id, &st, true))
        };
        if let Err(e) = res {
            log::warn!("assistant state {conv_id}: {e}");
        }
    }

    /// Hands the conversation to the user: no more answers until they act.
    pub(crate) fn assistant_escalate(&self, conv_id: &str, code: &str, reason: Option<String>, suggestion: Option<String>) -> Result<()> {
        let mut st = self.assistant_conv_state(conv_id);
        st.mode = Some("escalated".into());
        st.reason_code = Some(code.to_string());
        st.reason = reason.clone();
        st.suggestion = suggestion;
        st.failures = 0;
        if code != "approval" {
            st.pending = None;
        }
        self.assistant_system_message(conv_id, "assistant_escalated", Some(reason.unwrap_or_else(|| code.to_string())))?;
        self.assistant_put_state(conv_id, &st, true)
    }

    /// Back to "ai" (hand back, or the automatic hand-back).
    pub(crate) fn assistant_set_ai(&self, conv_id: &str) -> Result<ConvState> {
        let mut st = self.assistant_conv_state(conv_id);
        st.mode = Some("ai".into());
        st.reason_code = None;
        st.reason = None;
        st.suggestion = None;
        st.failures = 0;
        st.pending = None;
        st.handed_back_at = Some(now_ms());
        self.assistant_system_message(conv_id, "assistant_handed_back", None)?;
        self.assistant_put_state(conv_id, &st, true)?;
        Ok(st)
    }
}
