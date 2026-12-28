//! What the user configures for the assistant: knowledge sources, assistants, AI provider
//! connections (with their API keys) and MCP connectors. All of it lives only in this
//! device's encrypted database (kv), never in the vault and never in the OS keystore; API keys
//! never leave the core except to their provider (the UI only ever sees them masked).

use serde::{Deserialize, Serialize};

use crate::engine::Inner;
use crate::error::Result;

pub(super) const KV_SETTINGS: &str = "assistant_settings";
const KV_SOURCES: &str = "assistant_sources";
const KV_ASSISTANTS: &str = "assistant_list";
const KV_PROVIDERS: &str = "assistant_providers";
const KV_CONNECTORS: &str = "assistant_connectors";

/// Longest knowledge source, in characters.
pub const MAX_SOURCE_CHARS: usize = 100_000;

/// A plain-text knowledge source the assistant may be given.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantSource {
    pub id: String,
    pub name: String,
    pub text: String,
    pub updated_at: i64,
}

/// An assistant: who answers, with which model and instructions, for whom.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assistant {
    /// Empty (or absent) when saving a new one.
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub active: bool,
    /// [`ProviderConnection::id`].
    #[serde(default)]
    pub connection_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prompt: String,
    /// "precise" | "balanced" | "creative".
    #[serde(default = "default_style")]
    pub style: String,
    /// "all" | "only" | "except".
    #[serde(default = "default_scope")]
    pub scope: String,
    #[serde(default)]
    pub scope_account_ids: Vec<String>,
    #[serde(default)]
    pub source_ids: Vec<String>,
    #[serde(default)]
    pub connector_ids: Vec<String>,
    #[serde(default)]
    pub created_at: i64,
}

fn default_style() -> String {
    "balanced".into()
}
fn default_scope() -> String {
    "all".into()
}

impl Assistant {
    /// Sampling temperature of the style.
    pub fn temperature(&self) -> f64 {
        match self.style.as_str() {
            "precise" => 0.2,
            "creative" => 1.0,
            _ => 0.6,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderModel {
    pub id: String,
    /// Context window (tokens) when the provider says.
    pub context: Option<i64>,
}

/// A provider connection as stored (with its key). Never serialized to the UI: see
/// [`ProviderConnection`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredProvider {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub base_url: Option<String>,
    pub api_key: String,
    pub created_at: i64,
    #[serde(default)]
    pub models: Vec<ProviderModel>,
    #[serde(default)]
    pub enabled_models: Vec<String>,
}

/// A provider connection as the UI sees it.
#[derive(Debug, Clone, Serialize)]
pub struct ProviderConnection {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub base_url: Option<String>,
    pub key_masked: String,
    pub created_at: i64,
    pub models: Vec<ProviderModel>,
    pub enabled_models: Vec<String>,
}

impl From<&StoredProvider> for ProviderConnection {
    fn from(p: &StoredProvider) -> Self {
        Self {
            id: p.id.clone(),
            kind: p.kind.clone(),
            label: p.label.clone(),
            base_url: p.base_url.clone(),
            key_masked: mask_key(&p.api_key),
            created_at: p.created_at,
            models: p.models.clone(),
            enabled_models: p.enabled_models.clone(),
        }
    }
}

/// "sk-proj…bQ0a": the first 7 and last 4 characters; keys shorter than 20 characters show
/// only "…" and their last 2.
pub fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.trim().chars().collect();
    let tail = |n: usize| chars[chars.len().saturating_sub(n)..].iter().collect::<String>();
    if chars.len() < 20 {
        format!("…{}", tail(2))
    } else {
        format!("{}…{}", chars[..7].iter().collect::<String>(), tail(4))
    }
}

/// "allow" | "ask" | "block".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectorTool {
    pub name: String,
    pub description: String,
    pub read_only: bool,
    pub destructive: bool,
    pub permission: String,
    /// The owner chose `permission` (`assistant_connector_set_permission`). An "allow" without
    /// it is the old default for tools the connector called read-only: see `owner_permissions`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub owner_set: bool,
}

/// Connectors saved when a read-only mark meant "allow": such a tool asks, like a new one,
/// until the owner allows it. (What the owner chose before `owner_set` existed cannot be told
/// from that default, and asks again too.)
fn owner_permissions(mut all: Vec<StoredConnector>) -> Vec<StoredConnector> {
    for t in all.iter_mut().flat_map(|c| c.connector.tools.iter_mut()) {
        if t.permission == "allow" && !t.owner_set {
            t.permission = "ask".into();
        }
    }
    all
}

/// An MCP connector (remote HTTP), connected through connectors.rs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Connector {
    pub id: String,
    pub name: String,
    pub url: String,
    pub host: String,
    /// "oauth" | "none".
    pub auth: String,
    pub tools: Vec<ConnectorTool>,
    pub created_at: i64,
}

