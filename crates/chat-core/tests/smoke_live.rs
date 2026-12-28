//! A gentle check of the basics against a live server, run by hand right after a server
//! update:
//!
//! `DIALOG_SMOKE_SERVER=https://… cargo test --locked -p chat-core --test smoke_live -- --nocapture`
//!
//! It registers exactly two accounts (solving the registration proof of work like any app),
//! exchanges a few messages between them and deletes both again, also when a step fails.
//! It needs nothing but the public API: no server log, no SQL, no admin API, no test hooks,
//! and it works with the rate limits on.
//!
//! Without `DIALOG_SMOKE_SERVER` it does nothing. `CHATAPP_E2E_SERVER` (the ordinary test
//! stack) is read only together with `DIALOG_SMOKE_SERVER_FROM_E2E=1`, to try this file out:
//! `DIALOG_SMOKE_SERVER_FROM_E2E=1 scripts/test-e2e.sh --test smoke_live`

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use rand::Rng;
use serde_json::{json, Value};

type Step<T = ()> = Result<T, String>;

/// A step that waits for the other side: generous, a live server may be busy.
const WAIT_SECS: u64 = 90;
/// Registration includes the proof of work and the password derivation.
const REGISTER_SECS: u64 = 600;

fn target() -> Option<String> {
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    set("DIALOG_SMOKE_SERVER").or_else(|| {
        (std::env::var("DIALOG_SMOKE_SERVER_FROM_E2E").as_deref() == Ok("1")).then(|| set("CHATAPP_E2E_SERVER")).flatten()
    })
}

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
    dir: tempfile::TempDir,
    /// Random, kept in memory only, never printed.
    password: String,
    registered: bool,
}

