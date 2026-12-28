//! The call log (engine/call_log.rs) on two devices of one account: missed calls seen on one are
//! seen on the other, an entry deleted on one goes on the other, and so does a cleared log.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8081 cargo test -p chat-core --test e2e_call_log`

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chat_core::engine::{CallLogDeleteRequest, CallLogRequest, RecordCallRequest};
use chat_core::model::SendMessageRequest;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};

#[derive(Default)]
struct Recorded(std::sync::Mutex<Vec<(String, Value)>>);

impl EventSink for Recorded {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn device(dir: &Path) -> Core {
    std::fs::create_dir_all(dir).unwrap();
    Core::start(CoreConfig {
        data_dir: dir.to_path_buf(),
        db_key: [8u8; 32],
        default_server_url: server(),
        platform: "cli".into(),
        events: Arc::new(Recorded::default()),
    })
    .unwrap()
}

const PASSWORD: &str = "Call-log-test-1";

async fn wait_until<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let start = Instant::now();
    while !check().await {
        assert!(start.elapsed() < Duration::from_secs(60), "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn log(core: &Core) -> Vec<chat_core::engine::CallLogEntry> {
    core.run(|i| async move { i.call_log(CallLogRequest::default()) }).await.unwrap()
}

async fn unseen(core: &Core) -> i64 {
    core.run(|i| async move { i.call_log_unseen() }).await.unwrap().unseen
}

/// What each device's app records when Bob's call rang there and nobody answered.
async fn missed(core: &Core, conv: &str, bob: &str, call: &str) {
    let req: RecordCallRequest = serde_json::from_value(json!({
        "conversation_id": conv, "call_id": call, "caller_account_id": bob,
        "status": "missed", "duration_ms": 0, "started_at": chat_core::util::now_ms(), "video": true
    }))
    .unwrap();
    core.run(move |i| async move { i.record_call(req) }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_call_log_follows_on_our_devices() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let url = server();
    let register = |name: &'static str| {
        let (core, u) = (device(&base.path().join(name)), url.clone());
        async move {
            let r = core.run(move |i| async move { i.register_with_passphrase(&u, PASSWORD, name, "").await }).await.unwrap();
            (core, r.account)
        }
    };
    let (phone, me) = register("phone").await;
    let (bob, bob_acc) = register("bob").await;
    let desktop = device(&base.path().join("desktop"));
    let (u, n) = (url.clone(), me.number.clone());
    desktop.run(move |i| async move { i.login(&u, &n, PASSWORD, "desktop", None).await }).await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;

    // Bob writes: the chat exists on both devices.
    let (n, id) = (me.number.clone(), me.account_id.clone());
    bob.run(move |i| async move { i.add_contact_by_number(&n, None).await }).await.unwrap();
    let conv = bob.run(move |i| async move { i.open_direct_conversation(&id).await }).await.unwrap();
    let req: SendMessageRequest = serde_json::from_value(json!({ "conversation_id": conv.id, "text": "hi" })).unwrap();
    bob.run(move |i| async move { i.send_message(req).await }).await.unwrap();
    let conv_on = |core: &Core| {
        let core = core.clone();
        let bob_id = bob_acc.account_id.clone();
        async move {
            let start = Instant::now();
            loop {
                let convs = core.run(|i| async move { i.list_conversations() }).await.unwrap();
                if let Some(c) = convs.into_iter().find(|c| c.peer_account_id.as_deref() == Some(bob_id.as_str())) {
                    return c.id;
                }
                assert!(start.elapsed() < Duration::from_secs(60), "timed out: the chat with Bob");
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    };
    let (on_phone, on_desktop) = (conv_on(&phone).await, conv_on(&desktop).await);

    // Two missed video calls from Bob, on both devices: one row "(2)", two unseen.
    for call in ["log-call-1", "log-call-2"] {
        missed(&phone, &on_phone, &bob_acc.account_id, call).await;
        missed(&desktop, &on_desktop, &bob_acc.account_id, call).await;
    }
    let rows = log(&desktop).await;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].count, rows[0].direction.as_str(), rows[0].video, rows[0].unseen), (2, "missed", true, true));
    assert_eq!(unseen(&desktop).await, 2);

    // Seen on the phone: seen on the desktop.
    assert_eq!(phone.run(|i| async move { i.call_log_mark_seen() }).await.unwrap().unseen, 0);
    wait_until("seen on the desktop", || async { unseen(&desktop).await == 0 }).await;

    // One deleted on the phone: gone on the desktop, from the chat too.
    phone
        .run(|i| async move { i.call_log_delete(CallLogDeleteRequest { message_ids: vec!["sys-call-log-call-1".into()] }) })
        .await
        .unwrap();
    wait_until("deleted on the desktop", || async { log(&desktop).await.first().map(|r| r.count) == Some(1) }).await;
    assert!(desktop.run(|i| async move { i.get_message("sys-call-log-call-1") }).await.is_err());

    // Cleared on the desktop: empty on the phone.
    desktop.run(|i| async move { i.call_log_clear() }).await.unwrap();
    assert!(log(&desktop).await.is_empty());
    wait_until("cleared on the phone", || async { log(&phone).await.is_empty() }).await;
}
