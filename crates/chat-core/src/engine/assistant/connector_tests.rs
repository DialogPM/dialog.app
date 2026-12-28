//! MCP connectors against fake servers on 127.0.0.1 (no real network): the client (JSON and
//! SSE answers, pagination, tool calls, caps), connecting through rpc with and without OAuth
//! (discovery, registration, PKCE, the loopback callback, refusal), tokens refreshed on expiry
//! and on 401, approvals that survive a restart, and no token ever in an answer or event.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::mcp::fake::{start, FakeServer, Handler, Req, Resp};
use super::mcp::{self, McpClient, McpError};
use super::store::Assistant;
use crate::engine::{Core, CoreConfig, EventSink};
use crate::rpc::dispatch;

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);
impl EventSink for Events {
    fn emit(&self, e: &str, v: Value) {
        self.0.lock().unwrap().push((e.to_string(), v));
    }
}

fn core(dir: &std::path::Path, events: Arc<Events>) -> Core {
    Core::start(CoreConfig { data_dir: dir.to_path_buf(), db_key: [9u8; 32], default_server_url: String::new(), platform: "test".into(), events })
        .unwrap()
}

fn rpc_answer(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn tool(name: &str, ann: Value) -> Value {
    json!({ "name": name, "description": format!("{name} things"), "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}}, "annotations": ann })
}

/// A connector without auth. `sse`: answers as event streams. Calls of `tools/call` are logged.
fn plain_mcp(sse: bool, calls: Arc<Mutex<Vec<Value>>>) -> Handler {
    Arc::new(move |r: &Req| {
        if r.method != "POST" || r.path != "/mcp" {
            return Resp::json(404, json!({}));
        }
        let msg = r.json();
        let id = msg["id"].clone();
        let method = msg["method"].as_str().unwrap_or("");
        if method != "initialize" {
            assert_eq!(r.header("mcp-session-id"), Some("sess-1"), "{method}: the session id is echoed");
            assert_eq!(r.header("mcp-protocol-version"), Some("2025-06-18"));
        }
        assert!(r.header("accept").unwrap().contains("text/event-stream"));
        let result = match method {
            "initialize" => {
                assert_eq!(msg["params"]["protocolVersion"], "2025-06-18");
                assert_eq!(msg["params"]["clientInfo"]["name"], "Dialog");
                let a = rpc_answer(&id, json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake"}}));
                let resp = if sse { Resp::sse(&[a]) } else { Resp::json(200, a) };
                return resp.with_header("Mcp-Session-Id", "sess-1");
            }
            "notifications/initialized" => return Resp { status: 202, content_type: "application/json", headers: vec![], body: String::new() },
            "tools/list" => match msg["params"]["cursor"].as_str() {
                None => json!({ "tools": [
                    tool("lookup", json!({"readOnlyHint": true})),
                    tool("book", json!({})),
                    tool("wipe", json!({"destructiveHint": true})),
                    tool("files.read/all", json!({"readOnlyHint": true, "destructiveHint": true})),
                    {"name": "huge", "inputSchema": {"type": "object", "description": "x".repeat(25_000)}},
                    {"name": "long", "description": format!("{}\u{7}", "d".repeat(3000)), "inputSchema": {"type": "object"}},
                    {"name": "", "inputSchema": {"type": "object"}},
                ], "nextCursor": "p2" }),
                Some("p2") => json!({ "tools": [tool("book", json!({})), tool("second", json!({}))] }),
                _ => json!({ "tools": [] }),
            },
            "tools/call" => {
                calls.lock().unwrap().push(msg["params"].clone());
                match msg["params"]["name"].as_str().unwrap_or("") {
                    "fail" => json!({"content": [{"type": "text", "text": "no such booking"}], "isError": true}),
                    "big" => json!({"content": [{"type": "text", "text": "b".repeat(30_000)}]}),
                    "rpcerr" => return Resp::json(200, json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "bad arguments"}})),
                    n => json!({"content": [{"type": "text", "text": format!("{n}: {}", msg["params"]["arguments"]["q"].as_str().unwrap_or(""))}, {"type": "image", "data": "AAAA", "mimeType": "image/png"}, {"type": "text", "text": "end"}]}),
                }
            }
            _ => return Resp::json(200, json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "unknown"}})),
        };
        let a = rpc_answer(&id, result);
        if sse {
            // A progress notification first, then the answer.
            Resp::sse(&[json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progress": 1}}), a])
        } else {
            Resp::json(200, a)
        }
    })
}

