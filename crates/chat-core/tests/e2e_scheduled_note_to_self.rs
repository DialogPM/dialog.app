//! Scheduled messages (engine/scheduled.rs) and Note to Self against a real server.
//!
//! `scripts/test-e2e.sh --test e2e_scheduled_note_to_self`
//!
//! * Note to Self: Ana writes to herself on her phone (text, a file, an edit, a delete); her
//!   laptop gets each of them in its own Note to Self, Bob never gets anything. Search finds it.
//! * Scheduled: a message scheduled a little ahead goes at its time with the actual send time,
//!   an attachment and the chat's disappearing timer of that moment; it is listed, its time and
//!   text can be changed, it can be sent now or deleted; one due while the app was closed goes
//!   at the next start. The list stays on the device that scheduled it.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chat_core::rpc::dispatch;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _event: &str, _payload: Value) {}
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

const PASSWORD: &str = "Later-test-password-1";

fn device(dir: &Path) -> Core {
    std::fs::create_dir_all(dir).unwrap();
    Core::start(CoreConfig { data_dir: dir.to_path_buf(), db_key: [9u8; 32], default_server_url: server(), platform: "cli".into(), events: Arc::new(NoEvents) }).unwrap()
}

async fn account(dir: &Path, name: &str) -> (Core, String, String) {
    let core = device(dir);
    let r = dispatch(&core, "register", json!({"server_url": server(), "password": PASSWORD, "device_name": "first"})).await.unwrap();
    dispatch(&core, "confirm_mnemonic_saved", Value::Null).await.unwrap();
    dispatch(&core, "set_profile", json!({"name": name})).await.unwrap();
    (core, r["account"]["account_id"].as_str().unwrap().to_string(), r["account"]["number"].as_str().unwrap().to_string())
}

async fn direct(core: &Core, peer: &str) -> String {
    let c = dispatch(core, "open_direct_conversation", json!({"account_id": peer})).await.unwrap();
    let id = c["id"].as_str().unwrap().to_string();
    if c["accepted"] != json!(true) {
        dispatch(core, "accept_conversation", json!({"conversation_id": id})).await.unwrap();
    }
    id
}

async fn messages(core: &Core, conv: &str) -> Vec<Value> {
    dispatch(core, "get_messages", json!({"conversation_id": conv, "limit": 200})).await.unwrap().as_array().unwrap().clone()
}

