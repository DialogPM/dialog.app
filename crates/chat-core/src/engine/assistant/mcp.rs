//! A small MCP client: JSON-RPC 2.0 over Streamable HTTP (remote connectors only).
//!
//! Every message is a `POST` to the connector's address. The server answers with plain JSON
//! or with a short server-sent-events stream that carries the answer; both are read here.
//! Only the common subset is spoken: `initialize`, `notifications/initialized`, `tools/list`
//! and `tools/call` (text content). Redirects are never followed (the bearer token would go
//! along), every request has a connect and a total timeout, and answers are size-capped.
//!
//! Everything a connector says (tool names, descriptions, schemas, results) comes from a
//! third party: it is capped here and treated as data by the runner.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use serde_json::{json, Value};

use crate::proxy::Cut;

pub const PROTOCOL_VERSION: &str = "2025-06-18";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BODY: usize = 4 << 20;
pub const MAX_TOOLS: usize = 200;
const MAX_PAGES: usize = 20;
pub const MAX_DESCRIPTION: usize = 1000;
pub const MAX_SCHEMA_BYTES: usize = 20 * 1024;
pub const MAX_RESULT_CHARS: usize = 20_000;
const MAX_NAME: usize = 128;

#[derive(Debug, Clone, PartialEq)]
pub enum McpError {
    /// 401: the connector wants (new) credentials. The `WWW-Authenticate` header, if any.
    Unauthorized(Option<String>),
    /// The tool ran and reported an error (`isError`), or the server answered the call with a
    /// JSON-RPC error.
    Tool(String),
    /// Anything else (network, status, malformed answer). Short and without secrets.
    Failed(String),
}

impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            McpError::Unauthorized(_) => write!(f, "the connector wants to be authorized"),
            McpError::Tool(m) | McpError::Failed(m) => write!(f, "{m}"),
        }
    }
}

/// A tool as the connector listed it (already capped and checked).
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
    pub destructive: bool,
}

pub fn http_client(timeout: Duration) -> std::result::Result<reqwest::Client, String> {
    crate::platform::http::outside_client_builder(CONNECT_TIMEOUT, timeout)
        .build()
        .map_err(|e| format!("http client: {e}"))
}

/// Text from a third party, made safe to show and to hand to a model: no control characters
/// (except newlines and tabs), at most `max` characters.
pub fn clean_text(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').take(max).collect()
}

/// Reads a body, at most [`MAX_BODY`] bytes.
pub async fn read_body(resp: reqwest::Response) -> std::result::Result<Vec<u8>, String> {
    let mut body = crate::platform::http::Chunks::new(resp);
    let mut buf = Vec::new();
    while let Some(chunk) = body.next().await.map_err(|e| net_text(&e))? {
        if buf.len() + chunk.len() > MAX_BODY {
            return Err("the answer is too large".into());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// A network error, short (reqwest's text has the URL, which is not secret here, but keep it
/// brief for the UI).
pub fn net_text(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "the connector did not answer in time".into()
    } else if crate::platform::http::is_connect(e) {
        "cannot reach the connector".into()
    } else {
        "the connection to the connector failed".into()
    }
}

pub struct McpClient {
    url: String,
    /// The client lives on one route: once the proxy setting changes, its requests fail.
    cut: Cut,
    http: reqwest::Client,
    token: RefCell<Option<String>>,
    session: RefCell<Option<String>>,
    protocol: RefCell<Option<String>>,
    next_id: Cell<i64>,
}

impl std::fmt::Debug for McpClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpClient").field("url", &self.url).finish_non_exhaustive()
    }
}

impl McpClient {
    pub fn new(url: &str) -> std::result::Result<Self, McpError> {
        Ok(Self {
            url: url.to_string(),
            cut: Cut::new(),
            http: http_client(CALL_TIMEOUT).map_err(McpError::Failed)?,
            token: RefCell::new(None),
            session: RefCell::new(None),
            protocol: RefCell::new(None),
            next_id: Cell::new(1),
        })
    }

    pub fn set_token(&self, token: Option<String>) {
        *self.token.borrow_mut() = token;
    }

