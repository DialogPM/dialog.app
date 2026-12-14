//! View-once texts, "visible for" and screenshot notices (engine/view_once.rs,
//! engine/screen_capture.rs) against a real server.
//!
//! `scripts/test-e2e.sh --test e2e_view_once_text`
//!
//! * Ana sends Bob (two devices) a view-once text: neither side's message model ever carries
//!   the text, the sender keeps none once it is sent, it is not found by search, not quotable
//!   or forwardable, not in the chat list. Bob opens it on his phone: it is gone from both his
//!   devices (the laptop never opened it) and "opened" for Ana. A device Bob links afterwards
//!   does not get it.
//! * An opened message with "visible for 5 s" is erased after that time even when the app never
//!   says the viewer closed.
//! * Messages from a modified app that break the rules are dropped whole.
//! * Screenshot notices: announced for a view-once message, not for an ordinary chat; the chat's
//!   setting is changed by one side and seen by the other.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chat_core::content::DataMessage;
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

const PASSWORD: &str = "Once-test-password-1";
const SECRET: &str = "the door code is 4711";

fn device(dir: &Path) -> Core {
    std::fs::create_dir_all(dir).unwrap();
    Core::start(CoreConfig { data_dir: dir.to_path_buf(), db_key: [7u8; 32], default_server_url: server(), platform: "cli".into(), events: Arc::new(NoEvents) }).unwrap()
}