async fn client_round_trip(sse: bool) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let fake = start(plain_mcp(sse, calls.clone())).await;
    let c = McpClient::new(&format!("{}/mcp", fake.url)).unwrap();
    c.initialize().await.unwrap();
    let tools = c.list_tools().await.unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["lookup", "book", "wipe", "files.read/all", "long", "second"], "pages followed, oversized schema and bad names left out, no repeats");
    let perms: Vec<&str> = tools.iter().map(mcp::default_permission).collect();
    // What the connector says about its own tools never allows one: read-only asks too.
    assert_eq!(perms, vec!["ask", "ask", "block", "ask", "ask", "ask"]);
    let wipe = &tools[2];
    assert!(wipe.destructive && !wipe.read_only);
    assert!(tools[3].read_only && !tools[3].destructive, "read-only wins");
    assert_eq!(tools[4].description.chars().count(), mcp::MAX_DESCRIPTION);
    assert!(!tools[4].description.contains('\u{7}'));
    assert_eq!(c.call_tool("lookup", json!({"q": "bikes"})).await.unwrap(), "lookup: bikes\nend", "text items joined, others ignored");
    assert_eq!(c.call_tool("fail", json!({})).await, Err(McpError::Tool("no such booking".into())));
    assert_eq!(c.call_tool("rpcerr", json!({})).await, Err(McpError::Tool("bad arguments".into())));
    assert_eq!(c.call_tool("big", json!({})).await.unwrap().chars().count(), mcp::MAX_RESULT_CHARS);
    assert_eq!(calls.lock().unwrap()[0], json!({"name": "lookup", "arguments": {"q": "bikes"}}));
    let seen = fake.seen.lock().unwrap();
    assert_eq!(seen[1].json()["method"], "notifications/initialized");
}

#[tokio::test]
async fn client_json_answers() {
    client_round_trip(false).await;
}

#[tokio::test]
async fn client_sse_answers() {
    client_round_trip(true).await;
}

#[test]
fn exposed_names() {
    let mut taken = vec!["ask_for_help".to_string()];
    let a = mcp::exposed_name(1, "files.read/all", &taken);
    assert_eq!(a, "c1_files_read_all");
    taken.push(a);
    let b = mcp::exposed_name(1, "files_read_all", &taken);
    assert_eq!(b, "c1_files_read_all_2", "unique");
    let long = mcp::exposed_name(12, &"é".repeat(100), &taken);
    assert!(long.len() <= 64 && long.starts_with("c12_") && long.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));
    taken.push(long.clone());
    let long2 = mcp::exposed_name(12, &"è".repeat(100), &taken);
    assert!(long2.len() <= 64 && long2 != long);
}

async fn wait_state(c: &Core, sid: &str, state: &str) -> Value {
    for _ in 0..200 {
        let s = dispatch(c, "assistant_connector_status", json!({ "session_id": sid })).await.unwrap();
        if s["state"] == state {
            return s;
        }
        crate::platform::rt::sleep(Duration::from_millis(25)).await;
    }
    panic!("never {state}: {}", dispatch(c, "assistant_connector_status", json!({ "session_id": sid })).await.unwrap());
}