/// A connector as stored: the public part plus its credentials (OAuth client registration and
/// tokens, oauth.rs `OAuthSecret`), which never reach the UI, and the tools' schemas as listed
/// when it was saved.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredConnector {
    #[serde(flatten)]
    pub connector: Connector,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<serde_json::Value>,
    #[serde(default)]
    pub tool_specs: Vec<ToolSpec>,
}

/// A connector tool as listed at save time (what the model is offered).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ToolSpec {
    /// The connector's own name of the tool.
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

impl Inner {
    fn kv_list<T: serde::de::DeserializeOwned>(&self, key: &str) -> Vec<T> {
        match self.db.borrow().kv_get_json::<Vec<T>>(key) {
            Ok(v) => v.unwrap_or_default(),
            Err(e) => {
                log::warn!("assistant {key}: {e}");
                Vec::new()
            }
        }
    }

    pub(crate) fn assistant_settings(&self) -> super::AssistantSettings {
        self.db.borrow().kv_get_json(KV_SETTINGS).ok().flatten().unwrap_or_default()
    }

    pub(crate) fn assistant_store_settings(&self, s: &super::AssistantSettings) -> Result<()> {
        self.db.borrow().kv_set_json(KV_SETTINGS, s)
    }

    pub(crate) fn assistant_sources(&self) -> Vec<AssistantSource> {
        self.kv_list(KV_SOURCES)
    }

    pub(crate) fn assistant_store_sources(&self, v: &[AssistantSource]) -> Result<()> {
        self.db.borrow().kv_set_json(KV_SOURCES, &v)
    }

    pub(crate) fn assistants(&self) -> Vec<Assistant> {
        self.kv_list(KV_ASSISTANTS)
    }

    pub(crate) fn assistant_store_list(&self, v: &[Assistant]) -> Result<()> {
        self.db.borrow().kv_set_json(KV_ASSISTANTS, &v)
    }

    pub(crate) fn assistant_providers(&self) -> Vec<StoredProvider> {
        self.kv_list(KV_PROVIDERS)
    }

    pub(crate) fn assistant_store_providers(&self, v: &[StoredProvider]) -> Result<()> {
        self.db.borrow().kv_set_json(KV_PROVIDERS, &v)
    }

    pub(crate) fn assistant_connectors(&self) -> Vec<StoredConnector> {
        owner_permissions(self.kv_list(KV_CONNECTORS))
    }

    pub(crate) fn assistant_store_connectors(&self, v: &[StoredConnector]) -> Result<()> {
        self.db.borrow().kv_set_json(KV_CONNECTORS, &v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_masked() {
        assert_eq!(mask_key("sk-proj-abcdefghijklmnopqrstuvwxyzbQ0a"), "sk-proj…bQ0a");
        assert_eq!(mask_key("short-key-1234"), "…34");
        assert_eq!(mask_key(""), "…");
        assert_eq!(mask_key("ab"), "…ab");
        let long = "sk-ant-api03-SECRETSECRETSECRETSECRET-xyz9";
        let m = mask_key(long);
        assert!(!m.contains("SECRET") && m.len() < long.len(), "{m}");
    }

    /// A stored "allow" counts only when the owner chose it.
    #[test]
    fn an_allow_the_owner_did_not_choose_asks() {
        let stored = serde_json::json!([{
            "id": "c", "name": "Mail", "url": "https://mcp.example/mcp", "host": "mcp.example", "auth": "none", "created_at": 1,
            "tools": [
                { "name": "read", "description": "", "read_only": true, "destructive": false, "permission": "allow" },
                { "name": "search", "description": "", "read_only": true, "destructive": false, "permission": "allow", "owner_set": true },
                { "name": "send", "description": "", "read_only": false, "destructive": false, "permission": "ask" },
                { "name": "wipe", "description": "", "read_only": false, "destructive": true, "permission": "block" }
            ]
        }]);
        let all = owner_permissions(serde_json::from_value(stored).unwrap());
        let perms: Vec<&str> = all[0].connector.tools.iter().map(|t| t.permission.as_str()).collect();
        assert_eq!(perms, vec!["ask", "allow", "ask", "block"]);
        // The UI sees the mark only where there is one.
        let view = serde_json::to_value(&all[0].connector.tools).unwrap();
        assert!(view[0].get("owner_set").is_none());
        assert_eq!(view[1]["owner_set"], true);
    }

    #[test]
    fn provider_view_has_no_key() {
        let p = StoredProvider {
            id: "p".into(),
            kind: "openai".into(),
            label: "Work".into(),
            base_url: None,
            api_key: "sk-proj-THISISTHESECRETPARTOFIT-wxyz".into(),
            created_at: 1,
            models: vec![],
            enabled_models: vec!["m".into()],
        };
        let json = serde_json::to_string(&ProviderConnection::from(&p)).unwrap();
        assert!(!json.contains("THISISTHESECRET") && json.contains("sk-proj…wxyz"), "{json}");
    }
}