async fn wait_message(core: &Core, conv: &str, what: &str, check: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..300 {
        if let Some(m) = messages(core, conv).await.into_iter().find(|m| check(m)) {
            return m;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let all = messages(core, conv).await;
    panic!("timed out waiting for {what}: {}", serde_json::to_string_pretty(&all).unwrap());
}

async fn scheduled(core: &Core, conv: &str) -> Vec<Value> {
    dispatch(core, "list_scheduled_messages", json!({"conversation_id": conv})).await.unwrap().as_array().unwrap().clone()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduled_messages_and_note_to_self() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let (phone, ana_id, ana_number) = account(&base.path().join("phone"), "Ana").await;
    let laptop = device(&base.path().join("laptop"));
    dispatch(&laptop, "login", json!({"server_url": server(), "number": ana_number, "password": PASSWORD, "device_name": "laptop"})).await.unwrap();
    let (bob, bob_id, _) = account(&base.path().join("bob"), "Bob").await;

    // --- Note to Self ------------------------------------------------------------------------------
    let note = dispatch(&phone, "open_note_to_self", Value::Null).await.unwrap();
    assert_eq!(note["note_to_self"], true);
    assert_eq!(note["peer_account_id"], json!(ana_id));
    assert_eq!(note["title"], "Note to Self");
    let note_id = note["id"].as_str().unwrap().to_string();
    let again = dispatch(&phone, "open_note_to_self", Value::Null).await.unwrap();
    assert_eq!(again["id"], json!(note_id), "one conversation");
    let first = dispatch(&phone, "send_message", json!({"conversation_id": note_id, "text": "buy oat milk"})).await.unwrap();
    let first_id = first["id"].as_str().unwrap().to_string();
    dispatch(&phone, "send_message", json!({"conversation_id": note_id, "text": "the plan",
        "attachments": [{"data_base64": "aGVsbG8gd29ybGQ=", "file_name": "plan.txt", "mime": "text/plain", "kind": "file"}]})).await.unwrap();
    wait_message(&phone, &note_id, "sent", |m| m["id"] == json!(first_id) && m["status"] == "sent").await;

    let l_note = dispatch(&laptop, "open_note_to_self", Value::Null).await.unwrap()["id"].as_str().unwrap().to_string();
    let m = wait_message(&laptop, &l_note, "the note on the laptop", |m| m["id"] == json!(first_id)).await;
    assert_eq!(m["outgoing"], true);
    let m = wait_message(&laptop, &l_note, "the file", |m| m["text"] == "the plan").await;
    assert_eq!(m["attachments"][0]["file_name"], "plan.txt");
    // Edited and deleted on the phone: on the laptop too.
    dispatch(&phone, "edit_message", json!({"message_id": first_id, "text": "buy oat milk and bread"})).await.unwrap();
    wait_message(&laptop, &l_note, "the edit", |m| m["id"] == json!(first_id) && m["text"] == "buy oat milk and bread").await;
    let found = dispatch(&laptop, "search_messages", json!({"query": "bread"})).await.unwrap();
    assert!(found.as_array().unwrap().iter().any(|m| m["id"] == json!(first_id)), "searchable: {found}");
    dispatch(&phone, "delete_message", json!({"message_id": first_id, "for_everyone": true})).await.unwrap();
    wait_message(&laptop, &l_note, "the delete", |m| m["id"] == json!(first_id) && m["deleted"] == true).await;
    // Written on the laptop: on the phone.
    dispatch(&laptop, "send_message", json!({"conversation_id": l_note, "text": "from the laptop"})).await.unwrap();
    wait_message(&phone, &note_id, "from the laptop", |m| m["text"] == "from the laptop").await;
    // Bob got nothing of it.
    let convs = dispatch(&bob, "list_conversations", Value::Null).await.unwrap();
    assert!(convs.as_array().unwrap().is_empty(), "nothing reached another account: {convs}");

    // --- scheduled ---------------------------------------------------------------------------------
    let a_conv = direct(&phone, &bob_id).await;
    let bad = dispatch(&phone, "schedule_message", json!({"conversation_id": a_conv, "text": "x", "send_at": now() - 3_600_000})).await;
    assert!(bad.is_err(), "not in the past");
    let bad = dispatch(&phone, "schedule_message", json!({"conversation_id": a_conv, "send_at": now() + 60_000})).await;
    assert!(bad.is_err(), "not empty");

    let scheduled_at = now();
    let s = dispatch(&phone, "schedule_message", json!({"conversation_id": a_conv, "text": "good morning", "send_at": now() + 3_000,
        "attachments": [{"data_base64": "aGVsbG8=", "file_name": "notes.txt", "mime": "text/plain", "kind": "file"}]})).await.unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    assert_eq!(s["attachments"][0]["file_name"], "notes.txt");
    let conv = dispatch(&phone, "get_conversation", json!({"conversation_id": a_conv})).await.unwrap();
    assert_eq!(conv["scheduled_count"], 1);
    assert!(messages(&phone, &a_conv).await.iter().all(|m| m["id"] != json!(sid)), "not a message before its time");
    // The timer set after scheduling is the one it goes with.
    dispatch(&phone, "set_conversation_settings", json!({"conversation_id": a_conv, "disappearing_seconds": 3600})).await.unwrap();
    let sent = wait_message(&phone, &a_conv, "the scheduled message", |m| m["id"] == json!(sid)).await;
    assert!(sent["sent_at"].as_i64().unwrap() >= scheduled_at + 2_500, "sent at its time: {sent}");
    let sent_at = sent["sent_at"].as_i64().unwrap();
    assert_eq!(sent["expires_at"].as_i64(), Some(sent_at + 3_600_000), "the timer of the moment it went: {sent}");
    let b_conv = dispatch(&bob, "list_conversations", Value::Null).await.unwrap()[0]["id"].as_str().unwrap().to_string();
    let got = wait_message(&bob, &b_conv, "Bob gets it", |m| m["id"] == json!(sid)).await;
    assert_eq!(got["text"], "good morning");
    assert_eq!(got["attachments"][0]["file_name"], "notes.txt");
    assert!(scheduled(&phone, &a_conv).await.is_empty());

    // Edited, sent now, deleted.
    let later = dispatch(&phone, "schedule_message", json!({"conversation_id": a_conv, "text": "draft", "send_at": now() + 3_600_000})).await.unwrap();
    let lid = later["id"].as_str().unwrap().to_string();
    let moved = dispatch(&phone, "update_scheduled_message", json!({"id": lid, "send_at": now() + 7_200_000, "text": "final"})).await.unwrap();
    assert_eq!(moved["text"], "final");
    let other = dispatch(&phone, "schedule_message", json!({"conversation_id": a_conv, "text": "never", "send_at": now() + 3_600_000})).await.unwrap();
    let list = scheduled(&phone, &a_conv).await;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["id"], other["id"], "soonest first");
    // The laptop does not have them (kept on the device that scheduled them).
    let l_conv = direct(&laptop, &bob_id).await;
    assert!(scheduled(&laptop, &l_conv).await.is_empty());
    dispatch(&phone, "send_scheduled_now", json!({"id": lid})).await.unwrap();
    wait_message(&bob, &b_conv, "sent now", |m| m["text"] == "final").await;
    dispatch(&phone, "delete_scheduled_message", json!({"id": other["id"]})).await.unwrap();
    assert!(scheduled(&phone, &a_conv).await.is_empty());

    // Due while the app was closed: goes at the next start.
    let closed = dispatch(&phone, "schedule_message", json!({"conversation_id": a_conv, "text": "while closed", "send_at": now() + 1_500})).await.unwrap();
    phone.run(|i| async move { i.stop_background(); Ok(()) }).await.unwrap();
    drop(phone);
    tokio::time::sleep(Duration::from_secs(3)).await;
    let phone = device(&base.path().join("phone"));
    // The local data is locked with the account password.
    if phone.run(|i| async move { Ok(i.app_state().status) }).await.unwrap() == "locked" {
        phone.run(|i| async move { i.unlock(PASSWORD).await }).await.unwrap();
    }
    let m = wait_message(&phone, &a_conv, "sent at the start", |m| m["id"] == closed["id"]).await;
    assert!(m["sent_at"].as_i64().unwrap() >= closed["send_at"].as_i64().unwrap() + 1_000, "the actual send time: {m}");
    wait_message(&bob, &b_conv, "Bob gets it", |m| m["text"] == "while closed").await;
}