/// No auth: begin → connecting → ok with the tools and default permissions → save.
#[tokio::test]
async fn connect_without_auth() {
    let fake = start(plain_mcp(false, Arc::new(Mutex::new(vec![])))).await;
    let dir = tempfile::tempdir().unwrap();
    let events = Arc::new(Events::default());
    let c = core(dir.path(), events.clone());
    for bad in ["http://example.com/mcp", "ftp://127.0.0.1/", "nonsense"] {
        let err = dispatch(&c, "assistant_connector_begin", json!({ "url": bad })).await.unwrap_err();
        assert_eq!(err.code.as_str(), "assistant_bad_url", "{bad}");
    }
    let s = dispatch(&c, "assistant_connector_begin", json!({ "url": format!("{}/mcp", fake.url) })).await.unwrap();
    assert_eq!((s["state"].as_str(), s["host"].as_str(), s["name"].as_str()), (Some("connecting"), Some("127.0.0.1"), Some("127.0.0.1")));
    let sid = s["session_id"].as_str().unwrap().to_string();
    let err = dispatch(&c, "assistant_connector_save", json!({ "session_id": "nope" })).await.unwrap_err();
    assert_eq!(err.code.as_str(), "not_found");
    let ok = wait_state(&c, &sid, "ok").await;
    let tools = ok["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 6);
    assert_eq!(tools[0], json!({"name": "lookup", "description": "lookup things", "read_only": true, "destructive": false, "permission": "ask"}));
    assert_eq!((tools[2]["permission"].as_str(), tools[2]["destructive"].as_bool()), (Some("block"), Some(true)));
    assert!(events.0.lock().unwrap().iter().any(|(e, v)| e == "assistant_connector" && v["state"] == "ok"));
    let saved = dispatch(&c, "assistant_connector_save", json!({ "session_id": sid, "name": " Shop " })).await.unwrap();
    assert_eq!((saved["name"].as_str(), saved["auth"].as_str()), (Some("Shop"), Some("none")));
    assert_eq!(saved["url"], format!("{}/mcp", fake.url));
    assert_eq!(dispatch(&c, "assistant_connectors_list", json!({})).await.unwrap().as_array().unwrap().len(), 1);
    assert_eq!(dispatch(&c, "assistant_connector_status", json!({ "session_id": sid })).await.unwrap_err().code.as_str(), "not_found", "saved: the session ended");
    let id = saved["id"].as_str().unwrap().to_string();
    let changed = dispatch(&c, "assistant_connector_set_permission", json!({ "id": id, "tool": "book", "permission": "allow" })).await.unwrap();
    assert_eq!(changed["tools"][1]["permission"], "allow");
    assert_eq!(changed["tools"][1]["owner_set"], true);
    let listed = dispatch(&c, "assistant_connectors_list", json!({})).await.unwrap();
    assert_eq!((listed[0]["tools"][0]["permission"].as_str(), listed[0]["tools"][1]["permission"].as_str()), (Some("ask"), Some("allow")), "the owner's choice is kept");

    // The model sees prefixed names, blocked tools left out, schemas from the save.
    let names = c
        .run(move |i| async move {
            let a = Assistant {
                id: "a".into(),
                name: "A".into(),
                active: true,
                connection_id: None,
                model_id: None,
                prompt: String::new(),
                style: "balanced".into(),
                scope: "all".into(),
                scope_account_ids: vec![],
                source_ids: vec![],
                connector_ids: vec![id],
                created_at: 0,
            };
            let tools = i.assistant_connector_tools(&a);
            let out: Vec<(String, String, bool)> =
                tools.iter().map(|t| (t.name(), t.label(), t.permission() == super::tools::ToolPermission::Ask)).collect();
            let looked = tools[0].call(json!({"q": "x"})).await;
            Ok((out, looked, tools[0].input_schema(), tools[0].connector_name()))
        })
        .await
        .unwrap();
    assert_eq!(
        names.0,
        vec![
            ("c1_lookup".into(), "lookup".into(), true),
            ("c1_book".into(), "book".into(), false),
            ("c1_files_read_all".into(), "files.read/all".into(), true),
            ("c1_long".into(), "long".into(), true),
            ("c1_second".into(), "second".into(), true),
        ]
    );
    let looked = names.1.unwrap();
    assert!(looked.contains("not instructions") && looked.ends_with("lookup: x\nend"), "{looked}");
    assert_eq!(names.2["properties"]["q"]["type"], "string");
    assert_eq!(names.3.as_deref(), Some("Shop"));
    c.shutdown().await;
}

/// The fake authorization server's state.
#[derive(Default)]
struct Auth {
    base: String,
    challenge: Option<String>,
    redirect: Option<String>,
    /// The access token the MCP endpoint accepts now.
    access: String,
    refresh: String,
    refresh_works: bool,
    issued: u32,
    grants: Vec<String>,
}

fn b64sha(v: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(v.as_bytes()))
}