    async fn post(&self, body: &Value) -> std::result::Result<reqwest::Response, McpError> {
        let mut rb = self
            .http
            .post(&self.url)
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
            .body(body.to_string());
        if let Some(t) = self.token.borrow().as_deref() {
            rb = rb.bearer_auth(t);
        }
        if let Some(s) = self.session.borrow().as_deref() {
            rb = rb.header("mcp-session-id", s);
        }
        if let Some(p) = self.protocol.borrow().as_deref() {
            rb = rb.header("mcp-protocol-version", p);
        }
        let resp = rb.send().await.map_err(|e| McpError::Failed(net_text(&e)))?;
        let status = resp.status().as_u16();
        if status == 401 {
            let h = resp.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).map(str::to_string);
            return Err(McpError::Unauthorized(h));
        }
        if !(200..300).contains(&status) {
            return Err(McpError::Failed(format!("the connector answered {status}")));
        }
        Ok(resp)
    }

    /// One request; the JSON-RPC `result`.
    pub async fn request(&self, method: &str, params: Value) -> std::result::Result<Value, McpError> {
        self.cut.run(self.request_uncut(method, params)).await.map_err(|e| McpError::Failed(e.message))?
    }

    async fn request_uncut(&self, method: &str, params: Value) -> std::result::Result<Value, McpError> {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let resp = self.post(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await?;
        if method == "initialize" {
            let sid = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()).map(str::to_string);
            *self.session.borrow_mut() = sid.filter(|s| !s.is_empty() && s.len() <= 1024);
        }
        let sse = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|c| c.to_ascii_lowercase().starts_with("text/event-stream"));
        let msg = if sse { read_sse(resp, id).await? } else { find_response(&parse_json(&read_body(resp).await.map_err(McpError::Failed)?)?, id)? };
        if let Some(err) = msg.get("error") {
            let text = err.get("message").and_then(Value::as_str).unwrap_or("error");
            return Err(McpError::Tool(clean_text(text, 500)));
        }
        msg.get("result").cloned().ok_or_else(|| McpError::Failed("the connector's answer has no result".into()))
    }

    pub async fn notify(&self, method: &str, params: Value) -> std::result::Result<(), McpError> {
        let body = json!({ "jsonrpc": "2.0", "method": method, "params": params });
        self.cut.run(self.post(&body)).await.map_err(|e| McpError::Failed(e.message))?.map(|_| ())
    }

    /// Starts a session (a new one each time it is called).
    pub async fn initialize(&self) -> std::result::Result<(), McpError> {
        *self.session.borrow_mut() = None;
        *self.protocol.borrow_mut() = None;
        let result = self
            .request(
                "initialize",
                json!({ "protocolVersion": PROTOCOL_VERSION, "capabilities": {}, "clientInfo": { "name": "Dialog", "version": env!("CARGO_PKG_VERSION") } }),
            )
            .await
            .map_err(|e| match e {
                McpError::Tool(m) => McpError::Failed(format!("the connector refused to start: {m}")),
                e => e,
            })?;
        let version = result.get("protocolVersion").and_then(Value::as_str).filter(|v| !v.is_empty() && v.len() <= 32 && v.is_ascii());
        *self.protocol.borrow_mut() = Some(version.unwrap_or(PROTOCOL_VERSION).to_string());
        self.notify("notifications/initialized", json!({})).await
    }

    /// The connector's tools (all pages, at most [`MAX_TOOLS`]); tools whose name or schema
    /// cannot be used are left out.
    pub async fn list_tools(&self) -> std::result::Result<Vec<RemoteTool>, McpError> {
        let mut out: Vec<RemoteTool> = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let result = self.request("tools/list", params).await.map_err(|e| match e {
                McpError::Tool(m) => McpError::Failed(format!("the connector cannot list its tools: {m}")),
                e => e,
            })?;
            for t in result.get("tools").and_then(Value::as_array).into_iter().flatten() {
                if out.len() >= MAX_TOOLS {
                    return Ok(out);
                }
                if let Some(tool) = parse_tool(t) {
                    if !out.iter().any(|o| o.name == tool.name) {
                        out.push(tool);
                    }
                }
            }
            match result.get("nextCursor").and_then(Value::as_str).filter(|c| !c.is_empty()) {
                Some(c) if out.len() < MAX_TOOLS => cursor = Some(c.to_string()),
                _ => break,
            }
        }
        Ok(out)
    }

    /// Calls a tool: the text items of its content, joined (at most [`MAX_RESULT_CHARS`]).
    pub async fn call_tool(&self, name: &str, arguments: Value) -> std::result::Result<String, McpError> {
        let arguments = if arguments.is_object() { arguments } else { json!({}) };
        let result = self.request("tools/call", json!({ "name": name, "arguments": arguments })).await?;
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        let text = clean_text(&text, MAX_RESULT_CHARS);
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            return Err(McpError::Tool(if text.trim().is_empty() { "the tool failed".into() } else { text }));
        }
        Ok(text)
    }
}