impl Client {
    fn new(name: &'static str, url: &str) -> Step<Self> {
        let dir = tempfile::tempdir().map_err(|e| format!("{name}: data directory: {e}"))?;
        let events = Arc::new(Events::default());
        let mut rng = rand::rng();
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: rng.random(),
            default_server_url: url.to_string(),
            platform: "cli".into(),
            events: events.clone(),
        })
        .map_err(|e| format!("{name}: start: {e}"))?;
        // 32 random letters and digits, plus one character of each class the core asks for.
        let random: String = (0..32).map(|_| rng.sample(rand::distr::Alphanumeric) as char).collect();
        Ok(Self { name, core, events, dir, password: format!("{random}-aZ7"), registered: false })
    }

    /// Runs a core call with a time limit; the error names the step.
    async fn call<R, F, Fut>(&self, what: &str, secs: u64, f: F) -> Step<R>
    where
        R: Send + 'static,
        F: FnOnce(std::rc::Rc<chat_core::engine::Inner>) -> Fut + Send + 'static,
        Fut: Future<Output = chat_core::error::Result<R>> + 'static,
    {
        match tokio::time::timeout(Duration::from_secs(secs), self.core.run(f)).await {
            Ok(r) => r.map_err(|e| format!("{}: {what}: {e}", self.name)),
            Err(_) => Err(format!("{}: {what}: no answer in {secs} s", self.name)),
        }
    }

    async fn wait_event(&self, what: &str, pred: impl Fn(&str, &Value) -> bool) -> Step<Value> {
        for _ in 0..WAIT_SECS * 10 {
            if let Some((_, v)) = self.events.0.lock().unwrap().iter().find(|(n, v)| pred(n, v)) {
                return Ok(v.clone());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(format!("{}: timed out waiting for {what}", self.name))
    }

    async fn wait_message(&self, text: &str) -> Step<Value> {
        let v = self.wait_event(&format!("the message '{text}'"), |n, v| n == "message" && v["message"]["text"] == text).await?;
        Ok(v["message"].clone())
    }

    async fn wait_status(&self, id: &str, status: &str) -> Step {
        self.wait_event(&format!("the status '{status}'"), |n, v| n == "message" && v["message"]["id"] == id && v["message"]["status"] == status)
            .await
            .map(|_| ())
    }

    async fn register(&mut self, url: &str) -> Step<AccountInfo> {
        let (u, p) = (url.to_string(), self.password.clone());
        let r = self.call("register", REGISTER_SECS, move |i| async move { i.register(&u, &p, "smoke check").await }).await?;
        self.registered = true;
        self.wait_event("the connection", |n, v| n == "connection" && v == "online").await?;
        Ok(r.account)
    }

    async fn send(&self, conv: &str, text: &str, attachment: Option<&[u8]>) -> Step<Message> {
        use base64::Engine;
        let mut req = json!({ "conversation_id": conv, "text": text });
        if let Some(data) = attachment {
            let data = base64::engine::general_purpose::STANDARD.encode(data);
            req["attachments"] = json!([{ "data_base64": data, "file_name": "smoke.bin", "mime": "application/octet-stream", "kind": "file" }]);
        }
        let req: SendMessageRequest = serde_json::from_value(req).map_err(|e| e.to_string())?;
        self.call(&format!("send '{text}'"), WAIT_SECS, move |i| async move { i.send_message(req).await }).await
    }

    async fn call_signal(&self, to: &str, call_id: &str, kind: &str, data: Value) -> Step {
        let req: chat_core::engine::CallSignalRequest =
            serde_json::from_value(json!({ "account_id": to, "call_id": call_id, "kind": kind, "data": data })).map_err(|e| e.to_string())?;
        self.call(&format!("call signal '{kind}'"), WAIT_SECS, move |i| async move { i.call_signal(req).await }).await
    }

    /// Deletes the account on the server (when one was created) and the local data.
    /// `Ok(true)`: the server confirmed the deletion.
    async fn remove(self) -> Step<bool> {
        let mut deleted = Ok(false);
        if self.registered {
            let p = self.password.clone();
            deleted = self.call("delete the account", WAIT_SECS, move |i| async move { i.delete_account(&p).await }).await.map(|_| true);
        }
        self.core.shutdown().await;
        let path = self.dir.path().to_path_buf();
        self.dir.close().map_err(|e| format!("{}: remove {}: {e}", self.name, path.display()))?;
        deleted
    }
}

/// The smallest audio offer the core accepts.
fn offer_sdp() -> String {
    "v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\nc=IN IP4 0.0.0.0\r\n\
     a=fingerprint:sha-256 4A:AD:B9:B1:3F:82:18:3B:54:02:12:DF:3E:5D:49:6B:19:E5:7C:AB:3D:B4:0A:3E:4E:A9:66:9F:12:E5:8A:01\r\n\
     a=setup:actpass\r\na=mid:0\r\na=rtpmap:111 opus/48000/2\r\n"
        .to_string()
}

async fn server_info(url: &str) -> Step<Value> {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
    let res = http.get(format!("{}/v1/info", url.trim_end_matches('/'))).send().await.map_err(|e| format!("/v1/info: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("/v1/info: HTTP {}", res.status()));
    }
    res.json().await.map_err(|e| format!("/v1/info: {e}"))
}

async fn steps(url: &str, a: &mut Client, b: &mut Client) -> Step {
    // --- the server's public description -------------------------------------------------
    let info = server_info(url).await?;
    let open = info["registration_enabled"] == true;
    println!(
        "ok: /v1/info: version {}, sfu_enabled {}, calls_relay_strangers {}, registration open {open}",
        info["version"], info["sfu_enabled"], info["calls_relay_strangers"]
    );
    if !open {
        return Err("registration is closed on this server: nothing else can be checked".into());
    }

    // --- two accounts --------------------------------------------------------------------
    let a_acc = a.register(url).await?;
    let b_acc = b.register(url).await?;
    println!("ok: two accounts registered and online");

    // --- 1:1 text, both ways, with receipts ----------------------------------------------
    let number = b_acc.number.clone();
    let contact = a.call("find B by account number", WAIT_SECS, move |i| async move { i.add_contact_by_number(&number, None).await }).await?;
    if contact.account_id != b_acc.account_id {
        return Err("the account number of B led to another account".into());
    }
    let id = contact.account_id.clone();
    let a_conv = a.call("open the conversation", WAIT_SECS, move |i| async move { i.open_direct_conversation(&id).await }).await?.id;
    let hello = a.send(&a_conv, "smoke: hello", None).await?;
    let got = b.wait_message("smoke: hello").await?;
    let b_conv = got["conversation_id"].as_str().unwrap_or_default().to_string();
    println!("ok: A found B by account number, B received A's text");
    // B answers the message request, as a person would before replying.
    let c = b_conv.clone();
    b.call("accept the conversation", WAIT_SECS, move |i| async move { i.accept_conversation(&c).await }).await?;
    b.send(&b_conv, "smoke: reply", None).await?;
    a.wait_message("smoke: reply").await?;
    println!("ok: A received B's reply");
    a.wait_status(&hello.id, "delivered").await?;
    let c = b_conv.clone();
    b.call("mark as read", WAIT_SECS, move |i| async move { i.mark_read(&c) }).await?;
    a.wait_status(&hello.id, "read").await?;
    println!("ok: delivery and read receipts arrived for A's text");

    // --- a small attachment --------------------------------------------------------------
    let mut bytes = vec![0u8; 6000];
    rand::rng().fill(&mut bytes[..]);
    b.send(&b_conv, "smoke: file", Some(&bytes)).await?;
    let file = a.wait_message("smoke: file").await?;
    let (mid, aid) = (file["id"].as_str().unwrap_or_default().to_string(), file["attachments"][0]["id"].as_str().unwrap_or_default().to_string());
    // Starts the download unless the core already did so by itself.
    let (m, at) = (mid.clone(), aid);
    a.call("download the attachment", WAIT_SECS, move |i| async move { i.download_attachment(&m, &at).await }).await?;
    let done = a
        .wait_event("the downloaded attachment", |n, v| n == "message" && v["message"]["id"] == mid.as_str() && v["message"]["attachments"][0]["download_state"] == "done")
        .await?;
    let path = done["message"]["attachments"][0]["local_path"].as_str().unwrap_or_default().to_string();
    let back = a.call("read the attachment", WAIT_SECS, move |i| async move { i.read_media_file(std::path::Path::new(&path)).await }).await?;
    if back != bytes {
        return Err(format!("the attachment came back different ({} bytes instead of {})", back.len(), bytes.len()));
    }
    println!("ok: attachment of {} bytes uploaded by B, downloaded by A, same bytes", bytes.len());

    // --- calls: ICE servers and the signalling of a 1:1 call --------------------------------
    let ice = a.call("ICE servers", WAIT_SECS, |i| async move { i.get_ice_servers().await }).await?;
    let servers = ice["ice_servers"].as_array().ok_or("ICE servers: no list in the answer")?;
    let urls: Vec<&str> = servers.iter().flat_map(|s| s["urls"].as_array().into_iter().flatten()).filter_map(|u| u.as_str()).collect();
    let schemes: BTreeSet<&str> = urls.iter().map(|u| u.split(':').next().unwrap_or_default()).collect();
    println!("ok: ICE servers: {} URLs, schemes: {}", urls.len(), if schemes.is_empty() { "none".to_string() } else { schemes.into_iter().collect::<Vec<_>>().join("/") });

    let call_id = format!("smoke-{:016x}", rand::rng().random::<u64>());
    a.call_signal(&b_acc.account_id, &call_id, "offer", json!({ "sdp": offer_sdp() })).await?;
    let offer = b.wait_event("the incoming call", |n, v| n == "call_signal" && v["call_id"] == call_id.as_str() && v["kind"] == "offer").await?;
    if offer["account_id"] != a_acc.account_id.as_str() {
        return Err(format!("the incoming call does not name A as the caller: {}", offer["account_id"]));
    }
    a.call_signal(&b_acc.account_id, &call_id, "hangup", json!({ "reason": "cancelled" })).await?;
    b.wait_event("the end of the call", |n, v| n == "call_signal" && v["call_id"] == call_id.as_str() && v["kind"] == "hangup").await?;
    println!("ok: B got A's call offer, then its end");

    // --- a group of the two ---------------------------------------------------------------
    let req: CreateGroupRequest =
        serde_json::from_value(json!({ "name": "smoke check", "member_account_ids": [b_acc.account_id] })).map_err(|e| e.to_string())?;
    let group = a.call("create the group", WAIT_SECS, move |i| async move { i.create_group(req).await }).await?;
    a.send(&group.id, "smoke: group", None).await?;
    let got = b.wait_message("smoke: group").await?;
    if got["conversation_id"] == b_conv.as_str() {
        return Err("the group message arrived in the direct conversation".into());
    }
    println!("ok: group of the two created, B received A's message in it");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn after_a_release() {
    let Some(url) = target() else {
        println!("smoke_live: DIALOG_SMOKE_SERVER is not set, nothing checked");
        return;
    };
    println!("smoke check of {url}");
    let mut clients = Vec::new();
    let mut failure = None;
    for name in ["A", "B"] {
        match Client::new(name, &url) {
            Ok(c) => clients.push(c),
            Err(e) => failure = failure.or(Some(e)),
        }
    }
    if let [a, b] = &mut clients[..] {
        // A panic inside a step must not skip the cleanup either.
        let run = std::panic::AssertUnwindSafe(steps(&url, a, b));
        failure = match futures_util::FutureExt::catch_unwind(run).await {
            Ok(r) => r.err(),
            Err(_) => Some("a step panicked (see above)".into()),
        };
    }

    // --- cleanup, whatever happened above ----------------------------------------------------
    let registered = clients.iter().filter(|c| c.registered).count();
    let mut deleted = 0;
    for c in clients {
        match c.remove().await {
            Ok(confirmed) => deleted += confirmed as usize,
            Err(e) => {
                println!("FAILED cleanup: {e}");
                failure = failure.or(Some(e));
            }
        }
    }
    if registered == 2 && deleted == 2 {
        println!("ok: both accounts deleted");
    } else {
        println!("cleanup: {deleted} of {registered} registered accounts deleted");
    }
    if let Some(e) = failure {
        panic!("smoke check failed: {e}");
    }
    println!("ok: smoke check passed, nothing left behind");
}
