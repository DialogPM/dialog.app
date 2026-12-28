//! Virtual assistant: an AI model answers direct messages for the user, with their own API
//! key (BYOK), on the desktop where it was configured, while the app is open and unlocked.
//!
//! Nothing here touches the server or the vault: settings, sources, assistants, provider keys
//! and connectors live only in this device's encrypted database, so a device with no
//! configuration (the phone) never runs anything. The only trace other devices see is in the
//! messages themselves: our assistant's messages carry `assistant: "reply" | "notice"` inside
//! the encrypted content (content.rs), so they are labelled everywhere, and a human message of
//! ours from another device (which has no label) makes the assistant step back.
//!
//! Layout: `settings` (global settings and the pure rules), `store` (what the user
//! configures), `llm` (the provider client and the reply loop), `tools` (what a model may
//! call), `mcp` / `oauth` / `connectors` (remote MCP connectors and their tools), `state`
//! (per-conversation mode and pending approvals) and `runner` (when and how it answers).

mod connectors;
mod llm;
mod mcp;
mod oauth;
mod runner;
mod settings;
mod state;
mod store;
mod tools;

use std::rc::Rc;

use serde::{Deserialize, Serialize};

pub use connectors::{ConnectorBeginRequest, ConnectorSaveRequest, ConnectorSession, ConnectorSessionRequest};
pub use runner::{normalize_label, Runtime};
pub use settings::{AssistantSettings, EscalateRules, Schedule};
pub use state::{Approval, AssistantConvState};
pub use store::{Assistant, AssistantSource, Connector, ConnectorTool, ProviderConnection, ProviderModel};
pub use tools::{AssistantTool, ToolPermission};

use super::Inner;
use crate::error::{CoreError, Result};
use crate::util::{new_id, now_ms};
use store::{StoredProvider, MAX_SOURCE_CHARS};