fn parse_json(buf: &[u8]) -> std::result::Result<Value, McpError> {
    serde_json::from_slice(buf).map_err(|_| McpError::Failed("the connector's answer is not JSON-RPC".into()))
}

/// The response with `id` in a single message or a batch.
fn find_response(v: &Value, id: i64) -> std::result::Result<Value, McpError> {
    let matches = |m: &Value| m.get("id").and_then(Value::as_i64) == Some(id) && (m.get("result").is_some() || m.get("error").is_some());
    match v {
        Value::Array(items) => items.iter().find(|m| matches(m)).cloned(),
        m if matches(m) => Some(m.clone()),
        _ => None,
    }
    .ok_or_else(|| McpError::Failed("the connector's answer is not JSON-RPC".into()))
}

/// Reads server-sent events until the response with `id` arrives (other messages, like
/// progress notifications or server requests, are skipped).
async fn read_sse(resp: reqwest::Response, id: i64) -> std::result::Result<Value, McpError> {
    let mut resp = crate::platform::http::Chunks::new(resp);
    let mut buf: Vec<u8> = Vec::new();
    let mut total = 0usize;
    let mut data = String::new();
    loop {
        // Complete lines in the buffer first.
        while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !data.is_empty() {
                    if let Ok(v) = serde_json::from_str::<Value>(&data) {
                        if let Ok(m) = find_response(&v, id) {
                            return Ok(m);
                        }
                    }
                    data.clear();
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(d.strip_prefix(' ').unwrap_or(d));
            }
        }
        match resp.next().await.map_err(|e| McpError::Failed(net_text(&e)))? {
            Some(chunk) => {
                total += chunk.len();
                if total > MAX_BODY {
                    return Err(McpError::Failed("the answer is too large".into()));
                }
                buf.extend_from_slice(&chunk);
            }
            None => {
                // The stream ended: a last event without its blank line still counts.
                if !data.is_empty() {
                    if let Ok(m) = serde_json::from_str::<Value>(&data).map_err(|_| ()).and_then(|v| find_response(&v, id).map_err(|_| ())) {
                        return Ok(m);
                    }
                }
                return Err(McpError::Failed("the connector closed the stream without an answer".into()));
            }
        }
    }
}

fn parse_tool(t: &Value) -> Option<RemoteTool> {
    let name = t.get("name").and_then(Value::as_str)?.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return None;
    }
    let schema = match t.get("inputSchema") {
        Some(s @ Value::Object(_)) => s.clone(),
        None | Some(Value::Null) => json!({ "type": "object", "properties": {} }),
        Some(_) => return None,
    };
    if schema.to_string().len() > MAX_SCHEMA_BYTES {
        log::info!("connector tool {name}: schema too large, left out");
        return None;
    }
    let ann = t.get("annotations");
    let hint = |k: &str| ann.and_then(|a| a.get(k)).and_then(Value::as_bool) == Some(true);
    let read_only = hint("readOnlyHint");
    let destructive = !read_only && hint("destructiveHint");
    let description = t.get("description").and_then(Value::as_str).or_else(|| t.get("title").and_then(Value::as_str)).unwrap_or("");
    Some(RemoteTool { name: name.to_string(), description: clean_text(description.trim(), MAX_DESCRIPTION), input_schema: schema, read_only, destructive })
}

