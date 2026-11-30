//! The tools a model may call while it writes a reply. Every tool, built in or from an MCP
//! connector (connectors.rs), goes through [`AssistantTool`], so the model-call loop in llm.rs
//! does not know where a tool comes from.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Whether the loop may run a call at once or must ask the owner first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolPermission {
    Allow,
    /// Needs the owner's approval: the reply loop pauses at the call (llm.rs `drive`) until
    /// `assistant_approve`.
    Ask,
}

/// A tool offered to the model. `call` gets the model's JSON arguments and returns the text
/// handed back to it (`Err`: an error result the model sees, the loop goes on).
#[async_trait(?Send)]
pub trait AssistantTool {
    /// `^[a-zA-Z0-9_-]{1,64}$` (both wire formats require it).
    fn name(&self) -> String;
    fn description(&self) -> String;
    /// JSON Schema of the arguments (an object schema).
    fn input_schema(&self) -> Value;
    fn permission(&self) -> ToolPermission {
        ToolPermission::Allow
    }
    /// The name shown to the owner and recorded in `assistant_meta.tools` (an MCP tool's
    /// original name; [`AssistantTool::name`] is the one the model sees).
    fn label(&self) -> String {
        self.name()
    }
    /// The connector a tool comes from (shown in an approval).
    fn connector_name(&self) -> Option<String> {
        None
    }
    async fn call(&self, input: Value) -> std::result::Result<String, String>;
}

pub type Tools = Vec<Rc<dyn AssistantTool>>;

/// What `ask_for_help` recorded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelpRequest {
    pub reason: String,
    pub suggested_reply: Option<String>,
}

/// The built-in escalation tool: the model hands the conversation to the owner.
pub struct AskForHelp {
    pub asked: Rc<RefCell<Option<HelpRequest>>>,
}

pub const ASK_FOR_HELP: &str = "ask_for_help";

#[async_trait(?Send)]
impl AssistantTool for AskForHelp {
    fn name(&self) -> String {
        ASK_FOR_HELP.into()
    }

    fn description(&self) -> String {
        "Hand this conversation over to the owner, who will answer personally. Use it according to the escalation rules \
         in your instructions. `reason`: one short sentence for the owner about why. `suggested_reply`: optionally, a reply \
         the owner could send."
            .into()
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "reason": { "type": "string", "description": "Why the owner should answer (one short sentence)." },
                "suggested_reply": { "type": "string", "description": "A reply the owner could send, if you have one." }
            },
            "required": ["reason"]
        })
    }

    async fn call(&self, input: Value) -> std::result::Result<String, String> {
        let reason: String = input.get("reason").and_then(Value::as_str).unwrap_or("").trim().chars().take(500).collect();
        let suggested_reply = input
            .get("suggested_reply")
            .and_then(Value::as_str)
            .map(|s| s.trim().chars().take(4000).collect::<String>())
            .filter(|s| !s.is_empty());
        let reason = if reason.is_empty() { "The assistant asked for help.".to_string() } else { reason };
        *self.asked.borrow_mut() = Some(HelpRequest { reason, suggested_reply });
        Ok("The owner has been told and will answer personally. Now write one short message to the other person saying so, \
            in their language. Do not call ask_for_help again."
            .into())
    }
}
