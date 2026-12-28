//! The AI provider client: model listing and chat with tool calling, in the two wire formats
//! the providers speak. `anthropic` uses the Anthropic Messages API; every other kind uses
//! OpenAI-style chat completions (OpenAI, DeepSeek, Mistral, Google's OpenAI endpoint and any
//! compatible server).
//!
//! The API key goes only into the request header of its own provider and is scrubbed from any
//! error text that could reach the UI. Redirects are not followed (a redirect would carry the
//! key elsewhere). Every call has a connect timeout, a total timeout and a cap on the size of
//! the answer.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::ProviderModel;
use super::tools::{AssistantTool, ToolPermission, Tools};
use crate::error::{CoreError, ErrorCode, Result};
use crate::proxy::Cut;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
/// Output budget of one reply. Room for a short chat answer, plus the thinking some newer
/// models always do before it.
pub const MAX_OUTPUT_TOKENS: u32 = 2048;
/// Model ↔ tool round trips in one reply.
pub const MAX_TOOL_ROUNDS: usize = 6;
const MAX_RESPONSE_BYTES: usize = 4 << 20;
/// Longest tool result handed back to the model.
const MAX_TOOL_RESULT: usize = 20_000;

/// Which request format the provider speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    Anthropic,
    OpenAi,
}

/// Where and how to call a provider.
#[derive(Clone)]
pub struct Endpoint {
    pub wire: Wire,
    /// Without a trailing slash.
    pub base: String,
    pub key: String,
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint").field("wire", &self.wire).field("base", &self.base).finish_non_exhaustive()
    }
}

pub const KINDS: &[&str] = &["anthropic", "deepseek", "google", "mistral", "openai", "openai_compatible"];

fn default_base(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "anthropic" => "https://api.anthropic.com",
        "openai" => "https://api.openai.com/v1",
        "deepseek" => "https://api.deepseek.com",
        "mistral" => "https://api.mistral.ai/v1",
        "google" => "https://generativelanguage.googleapis.com/v1beta/openai",
        _ => return None,
    })
}

/// https, or http to this machine only (a local model server, the tests' fake provider).
pub fn check_url(raw: &str) -> Result<url::Url> {
    let bad = |m: &str| CoreError::new(ErrorCode::AssistantBadUrl, m.to_string());
    let u = url::Url::parse(raw.trim()).map_err(|_| bad("not a valid address"))?;
    let loopback = match u.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => return Err(bad("the address has no host")),
    };
    match u.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err(bad("the address must start with https://")),
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(bad("the address must not contain a user name or password"));
    }
    Ok(u)
}

/// The endpoint of a provider kind: its default address unless `base_url` is given
/// (required for "openai_compatible").
pub fn endpoint(kind: &str, base_url: Option<&str>, key: &str) -> Result<Endpoint> {
    if !KINDS.contains(&kind) {
        return Err(CoreError::invalid(format!("unknown provider kind {kind}")));
    }
    let base = match base_url.map(str::trim).filter(|b| !b.is_empty()) {
        Some(b) => {
            let mut u = check_url(b)?;
            u.set_query(None);
            u.set_fragment(None);
            u.to_string()
        }
        None => default_base(kind).ok_or_else(|| CoreError::new(ErrorCode::AssistantBadUrl, "this provider needs an address"))?.to_string(),
    };
    let key = key.trim();
    if key.is_empty() {
        return Err(CoreError::invalid("the API key is empty"));
    }
    Ok(Endpoint {
        wire: if kind == "anthropic" { Wire::Anthropic } else { Wire::OpenAi },
        base: base.trim_end_matches('/').to_string(),
        key: key.to_string(),
    })
}

fn client() -> Result<reqwest::Client> {
    crate::platform::http::outside_client_builder(CONNECT_TIMEOUT, TOTAL_TIMEOUT)
        .build()
        .map_err(|e| CoreError::internal(format!("http client: {e}")))
}

fn unreachable(msg: impl Into<String>) -> CoreError {
    CoreError::new(ErrorCode::AssistantUnreachable, msg)
}

/// Removes the key from text that may be shown or logged (some providers echo it back).
fn scrub(text: &str, key: &str) -> String {
    if key.len() >= 4 {
        text.replace(key, "***")
    } else {
        text.to_string()
    }
}

/// The provider's error text, short.
fn error_text(body: &Value) -> String {
    let t = body
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| body.get("message").and_then(Value::as_str))
        .or_else(|| body.get("error").and_then(Value::as_str))
        .map(str::to_string)
        .unwrap_or_else(|| body.to_string());
    t.chars().take(300).collect()
}

fn status_error(ep: &Endpoint, status: u16, body: &Value) -> CoreError {
    if status == 401 || status == 403 {
        return CoreError::new(ErrorCode::AssistantKeyRejected, "the provider rejected the API key");
    }
    unreachable(scrub(&format!("the provider answered {status}: {}", error_text(body)), &ep.key))
}

fn request(ep: &Endpoint, rb: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    match ep.wire {
        Wire::Anthropic => rb.header("x-api-key", &ep.key).header("anthropic-version", "2023-06-01"),
        Wire::OpenAi => rb.bearer_auth(&ep.key),
    }
}

/// Sends and reads the answer (at most [`MAX_RESPONSE_BYTES`]): (status, JSON body; a
/// non-JSON body becomes a string).
async fn send(ep: &Endpoint, rb: impl FnOnce() -> Result<reqwest::RequestBuilder>) -> Result<(u16, Value)> {
    // Taken before the client is made (crate::proxy).
    let cut = Cut::new();
    cut.run(send_uncut(ep, rb()?)).await.map_err(|e| unreachable(e.message))?
}