/// A new account; returns (device, account id, number).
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
    for _ in 0..200 {
        if let Some(m) = messages(core, conv).await.into_iter().find(|m| check(m)) {
            return m;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let all = messages(core, conv).await;
    panic!("timed out waiting for {what}: {}", serde_json::to_string_pretty(&all).unwrap());
}

/// Waits until the stored row count of `query` (one parameter).
async fn wait_rows(core: &Core, what: &str, query: &'static str, arg: &str, want: i64) {
    for _ in 0..200 {
        if count_rows(core, query, arg).await == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{what}: {} rows, expected {want}", count_rows(core, query, arg).await);
}

async fn count_rows(core: &Core, query: &'static str, arg: &str) -> i64 {
    let arg = arg.to_string();
    core.run(move |i| async move { Ok(i.db.borrow().conn.query_row(query, [arg], |r| r.get::<_, i64>(0)).unwrap()) }).await.unwrap()
}

const BODY_KEPT: &str = "SELECT COUNT(*) FROM messages WHERE id = ?1 AND body IS NOT NULL";
const STORED: &str = "SELECT COUNT(*) FROM messages WHERE id = ?1";

async fn send_text(core: &Core, conv: &str, text: &str) -> Value {
    dispatch(core, "send_message", json!({"conversation_id": conv, "text": text})).await.unwrap()
}

/// No message model of the conversation carries the secret.
async fn nowhere_in_models(core: &Core, conv: &str) {
    let all = serde_json::to_string(&messages(core, conv).await).unwrap();
    assert!(!all.contains(SECRET), "the text is in a message model: {all}");
    let c = dispatch(core, "get_conversation", json!({"conversation_id": conv})).await.unwrap();
    assert!(!c.to_string().contains(SECRET), "the text is in the chat list: {c}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn view_once_texts() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let (ana, ana_id, _) = account(&base.path().join("ana"), "Ana").await;
    let (phone, bob_id, bob_number) = account(&base.path().join("phone"), "Bob").await;
    let laptop = device(&base.path().join("laptop"));
    dispatch(&laptop, "login", json!({"server_url": server(), "number": bob_number, "password": PASSWORD, "device_name": "laptop"})).await.unwrap();
    let (eve, eve_id, _) = account(&base.path().join("eve"), "Eve").await;

    let a_conv = direct(&ana, &bob_id).await;
    send_text(&ana, &a_conv, "hello bob").await;
    let p_conv = direct(&phone, &ana_id).await;
    let l_conv = direct(&laptop, &ana_id).await;
    for (core, conv) in [(&phone, &p_conv), (&laptop, &l_conv)] {
        wait_message(core, conv, "hello", |m| m["text"] == "hello bob").await;
    }

    // --- the sender's side ----------------------------------------------------------------------
    let bad = dispatch(&ana, "send_message", json!({"conversation_id": a_conv, "text": "x", "view_once": true, "visible_for": 7})).await;
    assert!(bad.is_err(), "visible_for must be one of the choices");
    let bad = dispatch(&ana, "send_message", json!({"conversation_id": a_conv, "text": "x", "visible_for": 10})).await;
    assert!(bad.is_err(), "visible_for is for view-once messages");
    let sent = dispatch(&ana, "send_message", json!({"conversation_id": a_conv, "text": SECRET, "view_once": true})).await.unwrap();
    let id = sent["id"].as_str().unwrap().to_string();
    assert!(sent["text"].is_null(), "the sender's model never shows it");
    assert_eq!(sent["view_once"], "unopened");
    wait_message(&ana, &a_conv, "sent", |m| m["id"] == json!(id) && m["status"] != "pending").await;
    wait_rows(&ana, "the sender keeps no text once it is sent", BODY_KEPT, &id, 0).await;

    // --- both of Bob's devices: a placeholder, the text only in the database until opened --------
    for (core, conv) in [(&phone, &p_conv), (&laptop, &l_conv)] {
        let m = wait_message(core, conv, "the view-once text", |m| m["id"] == json!(id)).await;
        assert_eq!(m["view_once"], "unopened");
        assert!(m["text"].is_null());
        assert_eq!(m["kind"], "text");
        assert!(m["attachments"].as_array().unwrap().is_empty());
        assert_eq!(count_rows(core, BODY_KEPT, &id).await, 1);
        nowhere_in_models(core, conv).await;
        let found = dispatch(core, "search_messages", json!({"query": "door code"})).await.unwrap();
        assert!(found.as_array().unwrap().is_empty(), "never found by search: {found}");
    }
    let quoted = dispatch(&phone, "send_message", json!({"conversation_id": p_conv, "text": "what?", "reply_to": id})).await;
    assert!(quoted.is_err(), "a view-once message cannot be quoted");
    let fwd = dispatch(&phone, "forward_messages", json!({"message_ids": [id], "conversation_ids": [p_conv]})).await;
    assert!(fwd.is_err(), "nor forwarded");
    let media = dispatch(&phone, "open_view_once", json!({"message_id": id})).await;
    assert!(media.is_err(), "a text is not opened as media");

    // --- opened on the phone: gone on both devices, "opened" for Ana --------------------------------
    let opened = dispatch(&phone, "open_view_once_text", json!({"message_id": id})).await.unwrap();
    assert_eq!(opened["text"], SECRET);
    assert!(opened["visible_for"].is_null());
    let again = dispatch(&phone, "open_view_once_text", json!({"message_id": id})).await;
    assert!(again.is_err(), "it opens once");
    dispatch(&phone, "view_once_done", json!({"message_id": id})).await.unwrap();
    assert_eq!(count_rows(&phone, BODY_KEPT, &id).await, 0, "erased when the viewer closes");
    let m = wait_message(&laptop, &l_conv, "opened on the other device", |m| m["id"] == json!(id) && m["view_once"] == "opened").await;
    assert!(m["text"].is_null());
    wait_rows(&laptop, "erased on the device that never opened it", BODY_KEPT, &id, 0).await;
    let late = dispatch(&laptop, "open_view_once_text", json!({"message_id": id})).await;
    assert!(late.is_err(), "not a second time on another device");
    wait_message(&ana, &a_conv, "opened for the sender", |m| m["id"] == json!(id) && m["view_once"] == "opened").await;

    // --- "visible for 5 s": erased when the time is up, the viewer never closing --------------------
    let timed = dispatch(&ana, "send_message", json!({"conversation_id": a_conv, "text": "five seconds only", "view_once": true, "visible_for": 5})).await.unwrap();
    let tid = timed["id"].as_str().unwrap().to_string();
    assert_eq!(timed["visible_for"], 5);
    let m = wait_message(&phone, &p_conv, "the timed text", |m| m["id"] == json!(tid)).await;
    assert_eq!(m["visible_for"], 5);
    let opened = dispatch(&phone, "open_view_once_text", json!({"message_id": tid})).await.unwrap();
    assert_eq!((opened["text"].clone(), opened["visible_for"].clone()), (json!("five seconds only"), json!(5)));
    assert_eq!(count_rows(&phone, BODY_KEPT, &tid).await, 1, "still there while it is visible");
    tokio::time::sleep(Duration::from_secs(5)).await;
    wait_rows(&phone, "erased after its time", BODY_KEPT, &tid, 0).await;
    wait_rows(&laptop, "and on the other device", BODY_KEPT, &tid, 0).await;

    // --- an unopened one, then a device Bob links now: it gets neither ------------------------------
    let unopened = dispatch(&ana, "send_message", json!({"conversation_id": a_conv, "text": "not opened yet", "view_once": true})).await.unwrap();
    let uid = unopened["id"].as_str().unwrap().to_string();
    wait_message(&phone, &p_conv, "the unopened text", |m| m["id"] == json!(uid)).await;
    send_text(&ana, &a_conv, "after the secrets").await;
    wait_message(&phone, &p_conv, "marker", |m| m["text"] == "after the secrets").await;
    let tablet = device(&base.path().join("tablet"));
    dispatch(&tablet, "login", json!({"server_url": server(), "number": bob_number, "password": PASSWORD, "device_name": "tablet"})).await.unwrap();
    let t_conv = direct(&tablet, &ana_id).await;
    wait_message(&tablet, &t_conv, "the history", |m| m["text"] == "hello bob").await;
    wait_message(&tablet, &t_conv, "the history", |m| m["text"] == "after the secrets").await;
    for gone in [&id, &tid, &uid] {
        assert_eq!(count_rows(&tablet, STORED, gone).await, 0, "a view-once message never reaches a device linked later");
    }

    // --- a modified app breaking the rules: dropped whole ---------------------------------------------
    let e_conv = direct(&eve, &bob_id).await;
    send_text(&eve, &e_conv, "hi from eve").await;
    let base_dm = |once: &str| DataMessage {
        id: uuid::Uuid::new_v4().to_string(),
        body: Some("older apps see this".into()),
        once_text: Some(once.into()),
        sent_at: chat_core::util::now_ms(),
        ..Default::default()
    };
    let mut with_location = base_dm("secret with a location");
    with_location.location = Some(chat_core::model::Location { lat: 44.4, lng: 26.1, name: None, address: None });
    let mut odd_time = base_dm("secret for 7 seconds");
    odd_time.visible_for = 7;
    let mut forwarded = base_dm("forwarded secret");
    forwarded.forwarded = true;
    let blank = base_dm("   ");
    let timed_plain = DataMessage { id: uuid::Uuid::new_v4().to_string(), body: Some("plain with a time".into()), visible_for: 10, sent_at: chat_core::util::now_ms(), ..Default::default() };
    // Old-style: view_once with a body and no media.
    let old_style = DataMessage { id: uuid::Uuid::new_v4().to_string(), body: Some("view once without media".into()), view_once: true, sent_at: chat_core::util::now_ms(), ..Default::default() };
    let bad_capture = DataMessage { id: uuid::Uuid::new_v4().to_string(), screen_capture: Some("photo".into()), sent_at: chat_core::util::now_ms(), ..Default::default() };
    let refused = vec![with_location, odd_time, forwarded, blank, timed_plain, old_style, bad_capture];
    for dm in refused.clone() {
        let to = bob_id.clone();
        eve.run(move |i| async move { i.insecure_send_account_data(&to, dm).await }).await.unwrap();
    }
    // A well-formed one from the same app is accepted (the rules, not the sender, decide).
    let good = base_dm("eve's real secret");
    let good_id = good.id.clone();
    let to = bob_id.clone();
    eve.run(move |i| async move { i.insecure_send_account_data(&to, good).await }).await.unwrap();
    send_text(&eve, &e_conv, "eve's marker").await;
    let pe_conv = direct(&phone, &eve_id).await;
    wait_message(&phone, &pe_conv, "Eve's marker", |m| m["text"] == "eve's marker").await;
    for dm in &refused {
        assert_eq!(count_rows(&phone, STORED, &dm.id).await, 0, "a message breaking the rules is dropped: {dm:?}");
    }
    let m = wait_message(&phone, &pe_conv, "Eve's well-formed view-once text", |m| m["id"] == json!(good_id)).await;
    assert_eq!(m["view_once"], "unopened");
    let all = serde_json::to_string(&messages(&phone, &pe_conv).await).unwrap();
    assert!(!all.contains("older apps see this"), "the notice for older apps is never shown by this app");

    // --- screenshot notices ----------------------------------------------------------------------------
    let none = dispatch(&ana, "report_screen_capture", json!({"conversation_id": a_conv, "kind": "screenshot"})).await.unwrap();
    assert_eq!(none, false, "an ordinary chat without disappearing messages: nothing to announce");
    let bad = dispatch(&ana, "report_screen_capture", json!({"conversation_id": a_conv, "kind": "photo"})).await;
    assert!(bad.is_err());
    let told = dispatch(&phone, "report_screen_capture", json!({"conversation_id": p_conv, "kind": "screenshot", "view_once": true})).await.unwrap();
    assert_eq!(told, true, "a view-once message was open");
    let again = dispatch(&phone, "report_screen_capture", json!({"conversation_id": p_conv, "kind": "screenshot", "view_once": true})).await.unwrap();
    assert_eq!(again, false, "not twice within a few seconds");
    let is_notice = |m: &Value| m["system"]["type"] == "screen_captured" && m["system"]["value"] == "screenshot";
    let n = wait_message(&ana, &a_conv, "the notice for the sender", is_notice).await;
    assert_eq!(n["system"]["actor_name"], "Bob");
    let n = wait_message(&laptop, &l_conv, "the notice on Bob's other device", is_notice).await;
    assert_eq!(n["system"]["actor_name"], "You");
    // With a disappearing timer, notices follow the chat's setting, which either side changes.
    dispatch(&ana, "set_conversation_settings", json!({"conversation_id": a_conv, "disappearing_seconds": 3600})).await.unwrap();
    for _ in 0..200 {
        let c = dispatch(&phone, "get_conversation", json!({"conversation_id": p_conv})).await.unwrap();
        if c["disappearing_seconds"] == 3600 {
            assert_eq!(c["screenshot_notices"], true, "on by default");
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let told = dispatch(&ana, "report_screen_capture", json!({"conversation_id": a_conv, "kind": "recording"})).await.unwrap();
    assert_eq!(told, true, "disappearing messages, notices on");
    wait_message(&phone, &p_conv, "the recording notice", |m| m["system"]["type"] == "screen_captured" && m["system"]["value"] == "recording").await;
    dispatch(&phone, "set_conversation_settings", json!({"conversation_id": p_conv, "screenshot_notices": false})).await.unwrap();
    let changed = wait_message(&ana, &a_conv, "the change of the setting", |m| m["system"]["type"] == "screenshot_notices_changed").await;
    assert_eq!((changed["system"]["actor_name"].clone(), changed["system"]["value"].clone()), (json!("Bob"), json!("off")));
    let c = dispatch(&ana, "get_conversation", json!({"conversation_id": a_conv})).await.unwrap();
    assert_eq!(c["screenshot_notices"], false, "the other side sees it off");
    tokio::time::sleep(Duration::from_secs(10)).await;
    let told = dispatch(&ana, "report_screen_capture", json!({"conversation_id": a_conv, "kind": "recording"})).await.unwrap();
    assert_eq!(told, false, "notices off: nothing announced for disappearing messages");

    for core in [ana, phone, laptop, tablet, eve] {
        core.shutdown().await;
    }
}