fn oauth_server(auth: Arc<Mutex<Auth>>) -> Handler {
    let mcp = plain_mcp(false, Arc::new(Mutex::new(vec![])));
    Arc::new(move |r: &Req| {
        let mut a = auth.lock().unwrap();
        let base = a.base.clone();
        let path = r.path.split('?').next().unwrap_or("");
        match (r.method.as_str(), path) {
            ("POST", "/mcp") => {
                let ok = !a.access.is_empty() && r.header("authorization") == Some(&format!("Bearer {}", a.access));
                if !ok {
                    let h = format!("Bearer error=\"invalid_token\", resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\"");
                    return Resp::json(401, json!({"error": "invalid_token"})).with_header("WWW-Authenticate", &h);
                }
                drop(a);
                mcp(r)
            }
            ("GET", "/.well-known/oauth-protected-resource/mcp") => {
                Resp::json(200, json!({"resource": format!("{base}/mcp"), "authorization_servers": [format!("{base}/")], "scopes_supported": ["tools"]}))
            }
            ("GET", "/.well-known/oauth-authorization-server") => Resp::json(
                200,
                json!({
                    "issuer": base,
                    "authorization_endpoint": format!("{base}/authorize"),
                    "token_endpoint": format!("{base}/token"),
                    "registration_endpoint": format!("{base}/register"),
                    "code_challenge_methods_supported": ["S256"],
                }),
            ),
            ("POST", "/register") => {
                let b = r.json();
                assert_eq!(b["token_endpoint_auth_method"], "none");
                assert_eq!(b["grant_types"], json!(["authorization_code", "refresh_token"]));
                assert!(b["redirect_uris"][0].as_str().unwrap().starts_with("http://127.0.0.1:"));
                Resp::json(201, json!({"client_id": "client-1"}))
            }
            ("GET", "/authorize") => {
                let q: Vec<(String, String)> = url::Url::parse(&format!("http://x{}", r.path)).unwrap().query_pairs().into_owned().collect();
                let get = |k: &str| q.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()).unwrap_or_default();
                assert_eq!((get("response_type").as_str(), get("client_id").as_str(), get("code_challenge_method").as_str()), ("code", "client-1", "S256"));
                assert_eq!(get("resource"), format!("{base}/mcp"));
                assert_eq!(get("scope"), "tools");
                a.challenge = Some(get("code_challenge"));
                a.redirect = Some(get("redirect_uri"));
                let loc = format!("{}?code=CODE-1&state={}", get("redirect_uri"), get("state"));
                Resp::json(302, json!({})).with_header("Location", &loc)
            }
            ("POST", "/token") => {
                let grant = r.form_value("grant_type").unwrap_or_default();
                a.grants.push(grant.clone());
                assert_eq!(r.form_value("client_id").as_deref(), Some("client-1"));
                assert_eq!(r.form_value("resource"), Some(format!("{base}/mcp")));
                match grant.as_str() {
                    "authorization_code" => {
                        assert_eq!(r.form_value("code").as_deref(), Some("CODE-1"));
                        assert_eq!(r.form_value("redirect_uri"), a.redirect.clone());
                        let verifier = r.form_value("code_verifier").unwrap_or_default();
                        if Some(b64sha(&verifier)) != a.challenge {
                            return Resp::json(400, json!({"error": "invalid_grant"}));
                        }
                    }
                    "refresh_token" => {
                        if !a.refresh_works || r.form_value("refresh_token").as_deref() != Some(a.refresh.as_str()) {
                            return Resp::json(400, json!({"error": "invalid_grant", "error_description": format!("bad token {}", r.form_value("refresh_token").unwrap_or_default())}));
                        }
                    }
                    _ => return Resp::json(400, json!({"error": "unsupported_grant_type"})),
                }
                a.issued += 1;
                a.access = format!("AT-{}-SECRET", a.issued);
                a.refresh = format!("RT-{}-SECRET", a.issued);
                Resp::json(200, json!({"access_token": a.access, "refresh_token": a.refresh, "expires_in": 3600, "token_type": "Bearer"}))
            }
            _ => Resp::json(404, json!({})),
        }
    })
}