async fn send_uncut(ep: &Endpoint, rb: reqwest::RequestBuilder) -> Result<(u16, Value)> {
    let net = |e: reqwest::Error| unreachable(scrub(&format!("cannot reach the provider: {e}"), &ep.key));
    let resp = request(ep, rb).send().await.map_err(net)?;
    let status = resp.status().as_u16();
    let mut body = crate::platform::http::Chunks::new(resp);
    let mut buf = Vec::new();
    while let Some(chunk) = body.next().await.map_err(net)? {
        if buf.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(unreachable("the provider's answer is too large"));
        }
        buf.extend_from_slice(&chunk);
    }
    let body = serde_json::from_slice(&buf).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&buf).chars().take(2000).collect()));
    Ok((status, body))
}

async fn get(ep: &Endpoint, url: &str) -> Result<Value> {
    let (status, body) = send(ep, || Ok(client()?.get(url))).await?;
    if !(200..300).contains(&status) {
        return Err(status_error(ep, status, &body));
    }
    Ok(body)
}

/// The provider's models (a real call: this is also how a key is tested).
pub async fn list_models(ep: &Endpoint) -> Result<Vec<ProviderModel>> {
    let mut out: Vec<ProviderModel> = Vec::new();
    match ep.wire {
        Wire::Anthropic => {
            let mut after: Option<String> = None;
            for _ in 0..10 {
                let mut url = format!("{}/v1/models?limit=1000", ep.base);
                if let Some(a) = &after {
                    url.push_str(&format!("&after_id={}", url_escape(a)));
                }
                let body = get(ep, &url).await?;
                collect_models(&body, &mut out);
                match (body.get("has_more").and_then(Value::as_bool), body.get("last_id").and_then(Value::as_str)) {
                    (Some(true), Some(last)) => after = Some(last.to_string()),
                    _ => break,
                }
            }
        }
        Wire::OpenAi => {
            let body = get(ep, &format!("{}/models", ep.base)).await?;
            collect_models(&body, &mut out);
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|m| seen.insert(m.id.clone()));
    Ok(out)
}

fn url_escape(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn collect_models(body: &Value, out: &mut Vec<ProviderModel>) {
    let list = body.get("data").or_else(|| body.get("models")).and_then(Value::as_array);
    for m in list.into_iter().flatten() {
        let Some(id) = m.get("id").and_then(Value::as_str).filter(|i| !i.is_empty() && i.len() <= 200) else { continue };
        let context = ["max_input_tokens", "context_length", "context_window", "max_context_length"]
            .iter()
            .find_map(|k| m.get(*k).and_then(Value::as_i64))
            .filter(|c| *c > 0);
        out.push(ProviderModel { id: id.to_string(), context });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

/// One message of the conversation as the model sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub role: Role,
    pub text: String,
}

pub struct ChatRequest<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub turns: &'a [Turn],
    pub tools: &'a Tools,
    pub temperature: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatOutcome {
    pub text: String,
    /// Names of the tools that were called, in order, without repeats.
    pub tools_used: Vec<String>,
}

/// Consecutive turns of the same role merged, and nothing before the first user turn (both
/// formats want the conversation to start with the user).
pub fn normalize_turns(turns: &[Turn]) -> Vec<Turn> {
    let mut out: Vec<Turn> = Vec::new();
    for t in turns {
        if t.text.trim().is_empty() || (out.is_empty() && t.role == Role::Assistant) {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.role == t.role => {
                last.text.push_str("\n\n");
                last.text.push_str(&t.text);
            }
            _ => out.push(t.clone()),
        }
    }
    out
}

/// Runs one reply: model calls and tool calls until the model answers with text (at most
/// [`MAX_TOOL_ROUNDS`] tool rounds). For callers without approvals (`assistant_test`): a
/// call that would need the owner's approval ends the reply with an error.
pub async fn chat(ep: &Endpoint, req: ChatRequest<'_>) -> Result<ChatOutcome> {
    match start(ep, &req).await? {
        Step::Done(o) => Ok(o),
        Step::Paused(_) => Err(unreachable("the model wanted an action that needs the owner's approval")),
    }
}

/// Starts a reply: like [`chat`], but a call of a [`ToolPermission::Ask`] tool pauses the
/// loop ([`Step::Paused`]); [`resume`] continues it after the owner decided.
pub async fn start(ep: &Endpoint, req: &ChatRequest<'_>) -> Result<Step> {
    let turns = normalize_turns(req.turns);
    if turns.is_empty() {
        return Err(CoreError::invalid("nothing to answer"));
    }
    let messages = turns.iter().map(|t| json!({ "role": role_name(t.role), "content": t.text })).collect();
    let state = Paused { wire: wire_name(ep.wire).into(), messages, calls: vec![], results: vec![], rounds: 0, used: vec![] };
    drive(ep, req, state, None).await
}

/// Continues a paused reply: the waiting call runs (`approve`) or the model is told the owner
/// declined it; then the loop goes on as before (and may pause again). `req.turns` is unused:
/// the conversation is the one stored in `paused`.
pub async fn resume(ep: &Endpoint, req: &ChatRequest<'_>, paused: Paused, approve: bool) -> Result<Step> {
    if paused.wire != wire_name(ep.wire) {
        return Err(unreachable("the assistant's model changed while the action waited for approval"));
    }
    drive(ep, req, paused, Some(approve)).await
}

/// Request options some models refuse; dropped (once each) when the provider says so.
struct Quirks {
    temperature: Option<f64>,
    /// OpenAI's newer models want `max_completion_tokens` instead of `max_tokens`.
    completion_tokens: bool,
}

impl Quirks {
    /// Adjusts to a 400 answer; false when there is nothing left to adjust.
    fn adapt(&mut self, body: &Value) -> bool {
        let text = error_text(body).to_lowercase();
        if self.temperature.is_some() && text.contains("temperature") {
            self.temperature = None;
            return true;
        }
        if !self.completion_tokens && text.contains("max_tokens") {
            self.completion_tokens = true;
            return true;
        }
        false
    }
}

async fn post(ep: &Endpoint, url: &str, mut build: impl FnMut(&Quirks) -> Value, quirks: &mut Quirks) -> Result<Value> {
    for _ in 0..3 {
        let body = build(quirks);
        let (status, answer) = send(ep, || Ok(client()?.post(url).json(&body))).await?;
        if (200..300).contains(&status) {
            return Ok(answer);
        }
        if status == 400 && quirks.adapt(&answer) {
            continue;
        }
        return Err(status_error(ep, status, &answer));
    }
    Err(unreachable("the provider refused the request"))
}

/// What the model is told when the owner refused a call.
pub const DECLINED: &str = "The owner declined this action.";
/// A paused reply larger than this (stored with the conversation) is not kept: the call is
/// refused to the model instead.
const MAX_PAUSED_BYTES: usize = 512 * 1024;
/// Longest arguments text (see [`approval_arguments`]), in characters, the owner is asked about.
/// They approve only what they can read in full: a call with more is refused to the model.
const MAX_APPROVAL_ARGS: usize = 64_000;

/// A call's arguments as the owner sees them before approving: pretty JSON, complete, with
/// control, bidi and invisible characters written as JSON escapes, so that they cannot hide or
/// reorder the text around them (they only occur inside JSON strings).
pub(crate) fn approval_arguments(input: &Value) -> String {
    let json = serde_json::to_string_pretty(input).unwrap_or_default();
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if c != '\n' && (c.is_control() || crate::sanitize::is_invisible_format_char(c)) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// One tool call the model asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    /// The name the model used.
    pub name: String,
    pub input: Value,
    /// The model's arguments were not valid JSON (OpenAI format).
    #[serde(default)]
    pub bad_args: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallResult {
    pub id: String,
    pub content: String,
    pub is_error: bool,
}

/// A reply in progress, stopped at a call that needs the owner's approval. Serializable: it is
/// stored with the conversation and survives a restart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Paused {
    /// "anthropic" | "openai": the format of `messages`.
    pub wire: String,
    /// The conversation in the provider's format (without the system prompt), up to and
    /// including the model's turn with `calls`.
    pub messages: Vec<Value>,
    /// The calls of the model's last turn; `results` holds those already answered, in order,
    /// so the waiting one is `calls[results.len()]`.
    pub calls: Vec<Call>,
    pub results: Vec<CallResult>,
    /// Model requests made so far (bounded by [`MAX_TOOL_ROUNDS`] across pauses).
    pub rounds: usize,
    /// Tools actually executed (their labels).
    pub used: Vec<String>,
}

impl Paused {
    /// The call waiting for the owner.
    pub fn waiting(&self) -> Option<&Call> {
        self.calls.get(self.results.len())
    }
}

pub enum Step {
    Done(ChatOutcome),
    Paused(Paused),
}

fn wire_name(w: Wire) -> &'static str {
    match w {
        Wire::Anthropic => "anthropic",
        Wire::OpenAi => "openai",
    }
}

fn cap_result(s: String) -> String {
    if s.chars().count() > MAX_TOOL_RESULT {
        s.chars().take(MAX_TOOL_RESULT).collect()
    } else {
        s
    }
}

async fn execute(tool: &std::rc::Rc<dyn AssistantTool>, input: Value, used: &mut Vec<String>) -> std::result::Result<String, String> {
    let label = tool.label();
    if !used.contains(&label) {
        used.push(label);
    }
    tool.call(input).await.map(cap_result).map_err(cap_result)
}

/// Appends the answered calls of a turn in the provider's format.
fn push_results(wire: Wire, messages: &mut Vec<Value>, results: &[CallResult]) {
    match wire {
        Wire::Anthropic => {
            let blocks: Vec<Value> =
                results.iter().map(|r| json!({ "type": "tool_result", "tool_use_id": r.id, "content": r.content, "is_error": r.is_error })).collect();
            messages.push(json!({ "role": "user", "content": blocks }));
        }
        Wire::OpenAi => {
            for r in results {
                let content = if r.is_error { format!("Error: {}", r.content) } else { r.content.clone() };
                messages.push(json!({ "role": "tool", "tool_call_id": r.id, "content": content }));
            }
        }
    }
}

/// The model's answer: (text, tool calls, the turn to send back with the results).
fn parse_answer(wire: Wire, answer: &Value) -> Result<(String, Vec<Call>, Value)> {
    match wire {
        Wire::Anthropic => {
            if answer.get("stop_reason").and_then(Value::as_str) == Some("refusal") {
                return Err(unreachable("the model declined to answer"));
            }
            let content = answer.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
            let text = content
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            let calls = content
                .iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
                .map(|c| Call {
                    id: c.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
                    name: c.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
                    input: c.get("input").cloned().unwrap_or_else(|| json!({})),
                    bad_args: false,
                })
                .collect();
            // The assistant turn goes back exactly as received (thinking blocks included).
            Ok((text, calls, json!({ "role": "assistant", "content": content })))
        }
        Wire::OpenAi => {
            let message = answer.pointer("/choices/0/message").cloned().ok_or_else(|| unreachable("the provider's answer has no message"))?;
            let text = openai_text(&message);
            let raw = message.get("tool_calls").and_then(Value::as_array).cloned().unwrap_or_default();
            let calls = raw
                .iter()
                .map(|c| {
                    let args = c.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("{}");
                    let parsed = serde_json::from_str::<Value>(if args.trim().is_empty() { "{}" } else { args });
                    Call {
                        id: c.get("id").and_then(Value::as_str).unwrap_or_default().to_string(),
                        name: c.pointer("/function/name").and_then(Value::as_str).unwrap_or_default().to_string(),
                        bad_args: parsed.is_err(),
                        input: parsed.unwrap_or_else(|_| json!({})),
                    }
                })
                .collect();
            let turn = json!({ "role": "assistant", "content": message.get("content").cloned().unwrap_or(Value::Null), "tool_calls": raw });
            Ok((text, calls, turn))
        }
    }
}

/// The loop: answers the pending calls of the last turn (pausing at the first one that needs
/// approval, unless `decision` is the owner's answer to it), asks the model again, and so on
/// until it answers with text.
async fn drive(ep: &Endpoint, req: &ChatRequest<'_>, mut st: Paused, mut decision: Option<bool>) -> Result<Step> {
    let wire = ep.wire;
    let specs = tool_specs(req.tools, wire);
    let mut quirks = Quirks { temperature: req.temperature, completion_tokens: false };
    let url = match wire {
        Wire::Anthropic => format!("{}/v1/messages", ep.base),
        Wire::OpenAi => format!("{}/chat/completions", ep.base),
    };
    loop {
        while let Some(call) = st.waiting().cloned() {
            // The owner's decision is about the first waiting call only.
            let decided = decision.take();
            let tool = req.tools.iter().find(|t| t.name() == call.name);
            let out = match tool {
                None => Err(format!("there is no tool named {}", call.name)),
                Some(_) if call.bad_args => Err("the arguments are not valid JSON".to_string()),
                Some(t) if t.permission() == ToolPermission::Ask => match decided {
                    Some(true) => execute(t, call.input.clone(), &mut st.used).await,
                    Some(false) => Err(DECLINED.to_string()),
                    None if approval_arguments(&call.input).chars().count() > MAX_APPROVAL_ARGS => {
                        Err("the arguments are too long for the owner to review, so the action was refused; use shorter arguments".to_string())
                    }
                    None => {
                        if serde_json::to_vec(&st).map(|v| v.len()).unwrap_or(usize::MAX) <= MAX_PAUSED_BYTES {
                            return Ok(Step::Paused(st));
                        }
                        Err("this action needs the owner's approval, which cannot be asked for now; do without it".to_string())
                    }
                },
                Some(t) => execute(t, call.input.clone(), &mut st.used).await,
            };
            let (content, is_error) = match out {
                Ok(t) => (t, false),
                Err(t) => (t, true),
            };
            st.results.push(CallResult { id: call.id.clone(), content, is_error });
        }
        if !st.calls.is_empty() {
            push_results(wire, &mut st.messages, &st.results);
            st.calls.clear();
            st.results.clear();
        }
        let answer = post(
            ep,
            &url,
            |q| {
                let mut body = match wire {
                    Wire::Anthropic => json!({
                        "model": req.model,
                        "max_tokens": MAX_OUTPUT_TOKENS,
                        "system": req.system,
                        "messages": st.messages,
                    }),
                    Wire::OpenAi => {
                        let mut messages = vec![json!({ "role": "system", "content": req.system })];
                        messages.extend(st.messages.iter().cloned());
                        let mut b = json!({ "model": req.model, "messages": messages });
                        b[if q.completion_tokens { "max_completion_tokens" } else { "max_tokens" }] = json!(MAX_OUTPUT_TOKENS);
                        b
                    }
                };
                if !specs.is_empty() {
                    body["tools"] = json!(specs);
                }
                if let Some(t) = q.temperature {
                    body["temperature"] = json!(t);
                }
                body
            },
            &mut quirks,
        )
        .await?;
        st.rounds += 1;
        let (text, calls, turn) = parse_answer(wire, &answer)?;
        if calls.is_empty() || st.rounds > MAX_TOOL_ROUNDS {
            if text.trim().is_empty() {
                return Err(unreachable("the model gave no answer"));
            }
            return Ok(Step::Done(ChatOutcome { text, tools_used: st.used }));
        }
        st.messages.push(turn);
        st.calls = calls;
    }
}

fn tool_specs(tools: &Tools, wire: Wire) -> Vec<Value> {
    tools
        .iter()
        .map(|t: &std::rc::Rc<dyn AssistantTool>| match wire {
            Wire::Anthropic => json!({ "name": t.name(), "description": t.description(), "input_schema": t.input_schema() }),
            Wire::OpenAi => json!({ "type": "function", "function": { "name": t.name(), "description": t.description(), "parameters": t.input_schema() } }),
        })
        .collect()
}

fn role_name(r: Role) -> &'static str {
    match r {
        Role::User => "user",
        Role::Assistant => "assistant",
    }
}

fn openai_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

#[cfg(test)]
pub(crate) mod fake {
    //! A provider on 127.0.0.1 for tests: a bare HTTP/1.1 server whose answers come from a
    //! closure, recording every request.

    use std::sync::{Arc, Mutex};

    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Debug, Clone)]
    pub struct Seen {
        pub method: String,
        pub path: String,
        pub headers: Vec<(String, String)>,
        pub body: Value,
    }

    impl Seen {
        pub fn header(&self, name: &str) -> Option<&str> {
            self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
        }
    }

    pub type Handler = Arc<dyn Fn(&Seen) -> (u16, Value) + Send + Sync>;

    pub struct FakeProvider {
        pub url: String,
        pub seen: Arc<Mutex<Vec<Seen>>>,
    }

    pub async fn start(handler: Handler) -> FakeProvider {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        crate::platform::rt::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let (handler, log) = (handler.clone(), log.clone());
                crate::platform::rt::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 8192];
                    let (head_end, content_len) = loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..p]).to_string();
                            let len = head
                                .lines()
                                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0)))
                                .unwrap_or(0);
                            break (p + 4, len);
                        }
                    };
                    while buf.len() < head_end + content_len {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let mut lines = head.lines();
                    let mut first = lines.next().unwrap_or("").split_whitespace();
                    let (method, path) = (first.next().unwrap_or("").to_string(), first.next().unwrap_or("").to_string());
                    let headers = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
                    let body = serde_json::from_slice(&buf[head_end..]).unwrap_or(Value::Null);
                    let req = Seen { method, path, headers, body };
                    let (status, answer) = handler(&req);
                    log.lock().unwrap().push(req);
                    let text = answer.to_string();
                    let resp = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                        text.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        FakeProvider { url, seen }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    use super::super::tools::{AskForHelp, HelpRequest};
    use super::fake::{start, Seen};
    use super::*;

    const KEY: &str = "sk-test-THEKEYTHATMUSTNOTLEAK-0001";

    fn turns(texts: &[(Role, &str)]) -> Vec<Turn> {
        texts.iter().map(|(r, t)| Turn { role: *r, text: t.to_string() }).collect()
    }

    #[test]
    fn urls_and_kinds() {
        assert!(endpoint("openai_compatible", None, "k").is_err(), "needs an address");
        assert_eq!(endpoint("openai_compatible", None, "k").unwrap_err().code, ErrorCode::AssistantBadUrl);
        assert_eq!(endpoint("anthropic", None, "k").unwrap().base, "https://api.anthropic.com");
        assert_eq!(endpoint("mistral", Some("https://x.example/v1/"), "k").unwrap().base, "https://x.example/v1");
        assert_eq!(endpoint("deepseek", None, "k").unwrap().wire, Wire::OpenAi);
        for bad in ["http://example.com/v1", "ftp://127.0.0.1", "nonsense", "https://u:p@example.com"] {
            assert_eq!(endpoint("openai", Some(bad), "k").unwrap_err().code, ErrorCode::AssistantBadUrl, "{bad}");
        }
        for ok in ["http://127.0.0.1:1234/v1", "http://localhost:11434/v1", "http://[::1]:9/"] {
            assert!(endpoint("openai_compatible", Some(ok), "k").is_ok(), "{ok}");
        }
        assert_eq!(endpoint("nope", None, "k").unwrap_err().code, ErrorCode::InvalidInput);
        assert!(endpoint("openai", None, "  ").is_err());
        assert!(!format!("{:?}", endpoint("openai", None, KEY).unwrap()).contains(KEY), "Debug hides the key");
    }

    #[test]
    fn turns_are_normalized() {
        let t = turns(&[(Role::Assistant, "earlier"), (Role::User, "a"), (Role::User, "b"), (Role::Assistant, "c"), (Role::User, " ")]);
        assert_eq!(normalize_turns(&t), turns(&[(Role::User, "a\n\nb"), (Role::Assistant, "c")]));
    }

    #[tokio::test]
    async fn model_listing_both_formats() {
        let fake = start(Arc::new(|r: &Seen| match r.path.as_str() {
            p if p.starts_with("/v1/models") => (200, json!({"data": [{"id": "claude-x", "max_input_tokens": 200000}, {"id": "claude-y"}], "has_more": false})),
            "/v1/openai/models" => (200, json!({"data": [{"id": "gpt-x", "context_length": 128000}, {"id": "gpt-x"}]})),
            _ => (404, json!({"error": {"message": "nope"}})),
        }))
        .await;
        let ep = endpoint("anthropic", Some(&fake.url), KEY).unwrap();
        let models = list_models(&ep).await.unwrap();
        assert_eq!(models, vec![ProviderModel { id: "claude-x".into(), context: Some(200000) }, ProviderModel { id: "claude-y".into(), context: None }]);
        let ep = endpoint("openai_compatible", Some(&format!("{}/v1/openai", fake.url)), KEY).unwrap();
        assert_eq!(list_models(&ep).await.unwrap(), vec![ProviderModel { id: "gpt-x".into(), context: Some(128000) }]);
        let seen = fake.seen.lock().unwrap().clone();
        assert_eq!((seen[0].method.as_str(), seen[0].header("x-api-key")), ("GET", Some(KEY)));
        assert_eq!(seen[0].header("anthropic-version"), Some("2023-06-01"));
        assert_eq!(seen[0].header("authorization"), None);
        assert_eq!(seen[1].header("authorization").map(str::to_string), Some(format!("Bearer {KEY}")));
        assert_eq!(seen[1].header("x-api-key"), None);
    }

    #[tokio::test]
    async fn rejected_key_and_errors() {
        let fake = start(Arc::new(|r: &Seen| match r.path.as_str() {
            "/a/models" => (401, json!({"error": {"message": format!("Incorrect API key provided: {KEY}")}})),
            "/b/models" => (500, json!({"error": {"message": format!("boom for {KEY}")}})),
            _ => (404, json!({})),
        }))
        .await;
        let err = list_models(&endpoint("openai", Some(&format!("{}/a", fake.url)), KEY).unwrap()).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::AssistantKeyRejected);
        let err = list_models(&endpoint("openai", Some(&format!("{}/b", fake.url)), KEY).unwrap()).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::AssistantUnreachable);
        assert!(!err.message.contains(KEY) && err.message.contains("***"), "{}", err.message);
        // Nothing listens there.
        let dead = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let err = list_models(&endpoint("openai", Some(&format!("http://{dead}")), KEY).unwrap()).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::AssistantUnreachable);
        assert!(!err.message.contains(KEY));
    }

    /// Anthropic format: the model calls ask_for_help, gets the result, then answers; a model
    /// that refuses `temperature` gets the request again without it.
    #[tokio::test]
    async fn anthropic_tool_round_trip() {
        let fake = start(Arc::new(|r: &Seen| {
            if r.body.get("temperature").is_some() {
                return (400, json!({"type": "error", "error": {"type": "invalid_request_error", "message": "temperature is not supported for this model"}}));
            }
            let msgs = r.body["messages"].as_array().unwrap();
            let last = msgs.last().unwrap();
            if last["content"].is_array() {
                assert_eq!(last["content"][0]["type"], "tool_result");
                assert_eq!(last["content"][0]["tool_use_id"], "tu_1");
                // The assistant turn came back as it was sent, thinking block included.
                assert_eq!(msgs[msgs.len() - 2]["content"][0]["type"], "thinking");
                (200, json!({"content": [{"type": "text", "text": "Ana will answer you herself."}], "stop_reason": "end_turn"}))
            } else {
                (200, json!({"content": [
                    {"type": "thinking", "thinking": "", "signature": "s"},
                    {"type": "tool_use", "id": "tu_1", "name": "ask_for_help", "input": {"reason": "wants a refund", "suggested_reply": "Sure"}}
                ], "stop_reason": "tool_use"}))
            }
        }))
        .await;
        let asked = Rc::new(RefCell::new(None));
        let tools: Tools = vec![Rc::new(AskForHelp { asked: asked.clone() })];
        let ep = endpoint("anthropic", Some(&fake.url), KEY).unwrap();
        let t = turns(&[(Role::User, "I want my money back")]);
        let out = chat(&ep, ChatRequest { model: "claude-x", system: "sys", turns: &t, tools: &tools, temperature: Some(0.6) }).await.unwrap();
        assert_eq!(out.text, "Ana will answer you herself.");
        assert_eq!(out.tools_used, vec!["ask_for_help".to_string()]);
        assert_eq!(*asked.borrow(), Some(HelpRequest { reason: "wants a refund".into(), suggested_reply: Some("Sure".into()) }));
        let seen = fake.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 3, "one retry without temperature, then the tool round");
        assert_eq!(seen[1].body["system"], "sys");
        assert_eq!(seen[1].body["max_tokens"], MAX_OUTPUT_TOKENS);
        assert_eq!(seen[1].body["tools"][0]["name"], "ask_for_help");
        assert!(seen[1].body["tools"][0]["input_schema"].is_object());
        assert!(seen[2].body.get("temperature").is_none(), "stays off after the provider refused it");
    }

    /// OpenAI format: tool_calls with string arguments, results as role "tool"; a model that
    /// wants max_completion_tokens gets it.
    #[tokio::test]
    async fn openai_tool_round_trip() {
        let fake = start(Arc::new(|r: &Seen| {
            if r.body.get("max_tokens").is_some() {
                return (400, json!({"error": {"message": "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead."}}));
            }
            let msgs = r.body["messages"].as_array().unwrap();
            assert_eq!(msgs[0]["role"], "system");
            let last = msgs.last().unwrap();
            if last["role"] == "tool" {
                assert_eq!(last["tool_call_id"], "call_1");
                assert_eq!(msgs[msgs.len() - 2]["tool_calls"][0]["id"], "call_1");
                (200, json!({"choices": [{"message": {"role": "assistant", "content": "Done."}, "finish_reason": "stop"}]}))
            } else {
                (200, json!({"choices": [{"message": {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "ask_for_help", "arguments": "{\"reason\":\"complaint\"}"}}
                ]}, "finish_reason": "tool_calls"}]}))
            }
        }))
        .await;
        let asked = Rc::new(RefCell::new(None));
        let tools: Tools = vec![Rc::new(AskForHelp { asked: asked.clone() })];
        let ep = endpoint("openai", Some(&format!("{}/v1", fake.url)), KEY).unwrap();
        let t = turns(&[(Role::User, "this is terrible")]);
        let out = chat(&ep, ChatRequest { model: "gpt-x", system: "sys", turns: &t, tools: &tools, temperature: None }).await.unwrap();
        assert_eq!((out.text.as_str(), out.tools_used.len()), ("Done.", 1));
        assert_eq!(asked.borrow().as_ref().map(|h| h.reason.as_str()), Some("complaint"));
        let seen = fake.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[1].path, "/v1/chat/completions");
        assert_eq!(seen[1].body["max_completion_tokens"], MAX_OUTPUT_TOKENS);
        assert_eq!(seen[1].body["tools"][0]["function"]["name"], "ask_for_help");
    }

    /// A model that never stops calling tools ends after MAX_TOOL_ROUNDS rounds.
    #[tokio::test]
    async fn tool_rounds_are_bounded() {
        let fake = start(Arc::new(|_r: &Seen| {
            (200, json!({"content": [{"type": "tool_use", "id": "x", "name": "ask_for_help", "input": {"reason": "again"}}], "stop_reason": "tool_use"}))
        }))
        .await;
        let tools: Tools = vec![Rc::new(AskForHelp { asked: Rc::new(RefCell::new(None)) })];
        let ep = endpoint("anthropic", Some(&fake.url), KEY).unwrap();
        let t = turns(&[(Role::User, "hi")]);
        let err = chat(&ep, ChatRequest { model: "m", system: "s", turns: &t, tools: &tools, temperature: None }).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::AssistantUnreachable);
        assert_eq!(fake.seen.lock().unwrap().len(), MAX_TOOL_ROUNDS + 1);
    }

    /// A test tool that records its calls.
    struct Probe {
        name: &'static str,
        permission: ToolPermission,
        calls: Rc<RefCell<Vec<Value>>>,
    }

    #[async_trait::async_trait(?Send)]
    impl AssistantTool for Probe {
        fn name(&self) -> String {
            format!("c1_{}", self.name)
        }
        fn description(&self) -> String {
            "probe".into()
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn permission(&self) -> ToolPermission {
            self.permission
        }
        fn label(&self) -> String {
            self.name.into()
        }
        async fn call(&self, input: Value) -> std::result::Result<String, String> {
            self.calls.borrow_mut().push(input);
            Ok(format!("{} done", self.name))
        }
    }

    type Log = Rc<RefCell<Vec<Value>>>;

    fn probes() -> (Tools, Log, Log) {
        let (look, book) = (Rc::new(RefCell::new(vec![])), Rc::new(RefCell::new(vec![])));
        let tools: Tools = vec![
            Rc::new(Probe { name: "look", permission: ToolPermission::Allow, calls: look.clone() }),
            Rc::new(Probe { name: "book", permission: ToolPermission::Ask, calls: book.clone() }),
        ];
        (tools, look, book)
    }

    /// Anthropic: one turn with three calls (allow, ask, allow). The first runs, the loop
    /// pauses at the second; the stored state survives serialization; approved, the rest runs
    /// and all three results go back in one user turn.
    #[tokio::test]
    async fn pause_and_approve_anthropic() {
        let fake = start(Arc::new(|r: &Seen| {
            let msgs = r.body["messages"].as_array().unwrap();
            if msgs.last().unwrap()["content"].is_array() {
                let results = msgs.last().unwrap()["content"].as_array().unwrap();
                let texts: Vec<String> = results.iter().map(|b| format!("{}:{}:{}", b["tool_use_id"].as_str().unwrap(), b["content"].as_str().unwrap(), b["is_error"])).collect();
                (200, json!({"content": [{"type": "text", "text": texts.join(" | ")}], "stop_reason": "end_turn"}))
            } else {
                (200, json!({"content": [
                    {"type": "text", "text": "Let me check."},
                    {"type": "tool_use", "id": "t1", "name": "c1_look", "input": {"q": 1}},
                    {"type": "tool_use", "id": "t2", "name": "c1_book", "input": {"day": "mon"}},
                    {"type": "tool_use", "id": "t3", "name": "c1_look", "input": {"q": 2}}
                ], "stop_reason": "tool_use"}))
            }
        }))
        .await;
        let (tools, look, book) = probes();
        let ep = endpoint("anthropic", Some(&fake.url), KEY).unwrap();
        let t = turns(&[(Role::User, "book me in")]);
        let req = ChatRequest { model: "m", system: "s", turns: &t, tools: &tools, temperature: None };
        let Step::Paused(p) = super::start(&ep, &req).await.unwrap() else { panic!("expected a pause") };
        assert_eq!(p.waiting().unwrap().name, "c1_book");
        assert_eq!((look.borrow().len(), book.borrow().len()), (1, 0), "the allowed call before ran, the asked one did not");
        assert_eq!((p.rounds, p.used.clone()), (1, vec!["look".to_string()]));
        let stored = serde_json::to_string(&p).unwrap();
        assert!(!stored.contains(KEY));
        let p: Paused = serde_json::from_str(&stored).unwrap();
        let Step::Done(out) = resume(&ep, &req, p, true).await.unwrap() else { panic!("expected an answer") };
        assert_eq!(out.text, "t1:look done:false | t2:book done:false | t3:look done:false");
        assert_eq!(out.tools_used, vec!["look".to_string(), "book".to_string()]);
        assert_eq!(*book.borrow(), vec![json!({"day": "mon"})]);
        assert_eq!(look.borrow().len(), 2);
        let seen = fake.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1].body["tools"].as_array().unwrap().len(), 2);
        assert_eq!(seen[1].body["messages"][1]["content"][0]["text"], "Let me check.", "the model's turn went back as it was");
    }

    /// OpenAI: declined, the model is told and the tool never runs; a second asked call in a
    /// later turn pauses again.
    #[tokio::test]
    async fn decline_and_pause_again_openai() {
        let fake = start(Arc::new(|r: &Seen| {
            let msgs = r.body["messages"].as_array().unwrap();
            let tool_msgs: Vec<&Value> = msgs.iter().filter(|m| m["role"] == "tool").collect();
            let call = |id: &str| json!({"choices": [{"message": {"role": "assistant", "content": null, "tool_calls": [
                {"id": id, "type": "function", "function": {"name": "c1_book", "arguments": "{\"day\":\"tue\"}"}}]}}]});
            match tool_msgs.len() {
                0 => (200, call("k1")),
                1 => {
                    assert_eq!(tool_msgs[0]["content"], format!("Error: {DECLINED}"));
                    (200, call("k2"))
                }
                _ => (200, json!({"choices": [{"message": {"role": "assistant", "content": format!("last: {}", tool_msgs[1]["content"].as_str().unwrap())}}]})),
            }
        }))
        .await;
        let (tools, _look, book) = probes();
        let ep = endpoint("openai", Some(&format!("{}/v1", fake.url)), KEY).unwrap();
        let t = turns(&[(Role::User, "book")]);
        let req = ChatRequest { model: "m", system: "sys", turns: &t, tools: &tools, temperature: None };
        let Step::Paused(p) = super::start(&ep, &req).await.unwrap() else { panic!() };
        assert_eq!(p.wire, "openai");
        assert!(p.messages.iter().all(|m| m["role"] != "system"), "the system prompt is not stored");
        let Step::Paused(p) = resume(&ep, &req, p, false).await.unwrap() else { panic!("asked again") };
        assert!(book.borrow().is_empty(), "declined: never ran");
        assert_eq!(p.waiting().unwrap().id, "k2");
        assert!(p.used.is_empty());
        let Step::Done(out) = resume(&ep, &req, p, true).await.unwrap() else { panic!() };
        assert_eq!(out.text, "last: book done");
        assert_eq!(book.borrow().len(), 1);
        let seen = fake.seen.lock().unwrap().clone();
        assert!(seen.iter().all(|r| r.body["messages"][0]["role"] == "system"));
        // Another provider format cannot continue it.
        let Step::Paused(p) = super::start(&ep, &req).await.unwrap() else { panic!() };
        let other = endpoint("anthropic", Some(&fake.url), KEY).unwrap();
        assert!(resume(&other, &req, p, true).await.is_err());
        // Without approvals (assistant_test) an asked call is an error.
        assert!(chat(&ep, ChatRequest { model: "m", system: "sys", turns: &t, tools: &tools, temperature: None }).await.is_err());
    }

    /// What the owner reads is complete and cannot be disguised.
    #[test]
    fn approval_arguments_hide_nothing() {
        let input = json!({"text": format!("{}END", "a".repeat(50_000)), "to": "x\u{202E}y\u{200B}\u{1D173}\u{85}\nz"});
        let shown = approval_arguments(&input);
        assert!(shown.contains("aEND") && !shown.contains('…'));
        assert!(shown.contains(r"x\u202ey\u200b\ud834\udd73\u0085\nz"), "escapes, not the characters");
        assert_eq!(serde_json::from_str::<Value>(&shown).unwrap(), input, "still the same JSON");
    }

    /// Long arguments up to the cap pause with all of them; above it the model is told the call
    /// was refused, the owner is not asked and the tool never runs.
    #[tokio::test]
    async fn arguments_too_long_to_review_are_refused() {
        // `{\n  "text": "` + text + `"\n}` is the text plus 16 characters.
        for (len, asked) in [(MAX_APPROVAL_ARGS - 16, true), (MAX_APPROVAL_ARGS - 15, false)] {
            let fake = start(Arc::new(move |r: &Seen| {
                let last = r.body["messages"].as_array().unwrap().last().unwrap().clone();
                if last["content"].is_array() {
                    let b = &last["content"][0];
                    (200, json!({"content": [{"type": "text", "text": format!("{}:{}", b["is_error"], b["content"].as_str().unwrap())}], "stop_reason": "end_turn"}))
                } else {
                    (200, json!({"content": [{"type": "tool_use", "id": "t1", "name": "c1_book", "input": {"text": "é".repeat(len)}}], "stop_reason": "tool_use"}))
                }
            }))
            .await;
            let (tools, _look, book) = probes();
            let ep = endpoint("anthropic", Some(&fake.url), KEY).unwrap();
            let t = turns(&[(Role::User, "book")]);
            let req = ChatRequest { model: "m", system: "s", turns: &t, tools: &tools, temperature: None };
            match super::start(&ep, &req).await.unwrap() {
                Step::Paused(p) => {
                    assert!(asked, "over the cap the owner is not asked");
                    let shown = approval_arguments(&p.waiting().unwrap().input);
                    assert_eq!(shown.chars().count(), MAX_APPROVAL_ARGS);
                    assert_eq!(shown.matches('é').count(), len, "all of them");
                }
                Step::Done(out) => {
                    assert!(!asked, "up to the cap the owner is asked");
                    assert!(out.text.starts_with("true:the arguments are too long"), "{}", out.text);
                    assert!(out.tools_used.is_empty());
                }
            }
            assert!(book.borrow().is_empty());
        }
    }

    /// The tool-round limit counts the rounds before a pause too.
    #[tokio::test]
    async fn rounds_bounded_across_resume() {
        let fake = start(Arc::new(|_r: &Seen| {
            (200, json!({"content": [{"type": "text", "text": "still going"}, {"type": "tool_use", "id": "x", "name": "c1_book", "input": {}}], "stop_reason": "tool_use"}))
        }))
        .await;
        let (tools, _l, book) = probes();
        let ep = endpoint("anthropic", Some(&fake.url), KEY).unwrap();
        let t = turns(&[(Role::User, "hi")]);
        let req = ChatRequest { model: "m", system: "s", turns: &t, tools: &tools, temperature: None };
        let mut step = super::start(&ep, &req).await.unwrap();
        let mut pauses = 0;
        let out = loop {
            match step {
                Step::Paused(p) => {
                    pauses += 1;
                    step = resume(&ep, &req, p, true).await.unwrap();
                }
                Step::Done(o) => break o,
            }
        };
        assert_eq!(out.text, "still going");
        assert_eq!((pauses, book.borrow().len()), (MAX_TOOL_ROUNDS, MAX_TOOL_ROUNDS));
        assert_eq!(fake.seen.lock().unwrap().len(), MAX_TOOL_ROUNDS + 1);
    }
}
