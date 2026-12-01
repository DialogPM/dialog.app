//! Engine-level tests of the assistant's configuration through rpc (the UIs' path) and of
//! the message label plumbing. The runner against a real server is in tests/e2e_assistant.rs.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::llm::fake::{start, Seen};
use crate::engine::{Core, CoreConfig, EventSink};
use crate::rpc::dispatch;

const KEY: &str = "sk-ant-api03-THE-SECRET-PART-OF-THE-KEY-q7Zx";

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);
impl EventSink for Events {
    fn emit(&self, e: &str, v: Value) {
        self.0.lock().unwrap().push((e.to_string(), v));
    }
}

fn core(dir: &std::path::Path, events: Arc<Events>) -> Core {
    Core::start(CoreConfig { data_dir: dir.to_path_buf(), db_key: [5u8; 32], default_server_url: String::new(), platform: "test".into(), events })
        .unwrap()
}

/// No rpc answer and no event ever carries the API key: only its masked form.
#[tokio::test]
async fn the_key_never_leaves_the_core() {
    let fake = start(Arc::new(|r: &Seen| match r.path.as_str() {
        p if p.starts_with("/v1/models") => (200, json!({"data": [{"id": "claude-a"}, {"id": "claude-b"}], "has_more": false})),
        _ => (404, json!({})),
    }))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let events = Arc::new(Events::default());
    let c = core(dir.path(), events.clone());
    let mut answers: Vec<Value> = Vec::new();
    let mut call = |v: Value| answers.push(v);

    let tested = dispatch(&c, "assistant_provider_test", json!({"kind": "anthropic", "base_url": fake.url, "api_key": KEY})).await.unwrap();
    assert_eq!(tested["models"].as_array().unwrap().len(), 2);
    call(tested);
    let err = dispatch(&c, "assistant_provider_add", json!({"kind": "anthropic", "base_url": fake.url, "api_key": KEY, "enabled_models": []}))
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "invalid_input", "at least one model");
    let added = dispatch(&c, "assistant_provider_add", json!({"kind": "anthropic", "label": "Mine", "base_url": fake.url, "api_key": KEY, "enabled_models": ["claude-a"]}))
        .await
        .unwrap();
    assert_eq!(added["key_masked"], "sk-ant-…q7Zx");
    assert_eq!(added["models"].as_array().unwrap().len(), 2);
    let pid = added["id"].as_str().unwrap().to_string();
    call(added);
    call(dispatch(&c, "assistant_providers_list", json!({})).await.unwrap());
    call(dispatch(&c, "assistant_provider_set_models", json!({"id": pid, "enabled_models": ["claude-a", "claude-b"]})).await.unwrap());
    let a = dispatch(&c, "assistant_save", json!({"name": "Desk", "active": true, "connection_id": pid, "model_id": "claude-b", "prompt": "Help", "style": "precise", "scope": "all"}))
        .await
        .unwrap();
    assert!(!a["id"].as_str().unwrap().is_empty());
    call(a);
    call(dispatch(&c, "assistant_list", json!({})).await.unwrap());
    let s = dispatch(&c, "assistant_set_settings", json!({"enabled": true, "when": "always", "notice_text": "Automatic"})).await.unwrap();
    assert_eq!((s["enabled"].as_bool(), s["late_minutes"].as_i64()), (Some(true), Some(5)));
    call(s);
    let status = dispatch(&c, "assistant_status", json!({})).await.unwrap();
    assert_eq!(status, json!({"active": true, "conversations_24h": 0, "needs_you": 0}));
    call(status);
    call(dispatch(&c, "assistant_get_settings", json!({})).await.unwrap());

    for v in &answers {
        assert!(!v.to_string().contains("THE-SECRET-PART"), "rpc answer leaks the key: {v}");
    }
    let events = events.0.lock().unwrap().clone();
    assert!(events.iter().any(|(e, _)| e == "assistant_settings"));
    for (e, v) in &events {
        assert!(!v.to_string().contains("THE-SECRET-PART"), "event {e} leaks the key");
    }
    // The key went to the provider, in its header only.
    assert!(fake.seen.lock().unwrap().iter().all(|r| r.header("x-api-key") == Some(KEY) && !r.path.contains("SECRET")));

    // Removing the connection leaves the assistant without a model.
    dispatch(&c, "assistant_provider_remove", json!({"id": pid})).await.unwrap();
    let list = dispatch(&c, "assistant_list", json!({})).await.unwrap();
    assert_eq!((list[0]["connection_id"].clone(), list[0]["model_id"].clone()), (Value::Null, Value::Null));
    assert_eq!(dispatch(&c, "assistant_status", json!({})).await.unwrap()["active"], false);
    c.shutdown().await;
}