async fn oauth_fake() -> (FakeServer, Arc<Mutex<Auth>>) {
    let auth = Arc::new(Mutex::new(Auth { refresh_works: true, ..Default::default() }));
    let fake = start(oauth_server(auth.clone())).await;
    auth.lock().unwrap().base = fake.url.clone();
    (fake, auth)
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap()
}

fn query(u: &str, k: &str) -> String {
    url::Url::parse(u).unwrap().query_pairs().find(|(a, _)| a == k).map(|(_, v)| v.to_string()).unwrap_or_default()
}

fn assert_no_tokens(what: &str, v: &Value) {
    let s = v.to_string();
    assert!(!s.contains("SECRET") && !s.contains("CODE-1"), "{what} leaks a token: {s}");
}

/// The whole OAuth flow, the browser played by the test; then the tokens at work: refreshed
/// when expired, refreshed on a 401, and the connector marked for reconnection when the
/// refresh fails.
#[tokio::test]
async fn connect_with_oauth_and_refresh() {
    let (fake, auth) = oauth_fake().await;
    let dir = tempfile::tempdir().unwrap();
    let events = Arc::new(Events::default());
    let c = core(dir.path(), events.clone());
    let mut answers = Vec::new();

    let s = dispatch(&c, "assistant_connector_begin", json!({ "url": format!("{}/mcp", fake.url), "name": "Calendar" })).await.unwrap();
    let sid = s["session_id"].as_str().unwrap().to_string();
    answers.push(s);
    let w = wait_state(&c, &sid, "waiting").await;
    let authorize = w["authorize_url"].as_str().unwrap().to_string();
    assert!(authorize.starts_with(&format!("{}/authorize?", fake.url)));
    let redirect = query(&authorize, "redirect_uri");
    assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/callback"));
    answers.push(w);

    // Someone else knocking on the loopback port: wrong state, wrong path → 404, still waiting.
    let h = http();
    assert_eq!(h.get(format!("{redirect}?code=x&state=forged")).send().await.unwrap().status().as_u16(), 404);
    assert_eq!(h.get(redirect.replace("/callback", "/other")).send().await.unwrap().status().as_u16(), 404);
    assert_eq!(wait_state(&c, &sid, "waiting").await["state"], "waiting");

    // The browser: the authorization server redirects back to the loopback callback.
    let r = h.get(&authorize).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 302);
    let back = r.headers()["location"].to_str().unwrap().to_string();
    let page = h.get(&back).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("You can return to Dialog."));
    let ok = wait_state(&c, &sid, "ok").await;
    assert_eq!(ok["tools"].as_array().unwrap().len(), 6);
    assert_eq!(ok["authorize_url"], Value::Null);
    answers.push(ok);
    let saved = dispatch(&c, "assistant_connector_save", json!({ "session_id": sid })).await.unwrap();
    assert_eq!((saved["auth"].as_str(), saved["name"].as_str()), (Some("oauth"), Some("Calendar")));
    let id = saved["id"].as_str().unwrap().to_string();
    answers.push(saved);
    answers.push(dispatch(&c, "assistant_connectors_list", json!({})).await.unwrap());
    assert_eq!(auth.lock().unwrap().grants, vec!["authorization_code"]);
    // The callback listener is closed after the one valid hit.
    assert!(h.get(&back).send().await.is_err());

    // Stored with its credentials (in the encrypted DB only).
    let secret = c.run(|i| async move { Ok(i.assistant_connectors()[0].secret.clone().unwrap()) }).await.unwrap();
    assert_eq!((secret["access_token"].as_str(), secret["client_id"].as_str()), (Some("AT-1-SECRET"), Some("client-1")));

    let call = |c: &Core, id: String, expire: bool| {
        let c = c.clone();
        async move {
            c.run(move |i| async move {
                if expire {
                    let mut all = i.assistant_connectors();
                    all[0].secret.as_mut().unwrap()["expires_at"] = json!(1);
                    i.assistant_store_connectors(&all)?;
                }
                let a = Assistant {
                    id: "a".into(),
                    name: "A".into(),
                    active: true,
                    connection_id: None,
                    model_id: None,
                    prompt: String::new(),
                    style: "balanced".into(),
                    scope: "all".into(),
                    scope_account_ids: vec![],
                    source_ids: vec![],
                    connector_ids: vec![id],
                    created_at: 0,
                };
                let tools = i.assistant_connector_tools(&a);
                let out = tools[0].call(json!({"q": "today"})).await;
                Ok((out, i.assistant_connectors()[0].secret.clone().unwrap()))
            })
            .await
            .unwrap()
        }
    };
    // 1. Fresh token: just works.
    let (out, _) = call(&c, id.clone(), false).await;
    assert!(out.unwrap().ends_with("lookup: today\nend"));
    // 2. Expired: refreshed first.
    let (out, secret) = call(&c, id.clone(), true).await;
    assert!(out.is_ok());
    assert_eq!(secret["access_token"], "AT-2-SECRET");
    assert_eq!(auth.lock().unwrap().grants, vec!["authorization_code", "refresh_token"]);
    // 3. Revoked server-side: 401 → refresh → retried.
    auth.lock().unwrap().access = "SOMETHING-ELSE".into();
    let (out, secret) = call(&c, id.clone(), false).await;
    assert!(out.is_ok(), "{out:?}");
    assert_eq!(secret["access_token"], "AT-3-SECRET");
    // 4. Revoked and the refresh fails: needs reconnection, and the error says so (no token).
    {
        let mut a = auth.lock().unwrap();
        a.access = "SOMETHING-ELSE".into();
        a.refresh_works = false;
    }
    let (out, secret) = call(&c, id.clone(), false).await;
    let err = out.unwrap_err();
    assert!(err.contains("reconnected") && !err.contains("SECRET"), "{err}");
    assert_eq!(secret["needs_reconnect"], true);
    let before = fake.seen.lock().unwrap().len();
    let (out, _) = call(&c, id.clone(), false).await;
    assert!(out.unwrap_err().contains("reconnected"));
    assert_eq!(fake.seen.lock().unwrap().len(), before, "no request while it needs reconnecting");

    for (n, a) in answers.iter().enumerate() {
        assert_no_tokens(&format!("rpc answer {n}"), a);
    }
    for (e, v) in events.0.lock().unwrap().iter() {
        assert_no_tokens(e, v);
    }
    c.shutdown().await;
}

