//! Structured requests (engine/prompts.rs) against a real server: a request reaches every
//! device of the recipient, the answer given on one of them closes it on the others and on
//! the sender's devices, and requests exist in direct conversations only.
//!
//! `scripts/test-e2e.sh --test e2e_prompts`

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

const PASSWORD: &str = "Prompts-test-password-1";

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

async fn direct(core: &Core, account_id: &str) -> String {
    dispatch(core, "open_direct_conversation", json!({"account_id": account_id})).await.unwrap()["id"].as_str().unwrap().to_string()
}

/// Waits until a message of the conversation with `peer` satisfies `check`; returns it.
async fn wait_message(core: &Core, peer: &str, what: &str, check: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..150 {
        let conv = direct(core, peer).await;
        let all = dispatch(core, "get_messages", json!({"conversation_id": conv, "limit": 200})).await.unwrap();
        if let Some(m) = all.as_array().unwrap().iter().find(|m| check(m)) {
            return m.clone();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_across_devices() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let (agent, agent_id, _) = account(&base.path().join("agent"), "Agent").await;
    let (phone, bob_id, bob_number) = account(&base.path().join("phone"), "Bob").await;
    // Bob's second device.
    let laptop = device(&base.path().join("laptop"));
    dispatch(&laptop, "login", json!({"server_url": server(), "number": bob_number, "password": PASSWORD, "device_name": "laptop"})).await.unwrap();

    // Bob writes first, so the conversation is accepted on both sides.
    let bob_conv = direct(&phone, &agent_id).await;
    dispatch(&phone, "send_message", json!({"conversation_id": bob_conv, "text": "hello agent"})).await.unwrap();
    wait_message(&agent, &bob_id, "Bob's hello", |m| m["text"] == "hello agent").await;
    let conv = direct(&agent, &bob_id).await;

    // --- the request reaches both of Bob's devices ----------------------------------------
    let sent = dispatch(&agent, "prompt_send", json!({
        "conversation_id": conv, "text": "Which plan?", "kind": "single", "allow_text": true,
        "options": [{"id": "s", "label": "Small"}, {"id": "l", "label": "Large"}],
    }))
    .await
    .unwrap();
    let id = sent["id"].as_str().unwrap().to_string();
    assert_eq!(sent["prompt"]["state"], "open");
    assert_eq!(sent["text"], "Which plan?\n\n1. Small\n2. Large");
    let is_open = |m: &Value| m["id"] == json!(id) && m["prompt"]["state"] == "open";
    wait_message(&phone, &agent_id, "the request on the phone", is_open).await;
    let on_laptop = wait_message(&laptop, &agent_id, "the request on the laptop", is_open).await;
    assert_eq!(on_laptop["prompt"]["options"], json!([{"id": "s", "label": "Small"}, {"id": "l", "label": "Large"}]));
    assert_eq!(on_laptop["outgoing"], false);

    // --- answered on the phone: closed on the laptop and for the agent -------------------------
    dispatch(&phone, "prompt_answer", json!({"message_id": id, "options": ["l"], "text": "yearly"})).await.unwrap();
    let is_answered = |m: &Value| m["id"] == json!(id) && m["prompt"]["state"] == "answered";
    let for_agent = wait_message(&agent, &bob_id, "the answer", is_answered).await;
    assert_eq!(for_agent["prompt"]["answer"]["options"], json!(["l"]));
    assert_eq!(for_agent["prompt"]["answer"]["text"], "yearly");
    let on_laptop = wait_message(&laptop, &agent_id, "the answer on the laptop", is_answered).await;
    assert_eq!(on_laptop["prompt"]["answer"]["options"], json!(["l"]));
    let again = dispatch(&laptop, "prompt_answer", json!({"message_id": id, "options": ["s"]})).await;
    assert!(again.is_err(), "answered once, on any device");
    // Nobody got the answer as a message of its own.
    for (core, peer) in [(&agent, &bob_id), (&laptop, &agent_id), (&phone, &agent_id)] {
        let all = dispatch(core, "get_messages", json!({"conversation_id": direct(core, peer).await, "limit": 200})).await.unwrap();
        assert!(all.as_array().unwrap().iter().all(|m| m["text"] != "Large, yearly"), "{all}");
    }
    // The agent's chat list is not marked unread by an answer.
    let listed = dispatch(&agent, "get_conversation", json!({"conversation_id": conv})).await.unwrap();
    assert_eq!(listed["last_message"]["prompt"], "answered");

    // --- cancelled by the sender: closed on both of Bob's devices -------------------------------
    let sent = dispatch(&agent, "prompt_send", json!({"conversation_id": conv, "text": "Restart now?"})).await.unwrap();
    let id2 = sent["id"].as_str().unwrap().to_string();
    wait_message(&laptop, &agent_id, "the second request", |m| m["id"] == json!(id2)).await;
    wait_message(&phone, &agent_id, "the second request", |m| m["id"] == json!(id2)).await;
    dispatch(&agent, "prompt_cancel", json!({"message_id": id2})).await.unwrap();
    for core in [&phone, &laptop] {
        wait_message(core, &agent_id, "the cancellation", |m| m["id"] == json!(id2) && m["prompt"]["state"] == "cancelled").await;
        assert!(dispatch(core, "prompt_answer", json!({"message_id": id2, "options": ["approve"]})).await.is_err());
    }

    // --- only in direct conversations, and not too many at once -----------------------------------
    let group = dispatch(&agent, "create_group", json!({"name": "Team", "description": null, "member_account_ids": [bob_id], "avatar_path": null})).await.unwrap();
    let in_group = dispatch(&agent, "prompt_send", json!({"conversation_id": group["id"], "text": "Lunch?"})).await;
    assert!(in_group.is_err(), "requests are for direct conversations");
    for n in 0..20 {
        dispatch(&agent, "prompt_send", json!({"conversation_id": conv, "text": format!("Question {n}?"), "expires_in": 3600})).await.unwrap();
    }
    let too_many = dispatch(&agent, "prompt_send", json!({"conversation_id": conv, "text": "One more?"})).await;
    assert!(too_many.is_err(), "at most 20 open requests in a conversation");

    for core in [agent, phone, laptop] {
        core.shutdown().await;
    }
}