/// `assistant_status`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AssistantStatus {
    /// Enabled, with at least one active assistant that has a usable model.
    pub active: bool,
    /// Conversations our assistant answered in the last 24 hours.
    pub conversations_24h: i64,
    /// Conversations handed to the user (escalated).
    pub needs_you: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SourceSaveRequest {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TestMessage {
    /// "user" | "assistant".
    pub role: String,
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AssistantTestRequest {
    pub assistant: Assistant,
    #[serde(default)]
    pub messages: Vec<TestMessage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AssistantTestResult {
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderTestRequest {
    pub kind: String,
    #[serde(default)]
    pub base_url: Option<String>,
    pub api_key: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderModels {
    pub models: Vec<ProviderModel>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderAddRequest {
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub base_url: Option<String>,
    pub api_key: String,
    #[serde(default)]
    pub enabled_models: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProviderModelsRequest {
    pub id: String,
    pub enabled_models: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConnectorPermissionRequest {
    pub id: String,
    pub tool: String,
    pub permission: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ApproveRequest {
    pub conversation_id: String,
    pub approval_id: String,
    pub approve: bool,
}

/// A pending approval older than this is discarded instead of run.
const APPROVAL_MAX_AGE_MS: i64 = 24 * 3600 * 1000;

fn clean_list(ids: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for i in ids {
        let i = i.trim().to_string();
        if !i.is_empty() && !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

fn one_of(v: &str, allowed: &[&str], what: &str) -> Result<()> {
    if allowed.contains(&v) {
        Ok(())
    } else {
        Err(CoreError::invalid(format!("{what} must be one of {}", allowed.join(", "))))
    }
}

impl Inner {
    // --- settings ---------------------------------------------------------------------

    pub fn assistant_get_settings(&self) -> AssistantSettings {
        self.assistant_settings()
    }

    pub fn assistant_set_settings(self: &Rc<Self>, s: AssistantSettings) -> Result<AssistantSettings> {
        let before = self.assistant_settings();
        let s = s.normalized();
        self.assistant_store_settings(&s)?;
        self.emit("assistant_settings", &s);
        if before.enabled != s.enabled {
            if !s.enabled {
                self.assistant_stop();
            }
            // `assistant_mode` is shown only while enabled.
            for conv in self.assistant_engaged_conversations()? {
                self.emit_conversation(&conv);
            }
        }
        Ok(s)
    }

    fn assistant_engaged_conversations(&self) -> Result<Vec<String>> {
        let db = self.db.borrow();
        let mut st = db.conn.prepare("SELECT id FROM conversations WHERE json_extract(assistant_json, '$.mode') IS NOT NULL")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn assistant_status(&self) -> Result<AssistantStatus> {
        let s = self.assistant_settings();
        let usable = self.assistants().iter().any(|a| a.active && self.assistant_model(a).is_some());
        let db = self.db.borrow();
        let conversations_24h = db.conn.query_row(
            "SELECT COUNT(DISTINCT conversation_id) FROM messages WHERE outgoing = 1 AND assistant = 'reply' AND sent_at > ?1",
            [now_ms() - 24 * 3600 * 1000],
            |r| r.get(0),
        )?;
        let needs_you =
            db.conn.query_row("SELECT COUNT(*) FROM conversations WHERE json_extract(assistant_json, '$.mode') = 'escalated'", [], |r| r.get(0))?;
        Ok(AssistantStatus { active: s.enabled && usable, conversations_24h, needs_you })
    }

    // --- knowledge sources --------------------------------------------------------------

    pub fn assistant_sources_list(&self) -> Vec<AssistantSource> {
        self.assistant_sources()
    }

    pub fn assistant_source_save(&self, req: SourceSaveRequest) -> Result<AssistantSource> {
        let name = req.name.trim().chars().take(200).collect::<String>();
        if name.is_empty() {
            return Err(CoreError::invalid("the source needs a name"));
        }
        if req.text.chars().count() > MAX_SOURCE_CHARS {
            return Err(CoreError::invalid(format!("a source holds at most {MAX_SOURCE_CHARS} characters")));
        }
        let mut all = self.assistant_sources();
        let id = req.id.filter(|i| !i.trim().is_empty());
        let src = AssistantSource { id: id.clone().unwrap_or_else(new_id), name, text: req.text, updated_at: now_ms() };
        match id.and_then(|i| all.iter().position(|s| s.id == i)) {
            Some(pos) => all[pos] = src.clone(),
            None => all.push(src.clone()),
        }
        self.assistant_store_sources(&all)?;
        Ok(src)
    }

    pub fn assistant_source_delete(&self, id: &str) -> Result<()> {
        let mut all = self.assistant_sources();
        all.retain(|s| s.id != id);
        self.assistant_store_sources(&all)?;
        let mut list = self.assistants();
        for a in &mut list {
            a.source_ids.retain(|s| s != id);
        }
        self.assistant_store_list(&list)
    }

    // --- assistants ---------------------------------------------------------------------

    pub fn assistant_list(&self) -> Vec<Assistant> {
        self.assistants()
    }

    pub fn assistant_save(&self, mut a: Assistant) -> Result<Assistant> {
        a.name = a.name.trim().chars().take(100).collect();
        if a.name.is_empty() {
            return Err(CoreError::invalid("the assistant needs a name"));
        }
        one_of(&a.style, &["precise", "balanced", "creative"], "style")?;
        one_of(&a.scope, &["all", "only", "except"], "scope")?;
        if a.prompt.chars().count() > 20_000 {
            return Err(CoreError::invalid("the instructions are too long"));
        }
        a.connection_id = a.connection_id.filter(|c| !c.is_empty());
        a.model_id = a.model_id.map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        if let Some(c) = &a.connection_id {
            if !self.assistant_providers().iter().any(|p| p.id == *c) {
                return Err(CoreError::invalid("unknown model connection"));
            }
        }
        a.scope_account_ids = clean_list(a.scope_account_ids);
        let sources = self.assistant_sources();
        a.source_ids = clean_list(a.source_ids).into_iter().filter(|i| sources.iter().any(|s| s.id == *i)).collect();
        let connectors = self.assistant_connectors();
        a.connector_ids = clean_list(a.connector_ids).into_iter().filter(|i| connectors.iter().any(|c| c.connector.id == *i)).collect();
        let mut list = self.assistants();
        match list.iter().position(|x| !a.id.is_empty() && x.id == a.id) {
            Some(pos) => {
                a.created_at = list[pos].created_at;
                list[pos] = a.clone();
            }
            None => {
                a.id = new_id();
                a.created_at = now_ms();
                list.push(a.clone());
            }
        }
        self.assistant_store_list(&list)?;
        Ok(a)
    }

    pub fn assistant_delete(&self, id: &str) -> Result<()> {
        let mut list = self.assistants();
        list.retain(|a| a.id != id);
        self.assistant_store_list(&list)
    }

    pub async fn assistant_test(&self, req: AssistantTestRequest) -> Result<AssistantTestResult> {
        let turns: Vec<llm::Turn> = req
            .messages
            .into_iter()
            .map(|m| llm::Turn { role: if m.role == "assistant" { llm::Role::Assistant } else { llm::Role::User }, text: m.text })
            .collect();
        Ok(AssistantTestResult { text: self.assistant_try(&req.assistant, turns).await? })
    }

    // --- providers ------------------------------------------------------------------------

    pub fn assistant_providers_list(&self) -> Vec<ProviderConnection> {
        self.assistant_providers().iter().map(ProviderConnection::from).collect()
    }

    pub async fn assistant_provider_test(&self, req: ProviderTestRequest) -> Result<ProviderModels> {
        let ep = llm::endpoint(&req.kind, req.base_url.as_deref(), &req.api_key)?;
        Ok(ProviderModels { models: llm::list_models(&ep).await? })
    }

    pub async fn assistant_provider_add(&self, req: ProviderAddRequest) -> Result<ProviderConnection> {
        let enabled = clean_list(req.enabled_models);
        if enabled.is_empty() {
            return Err(CoreError::invalid("enable at least one model"));
        }
        let ep = llm::endpoint(&req.kind, req.base_url.as_deref(), &req.api_key)?;
        let models = llm::list_models(&ep).await?;
        let label = req.label.trim().chars().take(100).collect::<String>();
        let p = StoredProvider {
            id: new_id(),
            kind: req.kind.clone(),
            label: if label.is_empty() { req.kind } else { label },
            base_url: req.base_url.map(|b| b.trim().to_string()).filter(|b| !b.is_empty()),
            api_key: ep.key.clone(),
            created_at: now_ms(),
            models,
            enabled_models: enabled,
        };
        let mut all = self.assistant_providers();
        all.push(p.clone());
        self.assistant_store_providers(&all)?;
        Ok(ProviderConnection::from(&p))
    }

    pub fn assistant_provider_set_models(&self, req: ProviderModelsRequest) -> Result<ProviderConnection> {
        let mut all = self.assistant_providers();
        let p = all.iter_mut().find(|p| p.id == req.id).ok_or_else(|| CoreError::not_found("model connection not found"))?;
        p.enabled_models = clean_list(req.enabled_models);
        let view = ProviderConnection::from(&*p);
        self.assistant_store_providers(&all)?;
        Ok(view)
    }

    /// Removes a connection (and its key); assistants that used it are left without a model.
    pub fn assistant_provider_remove(&self, id: &str) -> Result<()> {
        let mut all = self.assistant_providers();
        all.retain(|p| p.id != id);
        self.assistant_store_providers(&all)?;
        let mut list = self.assistants();
        for a in list.iter_mut().filter(|a| a.connection_id.as_deref() == Some(id)) {
            a.connection_id = None;
            a.model_id = None;
        }
        self.assistant_store_list(&list)
    }

    // --- connectors (connecting one: connectors.rs) -----------------------------------------

    pub fn assistant_connectors_list(&self) -> Vec<Connector> {
        self.assistant_connectors().into_iter().map(|c| c.connector).collect()
    }

    pub fn assistant_connector_set_permission(&self, req: ConnectorPermissionRequest) -> Result<Connector> {
        one_of(&req.permission, &["allow", "ask", "block"], "permission")?;
        let mut all = self.assistant_connectors();
        let c = all.iter_mut().find(|c| c.connector.id == req.id).ok_or_else(|| CoreError::not_found("connector not found"))?;
        let t = c.connector.tools.iter_mut().find(|t| t.name == req.tool).ok_or_else(|| CoreError::not_found("tool not found"))?;
        t.permission = req.permission;
        t.owner_set = true;
        let view = c.connector.clone();
        self.assistant_store_connectors(&all)?;
        Ok(view)
    }

    pub fn assistant_connector_remove(&self, id: &str) -> Result<()> {
        let mut all = self.assistant_connectors();
        all.retain(|c| c.connector.id != id);
        self.assistant_store_connectors(&all)?;
        let mut list = self.assistants();
        for a in &mut list {
            a.connector_ids.retain(|c| c != id);
        }
        self.assistant_store_list(&list)
    }

    // --- per-conversation state ----------------------------------------------------------

    fn assistant_direct(&self, conv_id: &str) -> Result<()> {
        let conv = self.conversation_row(conv_id)?;
        if conv.peer_account_id.is_none() {
            return Err(CoreError::invalid("the assistant works in direct chats only"));
        }
        Ok(())
    }

    pub fn assistant_conversation_state(&self, conv_id: &str) -> Result<AssistantConvState> {
        self.conversation_row(conv_id)?;
        Ok(self.assistant_state_view(conv_id, &self.assistant_conv_state(conv_id)))
    }

    /// The user answers this chat themself.
    pub fn assistant_take_over(&self, conv_id: &str) -> Result<AssistantConvState> {
        self.assistant_direct(conv_id)?;
        let mut st = self.assistant_conv_state(conv_id);
        if st.mode.as_deref() != Some("human") {
            st.mode = Some("human".into());
            st.reason_code = None;
            st.reason = None;
            st.suggestion = None;
            st.failures = 0;
            st.pending = None;
            st.human_at = Some(now_ms());
            self.assistant_system_message(conv_id, "assistant_taken_over", None)?;
            self.assistant_put_state(conv_id, &st, true)?;
        }
        Ok(self.assistant_state_view(conv_id, &st))
    }

    /// Back to the assistant; an unanswered message is answered now.
    pub fn assistant_hand_back(self: &Rc<Self>, conv_id: &str) -> Result<AssistantConvState> {
        self.assistant_direct(conv_id)?;
        let st = self.assistant_set_ai(conv_id)?;
        if self.assistant_settings().enabled {
            self.assistant_trigger(conv_id, true);
        }
        Ok(self.assistant_state_view(conv_id, &st))
    }

    /// The owner's answer to a tool call waiting for approval: the reply continues in the
    /// background (approved: the call runs; declined: the model is told), mode back to "ai".
    pub fn assistant_approve(self: &Rc<Self>, req: ApproveRequest) -> Result<AssistantConvState> {
        self.assistant_direct(&req.conversation_id)?;
        let conv_id = req.conversation_id.as_str();
        let mut st = self.assistant_conv_state(conv_id);
        let waiting = st.mode.as_deref() == Some("escalated")
            && st.pending.as_ref().is_some_and(|p| p.id == req.approval_id && p.decision.is_none());
        if !waiting {
            return Err(CoreError::invalid("this action is no longer waiting for approval"));
        }
        if !self.assistant_settings().enabled {
            return Err(CoreError::invalid("the assistant is off"));
        }
        if st.pending.as_ref().is_some_and(|p| now_ms() - p.created_at > APPROVAL_MAX_AGE_MS) {
            st.pending = None;
            self.assistant_put_state(conv_id, &st, true)?;
            return Err(CoreError::invalid("the approval expired (older than 24 hours)"));
        }
        if let Some(p) = st.pending.as_mut() {
            p.decision = Some(req.approve);
        }
        st.mode = Some("ai".into());
        st.reason_code = None;
        st.reason = None;
        st.suggestion = None;
        st.failures = 0;
        self.assistant_put_state(conv_id, &st, true)?;
        self.assistant_trigger(conv_id, true);
        Ok(self.assistant_state_view(conv_id, &st))
    }

    /// Sends the suggested reply as the user's own message (no label): the user took over.
    pub async fn assistant_send_suggestion(self: &Rc<Self>, conv_id: &str) -> Result<AssistantConvState> {
        self.assistant_direct(conv_id)?;
        let st = self.assistant_conv_state(conv_id);
        let text = st.suggestion.clone().filter(|s| !s.trim().is_empty()).ok_or_else(|| CoreError::invalid("there is no suggested reply"))?;
        let req: crate::model::SendMessageRequest = serde_json::from_value(serde_json::json!({ "conversation_id": conv_id, "text": text }))?;
        self.send_message(req).await?;
        // send_message took over (mode "human"); make sure even a chat in another state is.
        self.assistant_take_over(conv_id)
    }
}

#[cfg(test)]
mod connector_tests;
#[cfg(test)]
mod tests;