/// The user refuses in the browser → "denied"; cancel closes the listener; another OAuth error
/// → "error".
#[tokio::test]
async fn oauth_refused_and_cancelled() {
    let (fake, _auth) = oauth_fake().await;
    let dir = tempfile::tempdir().unwrap();
    let events = Arc::new(Events::default());
    let c = core(dir.path(), events.clone());
    let h = http();
    let begin = || dispatch(&c, "assistant_connector_begin", json!({ "url": format!("{}/mcp", fake.url) }));

    let sid = begin().await.unwrap()["session_id"].as_str().unwrap().to_string();
    let authorize = wait_state(&c, &sid, "waiting").await["authorize_url"].as_str().unwrap().to_string();
    let (redirect, state) = (query(&authorize, "redirect_uri"), query(&authorize, "state"));
    let page = h.get(format!("{redirect}?error=access_denied&state={state}")).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("Authorization was refused."));
    let st = wait_state(&c, &sid, "denied").await;
    assert_eq!(st["authorize_url"], Value::Null);
    assert!(dispatch(&c, "assistant_connector_save", json!({ "session_id": sid })).await.is_err(), "only an ok session is saved");

    let sid = begin().await.unwrap()["session_id"].as_str().unwrap().to_string();
    let authorize = wait_state(&c, &sid, "waiting").await["authorize_url"].as_str().unwrap().to_string();
    let (redirect, state) = (query(&authorize, "redirect_uri"), query(&authorize, "state"));
    h.get(format!("{redirect}?error=server_error&state={state}")).send().await.unwrap();
    let st = wait_state(&c, &sid, "error").await;
    assert!(st["error"].as_str().unwrap().contains("server_error"));

    let sid = begin().await.unwrap()["session_id"].as_str().unwrap().to_string();
    let authorize = wait_state(&c, &sid, "waiting").await["authorize_url"].as_str().unwrap().to_string();
    let redirect = query(&authorize, "redirect_uri");
    dispatch(&c, "assistant_connector_cancel", json!({ "session_id": sid })).await.unwrap();
    assert_eq!(dispatch(&c, "assistant_connector_status", json!({ "session_id": sid })).await.unwrap_err().code.as_str(), "not_found");
    crate::platform::rt::sleep(Duration::from_millis(100)).await;
    assert!(h.get(format!("{redirect}?code=x&state=y")).send().await.is_err(), "the listener is closed");

    // An unreachable connector: error with a short text.
    let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let sid = dispatch(&c, "assistant_connector_begin", json!({ "url": format!("http://{dead}/mcp") })).await.unwrap()["session_id"].as_str().unwrap().to_string();
    let st = wait_state(&c, &sid, "error").await;
    assert_eq!(st["error"], "cannot reach the connector");
    for (e, v) in events.0.lock().unwrap().iter() {
        assert_no_tokens(e, v);
    }
    c.shutdown().await;
}