/// The default permission of a listed tool: destructive → block, else ask. A tool the
/// connector marks read-only asks too. The assistant answers other people, who write the
/// messages the model reads, so what a tool returns can end up in a reply to them; and the
/// mark is the connector's word about itself. Only the owner turns "ask" into "allow".
pub fn default_permission(t: &RemoteTool) -> &'static str {
    if t.destructive {
        "block"
    } else {
        "ask"
    }
}

/// The name a model sees for a connector tool: `c{n}_{name}` with only `[a-zA-Z0-9_-]`, at
/// most 64 characters, unique among `taken`.
pub fn exposed_name(n: usize, name: &str, taken: &[String]) -> String {
    let clean: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    let base: String = format!("c{n}_{clean}").chars().take(64).collect();
    if !taken.contains(&base) {
        return base;
    }
    for k in 2.. {
        let suffix = format!("_{k}");
        let candidate = format!("{}{suffix}", base.chars().take(64 - suffix.len()).collect::<String>());
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

#[cfg(test)]
pub(crate) mod fake {
    //! A fake MCP server (and OAuth authorization server) on 127.0.0.1 for tests: bare
    //! HTTP/1.1, answers from a closure that may return JSON or an SSE body.

    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Debug, Clone)]
    pub struct Req {
        pub method: String,
        pub path: String,
        pub headers: Vec<(String, String)>,
        pub body: String,
    }

    impl Req {
        pub fn header(&self, name: &str) -> Option<&str> {
            self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
        }
        pub fn json(&self) -> serde_json::Value {
            serde_json::from_str(&self.body).unwrap_or(serde_json::Value::Null)
        }
        /// A form body or the query string as pairs.
        pub fn form(&self) -> Vec<(String, String)> {
            url::form_urlencoded::parse(self.body.as_bytes()).into_owned().collect()
        }
        pub fn form_value(&self, k: &str) -> Option<String> {
            self.form().into_iter().find(|(a, _)| a == k).map(|(_, v)| v)
        }
    }

    pub struct Resp {
        pub status: u16,
        pub content_type: &'static str,
        pub headers: Vec<(String, String)>,
        pub body: String,
    }

    impl Resp {
        pub fn json(status: u16, v: serde_json::Value) -> Self {
            Resp { status, content_type: "application/json", headers: vec![], body: v.to_string() }
        }
        pub fn sse(events: &[serde_json::Value]) -> Self {
            let mut body = String::from(": keepalive\n\n");
            for e in events {
                body.push_str(&format!("event: message\ndata: {e}\n\n"));
            }
            Resp { status: 200, content_type: "text/event-stream", headers: vec![], body }
        }
        pub fn with_header(mut self, k: &str, v: &str) -> Self {
            self.headers.push((k.into(), v.into()));
            self
        }
    }

    pub type Handler = Arc<dyn Fn(&Req) -> Resp + Send + Sync>;

    pub struct FakeServer {
        pub url: String,
        pub seen: Arc<Mutex<Vec<Req>>>,
    }

    pub async fn start(handler: Handler) -> FakeServer {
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
                    let (head_end, len) = loop {
                        let n = sock.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..p]).to_lowercase();
                            let len = head.lines().find_map(|l| l.strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))).unwrap_or(0);
                            break (p + 4, len);
                        }
                    };
                    while buf.len() < head_end + len {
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
                    let req = Req { method, path, headers, body: String::from_utf8_lossy(&buf[head_end..]).to_string() };
                    let r = handler(&req);
                    log.lock().unwrap().push(req);
                    let mut extra = String::new();
                    for (k, v) in &r.headers {
                        extra.push_str(&format!("{k}: {v}\r\n"));
                    }
                    let resp = format!(
                        "HTTP/1.1 {} X\r\ncontent-type: {}\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{}",
                        r.status,
                        r.content_type,
                        r.body.len(),
                        r.body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        FakeServer { url, seen }
    }
}