#[tokio::test]
async fn sources_assistants_connectors_and_phase_two() {
    let dir = tempfile::tempdir().unwrap();
    let c = core(dir.path(), Arc::new(Events::default()));
    let src = dispatch(&c, "assistant_source_save", json!({"name": " Prices ", "text": "Bike: 100"})).await.unwrap();
    assert_eq!(src["name"], "Prices");
    let sid = src["id"].as_str().unwrap().to_string();
    let edited = dispatch(&c, "assistant_source_save", json!({"id": sid, "name": "Prices", "text": "Bike: 120"})).await.unwrap();
    assert_eq!(edited["id"], sid.as_str());
    assert_eq!(dispatch(&c, "assistant_sources_list", json!({})).await.unwrap().as_array().unwrap().len(), 1);
    let too_long = "x".repeat(100_001);
    assert!(dispatch(&c, "assistant_source_save", json!({"name": "Big", "text": too_long})).await.is_err());

    let a = dispatch(&c, "assistant_save", json!({"id": "", "name": "A", "source_ids": [sid, "missing"], "connector_ids": ["nope"], "scope": "only", "scope_account_ids": ["x", "x"]}))
        .await
        .unwrap();
    assert_eq!(a["source_ids"], json!([sid]));
    assert_eq!((a["connector_ids"].clone(), a["scope_account_ids"].clone(), a["style"].clone()), (json!([]), json!(["x"]), json!("balanced")));
    assert!(dispatch(&c, "assistant_save", json!({"name": "B", "connection_id": "nope"})).await.is_err(), "unknown connection");
    assert!(dispatch(&c, "assistant_save", json!({"name": "B", "style": "wild"})).await.is_err());
    let again = dispatch(&c, "assistant_save", json!({"id": a["id"], "name": "A2", "created_at": 5})).await.unwrap();
    assert_eq!((again["created_at"].clone(), again["name"].clone()), (a["created_at"].clone(), json!("A2")), "an edit keeps the creation time");
    dispatch(&c, "assistant_source_delete", json!({"id": sid})).await.unwrap();
    dispatch(&c, "assistant_save", json!({"name": "B"})).await.unwrap();
    let list = dispatch(&c, "assistant_list", json!({})).await.unwrap();
    assert_eq!(list.as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap()).collect::<Vec<_>>(), vec!["A2", "B"], "creation order");
    dispatch(&c, "assistant_delete", json!({"id": list[1]["id"]})).await.unwrap();
    assert_eq!(dispatch(&c, "assistant_list", json!({})).await.unwrap().as_array().unwrap().len(), 1);

    assert_eq!(dispatch(&c, "assistant_connectors_list", json!({})).await.unwrap(), json!([]));
    // Phase two implements these (connector_tests.rs); here only their input checks.
    let err = dispatch(&c, "assistant_connector_begin", json!({"url": "http://x.example"})).await.unwrap_err();
    assert_eq!(err.code.as_str(), "assistant_bad_url");
    for cmd in ["assistant_connector_status", "assistant_connector_save"] {
        let err = dispatch(&c, cmd, json!({"session_id": "s"})).await.unwrap_err();
        assert_eq!(err.code.as_str(), "not_found", "{cmd}");
    }
    dispatch(&c, "assistant_connector_cancel", json!({"session_id": "s"})).await.unwrap();
    let err = dispatch(&c, "assistant_approve", json!({"conversation_id": "nope", "approval_id": "x", "approve": true})).await.unwrap_err();
    assert_eq!(err.code.as_str(), "not_found");
    let err = dispatch(&c, "assistant_connector_set_permission", json!({"id": "x", "tool": "t", "permission": "allow"})).await.unwrap_err();
    assert_eq!(err.code.as_str(), "not_found");
    c.shutdown().await;
}

/// The labels go into the row and back out on the message model; the local meta only on
/// our own messages; old rows read fine.
#[tokio::test]
async fn message_labels_are_stored() {
    let dir = tempfile::tempdir().unwrap();
    let c = core(dir.path(), Arc::new(Events::default()));
    c.run(|i| async move {
        i.db.borrow().conn.execute("INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at) VALUES ('c', 'direct', 'peer', 0, 0)", [])?;
        let base = |id: &str, outgoing: bool| crate::engine::messages::NewMessage {
            id: id.into(),
            conversation_id: "c".into(),
            sender_account_id: if outgoing { "me".into() } else { "peer".into() },
            sender_device: 1,
            outgoing,
            body: Some("hi".into()),
            attachments: vec![],
            location: None,
            contacts: vec![],
            mentions: vec![],
            reply_to_id: None,
            forwarded: false,
            status: "sent".into(),
            sent_at: 1,
            received_at: 1,
            expires_in: 0,
            expires_at: None,
            system: None,
            assistant: None,
            wants_human: false,
            assistant_meta: None,
            session_id: None,
        };
        let meta = crate::model::AssistantMeta { tools: vec!["ask_for_help".into()], sources: vec!["Prices".into()] };
        i.insert_message(crate::engine::messages::NewMessage { assistant: Some("reply".into()), assistant_meta: Some(meta.clone()), ..base("m1", true) })?;
        i.insert_message(crate::engine::messages::NewMessage { assistant: Some("notice".into()), wants_human: true, ..base("m2", false) })?;
        i.insert_message(base("m3", false))?;
        let m1 = i.get_message("m1")?;
        assert_eq!((m1.assistant.as_deref(), m1.assistant_meta.clone()), (Some("reply"), Some(meta)));
        let m2 = i.get_message("m2")?;
        assert_eq!((m2.assistant.as_deref(), m2.wants_human, m2.assistant_meta), (Some("notice"), true, None));
        let m3 = i.get_message("m3")?;
        assert_eq!((m3.assistant, m3.wants_human), (None, false));
        assert!(!i.peer_assistant_answering("c"), "the newest incoming message is a person's");
        let v = serde_json::to_value(&m1).unwrap();
        assert!(v.get("assistant").is_some() && v.get("wants_human").is_some() && v.get("assistant_meta").is_some());
        // The state column: absent → null mode; shown only while enabled.
        assert_eq!(i.assistant_conversation_state("c")?.mode, None);
        i.assistant_take_over("c")?;
        assert_eq!(i.assistant_conv_state("c").mode.as_deref(), Some("human"));
        assert_eq!(i.assistant_mode_label("c"), None, "off: no mode shown");
        Ok(())
    })
    .await
    .unwrap();
    c.shutdown().await;
}