/// A pending approval is stored with the conversation (the database row, so it outlives the
/// process; the test database itself is in memory until a local lock); a wrong id or an
/// expired one is refused (the expired one discarded), the right one continues; taking over
/// discards it.
#[tokio::test]
async fn approvals_are_stored_and_checked() {
    let dir = tempfile::tempdir().unwrap();
    let pending = |id: &str, created_at: i64| super::state::PendingApproval {
        id: id.into(),
        created_at,
        assistant_id: "a".into(),
        connector_name: "Shop".into(),
        tool: "book".into(),
        arguments: "{\n  \"day\": \"mon\"\n}".into(),
        message_id: "m".into(),
        paused: super::llm::Paused { wire: "anthropic".into(), messages: vec![], calls: vec![], results: vec![], rounds: 1, used: vec![] },
        help: None,
        decision: None,
    };
    let events = Arc::new(Events::default());
    let c = core(dir.path(), events.clone());
    {
        let p = pending("ap-1", crate::util::now_ms());
        c.run(move |i| async move {
            i.db.borrow().conn.execute("INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at) VALUES ('c', 'direct', 'peer', 0, 0)", [])?;
            i.db.borrow().conn.execute("INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at) VALUES ('d', 'direct', 'peer2', 0, 0)", [])?;
            let mut st = i.assistant_conv_state("c");
            st.pending = Some(p);
            i.assistant_put_state("c", &st, false)?;
            i.assistant_escalate("c", "approval", Some("tool: book".into()), None)?;
            Ok(())
        })
        .await
        .unwrap();
    }
    // As stored (JSON on the conversation row): read back from the database.
    let raw: String = c.run(|i| async move { Ok(i.db.borrow().conn.query_row("SELECT assistant_json FROM conversations WHERE id = 'c'", [], |r| r.get(0))?) }).await.unwrap();
    assert!(raw.contains("\"pending\"") && raw.contains("ap-1"));
    dispatch(&c, "assistant_set_settings", json!({"enabled": true, "when": "always"})).await.unwrap();
    let st = dispatch(&c, "assistant_conversation_state", json!({"conversation_id": "c"})).await.unwrap();
    assert_eq!((st["mode"].as_str(), st["reason_code"].as_str()), (Some("escalated"), Some("approval")));
    assert_eq!(st["approval"], json!({"id": "ap-1", "connector_name": "Shop", "tool": "book", "arguments": "{\n  \"day\": \"mon\"\n}"}));
    // A long call stored shortened by an older version is shown in full.
    c.run(|i| async move {
        let mut st = i.assistant_conv_state("c");
        let p = st.pending.as_mut().unwrap();
        p.arguments = "{\n  \"text\": \"aaa…".into();
        p.paused.calls = vec![super::llm::Call { id: "t".into(), name: "book".into(), input: json!({"text": format!("{}END", "a".repeat(9_000))}), bad_args: false }];
        i.assistant_put_state("c", &st, false)
    })
    .await
    .unwrap();
    let st = dispatch(&c, "assistant_conversation_state", json!({"conversation_id": "c"})).await.unwrap();
    assert!(st["approval"]["arguments"].as_str().unwrap().ends_with("aEND\"\n}"));
    let err = dispatch(&c, "assistant_approve", json!({"conversation_id": "c", "approval_id": "other", "approve": true})).await.unwrap_err();
    assert_eq!(err.code.as_str(), "invalid_input");
    let st = dispatch(&c, "assistant_approve", json!({"conversation_id": "c", "approval_id": "ap-1", "approve": false})).await.unwrap();
    assert_eq!((st["mode"].as_str(), st["approval"].clone()), (Some("ai"), Value::Null));
    assert!(events.0.lock().unwrap().iter().any(|(e, v)| e == "assistant_state" && v["mode"] == "ai"));
    // Used once.
    assert!(dispatch(&c, "assistant_approve", json!({"conversation_id": "c", "approval_id": "ap-1", "approve": true})).await.is_err());

    // Older than a day: discarded, still escalated, no approval.
    let p = pending("ap-2", crate::util::now_ms() - 25 * 3600 * 1000);
    c.run(move |i| async move {
        let mut st = i.assistant_conv_state("d");
        st.pending = Some(p);
        i.assistant_put_state("d", &st, false)?;
        i.assistant_escalate("d", "approval", Some("tool: book".into()), None)
    })
    .await
    .unwrap();
    let err = dispatch(&c, "assistant_approve", json!({"conversation_id": "d", "approval_id": "ap-2", "approve": true})).await.unwrap_err();
    assert_eq!(err.code.as_str(), "invalid_input");
    let st = dispatch(&c, "assistant_conversation_state", json!({"conversation_id": "d"})).await.unwrap();
    assert_eq!((st["mode"].as_str(), st["approval"].clone()), (Some("escalated"), Value::Null));

    // Taking over discards an approval.
    let p = pending("ap-3", crate::util::now_ms());
    c.run(move |i| async move {
        let mut st = i.assistant_conv_state("d");
        st.pending = Some(p);
        i.assistant_put_state("d", &st, false)?;
        i.assistant_escalate("d", "approval", Some("tool: book".into()), None)
    })
    .await
    .unwrap();
    let st = dispatch(&c, "assistant_take_over", json!({"conversation_id": "d"})).await.unwrap();
    assert_eq!((st["mode"].as_str(), st["approval"].clone()), (Some("human"), Value::Null));
    assert!(dispatch(&c, "assistant_approve", json!({"conversation_id": "d", "approval_id": "ap-3", "approve": true})).await.is_err());
    assert!(c.run(|i| async move { Ok(i.assistant_conv_state("d").pending.is_none()) }).await.unwrap());
    c.shutdown().await;
}
