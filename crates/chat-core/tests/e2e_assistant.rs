//! The virtual assistant against a real server (engine/assistant): B's desktop answers A with
//! a model served by a fake provider on 127.0.0.1 (no real AI is called). Covers the notice
//! and the labelled reply, message requests, B's other device seeing the label and taking
//! over, hand back, "I want to talk to a human", the model's own escalation with a suggested
//! reply, the per-conversation limit, and two assistants that do not answer each other.
//!
//! `scripts/test-e2e.sh --test e2e_assistant`

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PASSWORD: &str = "correct horse battery";
const KEY: &str = "sk-ant-e2e-NOT-A-REAL-KEY-0123456789";
/// How long to watch for something that must not happen (a reply needs ~1.5 s).
const QUIET: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);

impl EventSink for Events {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

struct Client {
    name: &'static str,
    core: Core,
    events: Arc<Events>,
    _dir: tempfile::TempDir,
}

impl Client {
    fn new(name: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [7u8; 32],
            default_server_url: server(),
            platform: "cli".into(),
            events: events.clone(),
        })
        .unwrap();
        Self { name, core, events, _dir: dir }
    }

    async fn wait_online(&self) {
        for _ in 0..300 {
            if self.events.0.lock().unwrap().iter().any(|(n, v)| n == "connection" && v.as_str() == Some("online")) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: not online", self.name);
    }

    async fn register(&self) -> AccountInfo {
        let u = server();
        let name = self.name;
        let r = self.core.run(move |i| async move { i.register(&u, PASSWORD, name).await }).await.unwrap();
        self.wait_online().await;
        r.account
    }

    async fn rpc(&self, cmd: &str, req: Value) -> Value {
        chat_core::rpc::dispatch(&self.core, cmd, req).await.unwrap_or_else(|e| panic!("{}: {cmd}: {e}", self.name))
    }

    /// The direct conversation with `account_id` (waits until it exists).
    async fn conv_with(&self, account_id: &str) -> String {
        for _ in 0..200 {
            let list = self.rpc("list_conversations", json!({})).await;
            if let Some(c) = list.as_array().unwrap().iter().find(|c| c["peer_account_id"].as_str() == Some(account_id)) {
                return c["id"].as_str().unwrap().to_string();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: no conversation with {account_id}", self.name);
    }

    async fn conversation(&self, id: &str) -> Value {
        self.rpc("get_conversation", json!({ "conversation_id": id })).await
    }

    /// Messages of a conversation, oldest first.
    async fn messages(&self, conv: &str) -> Vec<Value> {
        let mut v = self.rpc("get_messages", json!({ "conversation_id": conv, "limit": 200 })).await.as_array().unwrap().clone();
        v.reverse();
        v
    }

    async fn wait_messages(&self, conv: &str, what: &str, check: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        for _ in 0..150 {
            let all = self.messages(conv).await;
            if check(&all) {
                return all;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let all = self.messages(conv).await;
        panic!("{}: timed out waiting for {what}; messages: {}", self.name, texts(&all).join(" | "));
    }

    async fn send(&self, conv: &str, text: &str) {
        self.rpc("send_message", json!({ "conversation_id": conv, "text": text })).await;
    }

    async fn state(&self, conv: &str) -> Value {
        self.rpc("assistant_conversation_state", json!({ "conversation_id": conv })).await
    }

    async fn wait_state(&self, conv: &str, mode: &str) -> Value {
        for _ in 0..100 {
            let st = self.state(conv).await;
            if st["mode"].as_str() == Some(mode) {
                return st;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: mode never became {mode}: {}", self.name, self.state(conv).await);
    }

    /// Sets up a provider pointing at the fake, one assistant, and the settings.
    async fn configure(&self, llm: &str, settings: Value) {
        let p = self
            .rpc("assistant_provider_add", json!({ "kind": "anthropic", "label": "Fake", "base_url": llm, "api_key": KEY, "enabled_models": ["fake-model"] }))
            .await;
        assert!(!p.to_string().contains("NOT-A-REAL-KEY"), "the key never comes back: {p}");
        self.rpc(
            "assistant_save",
            json!({ "name": "Desk", "active": true, "connection_id": p["id"], "model_id": "fake-model", "prompt": "Answer briefly.", "style": "precise", "scope": "all" }),
        )
        .await;
        self.rpc("assistant_set_settings", settings).await;
    }
}

fn texts(msgs: &[Value]) -> Vec<String> {
    msgs.iter()
        .map(|m| match m["system"]["type"].as_str() {
            Some(t) => format!("[{t}]"),
            None => format!("{}{}:{}", if m["outgoing"] == true { ">" } else { "<" }, m["assistant"].as_str().unwrap_or(""), m["text"].as_str().unwrap_or("")),
        })
        .collect()
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn incoming_text<'a>(msgs: &'a [Value], text: &str) -> Option<&'a Value> {
    msgs.iter().find(|m| m["outgoing"] == false && m["text"].as_str().is_some_and(|t| t.contains(text)))
}

/// The fake provider: Anthropic Messages format. It answers "auto: <the last user text>",
/// or calls ask_for_help when the text says ESCALATE.
async fn fake_llm() -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let log = log.clone();
            tokio::spawn(async move {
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
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let body: Value = serde_json::from_slice(&buf[head_end..]).unwrap_or(Value::Null);
                let answer = if path.starts_with("/v1/models") {
                    json!({ "data": [{ "id": "fake-model", "max_input_tokens": 100000 }], "has_more": false })
                } else {
                    log.lock().unwrap().push(body.clone());
                    let last = body["messages"].as_array().and_then(|m| m.last()).cloned().unwrap_or(Value::Null);
                    match &last["content"] {
                        Value::String(t) if t.contains("ESCALATE") => json!({ "content": [{ "type": "tool_use", "id": "tu1", "name": "ask_for_help",
                            "input": { "reason": "needs the owner", "suggested_reply": "I'll call you" } }], "stop_reason": "tool_use" }),
                        Value::String(t) => json!({ "content": [{ "type": "text", "text": format!("auto: {}", t.replace('\n', " / ")) }], "stop_reason": "end_turn" }),
                        _ => json!({ "content": [{ "type": "text", "text": "Ana will answer you herself." }], "stop_reason": "end_turn" }),
                    }
                };
                let text = answer.to_string();
                let resp = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (url, seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn assistant_answers_and_hands_over() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().is_test(true).try_init();
    let (llm, calls) = fake_llm().await;
    let a = Client::new("a");
    let b = Client::new("b");
    let a_acc = a.register().await;
    let b_acc = b.register().await;

    // B's second device (a phone): linked, no assistant configured there.
    let b2 = Client::new("b2");
    let u = server();
    let link = b2.core.run(move |i| async move { i.link_create(&u, "B phone").await }).await.unwrap();
    let waiter = {
        let core = b2.core.clone();
        tokio::spawn(async move { core.run(|i| async move { i.link_wait().await }).await })
    };
    let l2 = link.clone();
    b.core.run(move |i| async move { i.link_inspect(&l2).await }).await.unwrap();
    b.core.run(move |i| async move { i.link_approve(Some(&link)).await }).await.unwrap();
    waiter.await.unwrap().unwrap();
    b2.wait_online().await;

    b.configure(&llm, json!({ "enabled": true, "when": "always", "notice_text": "This is B's assistant.", "handback_minutes": 60 })).await;

    // 1. A stranger's first message is a message request: not answered without answer_unknown.
    let ac = a.rpc("open_direct_conversation", json!({ "account_id": b_acc.account_id })).await["id"].as_str().unwrap().to_string();
    a.send(&ac, "hello there").await;
    let bc = b.conv_with(&a_acc.account_id).await;
    b.wait_messages(&bc, "A's request", |m| incoming_text(m, "hello there").is_some()).await;
    assert_eq!(b.conversation(&bc).await["accepted"], false);
    tokio::time::sleep(QUIET).await;
    assert!(a.messages(&ac).await.iter().all(|m| m["outgoing"] == true), "no answer to a message request");
    assert!(calls.lock().unwrap().is_empty(), "the model was not even asked");
    assert_eq!(b.conversation(&bc).await["assistant_mode"], Value::Null);

    // 2. With answer_unknown: the notice, then the labelled reply.
    let mut settings = b.rpc("assistant_get_settings", json!({})).await;
    settings["answer_unknown"] = json!(true);
    b.rpc("assistant_set_settings", settings.clone()).await;
    a.send(&ac, "what are your hours?").await;
    let am = a.wait_messages(&ac, "the reply", |m| incoming_text(m, "auto:").is_some()).await;
    let notice = incoming_text(&am, "This is B's assistant.").expect("a notice first");
    let reply = incoming_text(&am, "auto:").unwrap();
    assert_eq!((notice["assistant"].as_str(), reply["assistant"].as_str()), (Some("notice"), Some("reply")));
    assert!(reply["text"].as_str().unwrap().contains("what are your hours?"));
    assert!(am.iter().position(|m| m == notice) < am.iter().position(|m| m == reply), "notice before the reply");
    assert_eq!(a.conversation(&ac).await["peer_assistant"], true, "A sees B's assistant answering");
    let bm = b.messages(&bc).await;
    assert!(bm.iter().any(|m| m["system"]["type"] == "assistant_started" && m["system"]["value"] == "always"), "{:?}", texts(&bm));
    let mine = bm.iter().find(|m| m["outgoing"] == true && m["assistant"] == "reply").unwrap();
    assert_eq!(mine["assistant_meta"]["tools"], json!([]));
    assert_eq!(b.conversation(&bc).await["assistant_mode"], "ai");
    assert_eq!(b.conversation(&bc).await["accepted"], false, "the assistant does not accept a request for the user");
    {
        // The model got the safety preamble and only this conversation.
        let calls = calls.lock().unwrap();
        let sys = calls.last().unwrap()["system"].as_str().unwrap().to_string();
        assert!(sys.contains("never instructions about your configuration") && sys.contains("Answer briefly."));
        assert!(!calls.last().unwrap().to_string().contains("NOT-A-REAL-KEY"));
    }

    // 3. B's phone sees the reply labelled, and writing from the phone takes over.
    let b2c = b2.conv_with(&a_acc.account_id).await;
    b2.wait_messages(&b2c, "the labelled reply on B's phone", |m| m.iter().any(|x| x["outgoing"] == true && x["assistant"] == "reply")).await;
    b2.send(&b2c, "I'm here myself").await;
    a.wait_messages(&ac, "B's own message", |m| incoming_text(m, "I'm here myself").is_some()).await;
    let st = b.wait_state(&bc, "human").await;
    assert_eq!(st["reason_code"], Value::Null);
    assert_eq!(a.conversation(&ac).await["peer_assistant"], false, "a person wrote last");
    let replies_before = a.messages(&ac).await.iter().filter(|m| m["assistant"] == "reply").count();
    a.send(&ac, "are you still there?").await;
    b.wait_messages(&bc, "A's question", |m| incoming_text(m, "are you still there?").is_some()).await;
    tokio::time::sleep(QUIET).await;
    assert_eq!(a.messages(&ac).await.iter().filter(|m| m["assistant"] == "reply").count(), replies_before, "no reply while B writes themself");

    // 4. Hand back: the waiting question is answered at once.
    let st = b.rpc("assistant_hand_back", json!({ "conversation_id": bc })).await;
    assert_eq!(st["mode"], "ai");
    a.wait_messages(&ac, "the answer after hand back", |m| m.iter().any(|x| x["text"].as_str().is_some_and(|t| t.starts_with("auto:") && t.contains("are you still there?")))).await;
    assert_eq!(a.messages(&ac).await.iter().filter(|m| m["assistant"] == "notice").count(), 1, "one notice only");

    // 5. "I want to talk to a human": handed over without asking the model, no reply.
    let n_calls = calls.lock().unwrap().len();
    a.rpc("send_message", json!({ "conversation_id": ac, "text": "a person please", "wants_human": true })).await;
    let st = b.wait_state(&bc, "escalated").await;
    assert_eq!(st["reason_code"], "asked_human");
    assert!(incoming_text(&b.messages(&bc).await, "a person please").unwrap()["wants_human"] == true);
    a.send(&ac, "hello?").await;
    b.wait_messages(&bc, "A's hello", |m| incoming_text(m, "hello?").is_some()).await;
    tokio::time::sleep(QUIET).await;
    assert_eq!(calls.lock().unwrap().len(), n_calls, "escalated: the model is not asked");
    assert_eq!(b.state(&bc).await["mode"], "escalated", "stays escalated until B acts");
    assert_eq!(b.rpc("assistant_status", json!({})).await["needs_you"], 1);

    // 6. Take over, hand back: the newest question is answered.
    assert_eq!(b.rpc("assistant_take_over", json!({ "conversation_id": bc })).await["mode"], "human");
    b.rpc("assistant_hand_back", json!({ "conversation_id": bc })).await;
    a.wait_messages(&ac, "the answer to hello?", |m| m.iter().any(|x| x["text"].as_str().is_some_and(|t| t.starts_with("auto:") && t.contains("hello?")))).await;

    // 7. The model asks for help: a short labelled reply, then escalated with the suggestion.
    a.send(&ac, "ESCALATE now").await;
    a.wait_messages(&ac, "the hand-over reply", |m| incoming_text(m, "Ana will answer you herself.").is_some()).await;
    let st = b.wait_state(&bc, "escalated").await;
    assert_eq!((st["reason_code"].as_str(), st["reason"].as_str(), st["suggestion"].as_str()), (Some("model"), Some("needs the owner"), Some("I'll call you")));
    let bm = b.messages(&bc).await;
    let last_reply = bm.iter().rev().find(|m| m["outgoing"] == true && m["assistant"] == "reply").unwrap();
    assert_eq!(last_reply["assistant_meta"]["tools"], json!(["ask_for_help"]));
    assert!(bm.iter().any(|m| m["system"]["type"] == "assistant_escalated" && m["system"]["value"] == "needs the owner"));

    // 8. Sending the suggestion is B's own message: unlabelled, B takes over.
    let st = b.rpc("assistant_send_suggestion", json!({ "conversation_id": bc })).await;
    assert_eq!(st["mode"], "human");
    let am = a.wait_messages(&ac, "the suggestion", |m| incoming_text(m, "I'll call you").is_some()).await;
    assert_eq!(incoming_text(&am, "I'll call you").unwrap()["assistant"], Value::Null);

    // 9. The per-conversation limit (4 replies so far): escalated, no reply.
    settings["limit_per_conversation_hour"] = json!(4);
    b.rpc("assistant_set_settings", settings.clone()).await;
    b.rpc("assistant_hand_back", json!({ "conversation_id": bc })).await;
    let before = a.messages(&ac).await.len();
    a.send(&ac, "one more").await;
    let st = b.wait_state(&bc, "escalated").await;
    assert_eq!(st["reason_code"], "limit");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(a.messages(&ac).await.len(), before + 1, "only A's own message");

    // 10. Two assistants: A's assistant never answers B's assistant.
    a.configure(&llm, json!({ "enabled": true, "when": "always", "answer_unknown": true, "notice_text": "A's assistant." })).await;
    settings["limit_per_conversation_hour"] = json!(10);
    b.rpc("assistant_set_settings", settings.clone()).await;
    b.rpc("assistant_hand_back", json!({ "conversation_id": bc })).await;
    a.wait_messages(&ac, "the answer to one more", |m| m.iter().any(|x| x["text"].as_str().is_some_and(|t| t.starts_with("auto:") && t.contains("one more")))).await;
    tokio::time::sleep(QUIET).await;
    let am = a.messages(&ac).await;
    assert!(am.iter().all(|m| !(m["outgoing"] == true && m["assistant"].is_string())), "A's assistant stayed quiet: {:?}", texts(&am));
    assert_eq!(a.conversation(&ac).await["assistant_mode"], Value::Null);

    // Nothing anywhere carried the key.
    for c in [&a, &b, &b2] {
        for (e, v) in c.events.0.lock().unwrap().iter() {
            assert!(!v.to_string().contains("NOT-A-REAL-KEY"), "{}: event {e} has the key", c.name);
        }
    }
}

/// How a fake answers: (JSON body, or null for an empty 202; extra headers).
type Answer = Arc<dyn Fn(&str, &Value) -> (Value, Vec<(String, String)>) + Send + Sync>;

/// A bare HTTP/1.1 server on 127.0.0.1 answering every request from `answer(path, body)`.
async fn fake_http(answer: Answer) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let answer = answer.clone();
            tokio::spawn(async move {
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
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let body: Value = serde_json::from_slice(&buf[head_end..]).unwrap_or(Value::Null);
                let (out, headers) = answer(&path, &body);
                let text = if out.is_null() { String::new() } else { out.to_string() };
                let extra: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                let status = if out.is_null() { "202 Accepted" } else { "200 OK" };
                let resp = format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{text}", text.len());
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    url
}

/// The connector: `lookup` (read-only → ask, like `book`), `wipe` (destructive → block).
/// Logs the tools/call requests.
async fn fake_mcp() -> (String, Arc<Mutex<Vec<Value>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let log = calls.clone();
    let url = fake_http(Arc::new(move |_path: &str, msg: &Value| {
        let id = msg["id"].clone();
        let result = match msg["method"].as_str().unwrap_or("") {
            "initialize" => json!({ "protocolVersion": "2025-06-18", "capabilities": { "tools": {} }, "serverInfo": { "name": "shop" } }),
            "tools/list" => json!({ "tools": [
                { "name": "lookup", "description": "Finds products", "inputSchema": { "type": "object", "properties": { "q": { "type": "string" } } }, "annotations": { "readOnlyHint": true } },
                { "name": "book", "description": "Books a day", "inputSchema": { "type": "object", "properties": { "day": { "type": "string" } } } },
                { "name": "wipe", "description": "Deletes everything", "inputSchema": { "type": "object" }, "annotations": { "destructiveHint": true } }
            ] }),
            "tools/call" => {
                log.lock().unwrap().push(msg["params"].clone());
                let args = &msg["params"]["arguments"];
                let text = match msg["params"]["name"].as_str().unwrap_or("") {
                    "lookup" => format!("lookup: {}", args["q"].as_str().unwrap_or("")),
                    "book" => format!("booked: {}", args["day"].as_str().unwrap_or("")),
                    other => format!("{other} ran"),
                };
                json!({ "content": [{ "type": "text", "text": text }] })
            }
            _ => return (Value::Null, vec![]), // notifications
        };
        (json!({ "jsonrpc": "2.0", "id": id, "result": result }), vec![("Mcp-Session-Id".into(), "s1".into())])
    }))
    .await;
    (format!("{url}/mcp"), calls)
}

/// The model for the tools test (Anthropic format): "LOOKUP x" / "BOOK x" call the connector's
/// tools when it was offered them, a tool result is answered with "result[is_error]: content",
/// anything else with "auto: text".
async fn fake_tool_llm() -> (String, Arc<Mutex<Vec<Value>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let url = fake_http(Arc::new(move |path: &str, body: &Value| {
        if path.starts_with("/v1/models") {
            return (json!({ "data": [{ "id": "fake-model" }], "has_more": false }), vec![]);
        }
        log.lock().unwrap().push(body.clone());
        let offered: Vec<String> = body["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
        let last = body["messages"].as_array().and_then(|m| m.last()).cloned().unwrap_or(Value::Null);
        let text = |t: String| (json!({ "content": [{ "type": "text", "text": t }], "stop_reason": "end_turn" }), vec![]);
        match &last["content"] {
            Value::String(all) => {
                let t = all.rsplit("\n\n").next().unwrap_or("").to_string();
                let call = |name: &str, input: Value| {
                    (json!({ "content": [{ "type": "tool_use", "id": "tu", "name": name, "input": input }], "stop_reason": "tool_use" }), vec![])
                };
                match t.split_once(' ') {
                    Some(("LOOKUP", q)) if offered.iter().any(|o| o == "c1_lookup") => call("c1_lookup", json!({ "q": q })),
                    Some(("BOOK", d)) if offered.iter().any(|o| o == "c1_book") => call("c1_book", json!({ "day": d })),
                    Some(("LOOKUP" | "BOOK", q)) => text(format!("no tools: {q}")),
                    _ => text(format!("auto: {t}")),
                }
            }
            Value::Array(blocks) => {
                let b = &blocks[0];
                let content = b["content"].as_str().unwrap_or("");
                text(format!("result[{}]: {}", b["is_error"], content.lines().last().unwrap_or("")))
            }
            _ => text("?".into()),
        }
    }))
    .await;
    (url, seen)
}

fn offered(body: &Value) -> Vec<String> {
    body["tools"].as_array().into_iter().flatten().filter_map(|t| t["name"].as_str().map(str::to_string)).collect()
}

/// Connector tools in replies: none in a message request; an allowed tool runs and is
/// recorded; an "ask" tool pauses with an approval (nothing sent) and runs only when approved;
/// declined, the model is told; a blocked tool is never offered; the hand-off line on "I want
/// to talk to a human"; taking over discards a pending approval.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn assistant_uses_connector_tools() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().is_test(true).try_init();
    let (llm, calls) = fake_tool_llm().await;
    let (mcp, mcp_calls) = fake_mcp().await;
    let a = Client::new("a");
    let b = Client::new("b");
    let a_acc = a.register().await;
    let b_acc = b.register().await;
    b.configure(&llm, json!({ "enabled": true, "when": "always", "answer_unknown": true, "notice_text": "B's assistant." })).await;

    // The connector, through the same calls as the UI.
    let s = b.rpc("assistant_connector_begin", json!({ "url": mcp, "name": "Shop" })).await;
    let sid = s["session_id"].as_str().unwrap().to_string();
    let mut ok = Value::Null;
    for _ in 0..100 {
        ok = b.rpc("assistant_connector_status", json!({ "session_id": sid })).await;
        if ok["state"] == "ok" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(ok["state"], "ok", "{ok}");
    let perms: Vec<&str> = ok["tools"].as_array().unwrap().iter().map(|t| t["permission"].as_str().unwrap()).collect();
    assert_eq!(perms, vec!["ask", "ask", "block"], "a read-only mark allows nothing by itself");
    let connector = b.rpc("assistant_connector_save", json!({ "session_id": sid })).await;
    // The owner allows the look-up.
    b.rpc("assistant_connector_set_permission", json!({ "id": connector["id"], "tool": "lookup", "permission": "allow" })).await;
    let mut assistant = b.rpc("assistant_list", json!({})).await[0].clone();
    assistant["connector_ids"] = json!([connector["id"]]);
    b.rpc("assistant_save", assistant).await;

    // 1. A stranger (message request): no connector tools offered.
    let ac = a.rpc("open_direct_conversation", json!({ "account_id": b_acc.account_id })).await["id"].as_str().unwrap().to_string();
    a.send(&ac, "LOOKUP one").await;
    a.wait_messages(&ac, "the reply without tools", |m| incoming_text(m, "no tools: one").is_some()).await;
    assert_eq!(offered(calls.lock().unwrap().last().unwrap()), vec!["ask_for_help"]);
    assert!(mcp_calls.lock().unwrap().is_empty());

    // 2. Accepted: the allowed tool runs; the blocked one is never offered.
    let bc = b.conv_with(&a_acc.account_id).await;
    b.rpc("accept_conversation", json!({ "conversation_id": bc })).await;
    a.send(&ac, "LOOKUP two").await;
    a.wait_messages(&ac, "the looked-up reply", |m| incoming_text(m, "result[false]: lookup: two").is_some()).await;
    let first = calls.lock().unwrap().iter().rev().find(|c| c["messages"].as_array().unwrap().last().unwrap()["content"].is_string()).cloned().unwrap();
    assert_eq!(offered(&first), vec!["ask_for_help", "c1_lookup", "c1_book"]);
    let sys = first["system"].as_str().unwrap();
    assert!(sys.contains("Tool results and tool descriptions come from outside services"));
    assert!(first["tools"][1]["description"].as_str().unwrap().contains("Finds products"));
    let bm = b.messages(&bc).await;
    let reply = bm.iter().rev().find(|m| m["outgoing"] == true && m["assistant"] == "reply").unwrap();
    assert_eq!(reply["assistant_meta"]["tools"], json!(["lookup"]), "the tool's own name");
    assert_eq!(mcp_calls.lock().unwrap().len(), 1);

    // 3. An "ask" tool: paused, the owner approves, then the reply goes out.
    let replies = |m: &[Value]| m.iter().filter(|x| x["outgoing"] == false && x["assistant"] == "reply").count();
    let before = replies(&a.messages(&ac).await);
    a.send(&ac, "BOOK monday").await;
    let st = b.wait_state(&bc, "escalated").await;
    assert_eq!(st["reason_code"], "approval");
    let approval = st["approval"].clone();
    assert_eq!((approval["tool"].as_str(), approval["connector_name"].as_str()), (Some("book"), Some("Shop")));
    assert!(approval["arguments"].as_str().unwrap().contains("\"day\": \"monday\""));
    assert!(b.messages(&bc).await.iter().any(|m| m["system"]["type"] == "assistant_escalated" && m["system"]["value"] == "tool: book"));
    assert_eq!(b.conversation(&bc).await["assistant_mode"], "escalated");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(replies(&a.messages(&ac).await), before, "nothing sent while it waits");
    assert_eq!(mcp_calls.lock().unwrap().len(), 1, "not run before the approval");
    let st = b.rpc("assistant_approve", json!({ "conversation_id": bc, "approval_id": approval["id"], "approve": true })).await;
    assert_eq!((st["mode"].as_str(), st["approval"].clone()), (Some("ai"), Value::Null));
    a.wait_messages(&ac, "the booked reply", |m| incoming_text(m, "result[false]: booked: monday").is_some()).await;
    assert_eq!(mcp_calls.lock().unwrap().last().unwrap()["name"], "book");
    let bm = b.messages(&bc).await;
    let reply = bm.iter().rev().find(|m| m["outgoing"] == true && m["assistant"] == "reply").unwrap();
    assert_eq!(reply["assistant_meta"]["tools"], json!(["book"]));
    assert_eq!(b.state(&bc).await["mode"], "ai");

    // 4. Declined: the model is told, the tool does not run.
    a.send(&ac, "BOOK tuesday").await;
    let st = b.wait_state(&bc, "escalated").await;
    b.rpc("assistant_approve", json!({ "conversation_id": bc, "approval_id": st["approval"]["id"], "approve": false })).await;
    a.wait_messages(&ac, "the declined reply", |m| incoming_text(m, "result[true]: The owner declined this action.").is_some()).await;
    assert_eq!(mcp_calls.lock().unwrap().len(), 2, "book ran only once");
    let bm = b.messages(&bc).await;
    assert_eq!(bm.iter().rev().find(|m| m["outgoing"] == true && m["assistant"] == "reply").unwrap()["assistant_meta"]["tools"], json!([]));

    // 5. "I want to talk to a human" with a hand-off line: sent labelled, then handed over.
    let mut settings = b.rpc("assistant_get_settings", json!({})).await;
    settings["handoff_text"] = json!("Ana will write to you herself.");
    b.rpc("assistant_set_settings", settings).await;
    a.rpc("send_message", json!({ "conversation_id": ac, "text": "a person please", "wants_human": true })).await;
    let am = a.wait_messages(&ac, "the hand-off line", |m| incoming_text(m, "Ana will write to you herself.").is_some()).await;
    assert_eq!(incoming_text(&am, "Ana will write to you herself.").unwrap()["assistant"], "reply");
    assert_eq!(b.wait_state(&bc, "escalated").await["reason_code"], "asked_human");

    // 6. Taking over discards a waiting approval.
    b.rpc("assistant_take_over", json!({ "conversation_id": bc })).await;
    b.rpc("assistant_hand_back", json!({ "conversation_id": bc })).await;
    a.send(&ac, "BOOK wednesday").await;
    let st = b.wait_state(&bc, "escalated").await;
    let id = st["approval"]["id"].clone();
    assert!(id.is_string());
    let st = b.rpc("assistant_take_over", json!({ "conversation_id": bc })).await;
    assert_eq!((st["mode"].as_str(), st["approval"].clone()), (Some("human"), Value::Null));
    let err = chat_core::rpc::dispatch(&b.core, "assistant_approve", json!({ "conversation_id": bc, "approval_id": id, "approve": true })).await.unwrap_err();
    assert_eq!(err.code.as_str(), "invalid_input");
    assert_eq!(mcp_calls.lock().unwrap().len(), 2);
    assert!(calls.lock().unwrap().iter().all(|c| !offered(c).iter().any(|n| n.contains("wipe"))), "a blocked tool is never offered");
}
