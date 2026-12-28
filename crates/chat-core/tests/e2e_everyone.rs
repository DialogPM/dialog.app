//! Mentioning everyone in a group (engine/everyone.rs) between real clients: an admin's gets
//! through a mute, a member's modified app is not believed, a second one too soon stays quiet,
//! and a member who turned it off is not alerted.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8081 cargo test -p chat-core --features insecure-test-hooks --test e2e_everyone`
#![cfg(feature = "insecure-test-hooks")]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};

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
            db_key: [5u8; 32],
            default_server_url: server(),
            platform: "cli".into(),
            events: events.clone(),
        })
        .unwrap();
        Self { name, core, events, _dir: dir }
    }

    async fn wait(&self, what: &str, pred: impl Fn(&str, &Value) -> bool) -> Value {
        for _ in 0..300 {
            if let Some((_, v)) = self.events.0.lock().unwrap().iter().rev().find(|(n, v)| pred(n, v)) {
                return v.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}", self.name);
    }

    /// The new incoming message with this text, as the app gets it.
    async fn incoming(&self, text: &str) -> Value {
        let v = self.wait(text, |n, v| n == "message" && v["is_new_incoming"] == true && v["message"]["text"] == text).await;
        v["message"].clone()
    }

    async fn conv(&self, id: &str) -> Conversation {
        let id = id.to_string();
        self.core.run(move |i| async move { i.get_conversation(&id) }).await.unwrap()
    }

    async fn set(&self, patch: Value) -> Conversation {
        let patch: ConversationSettingsPatch = serde_json::from_value(patch).unwrap();
        self.core.run(move |i| async move { i.set_conversation_settings(patch).await }).await.unwrap()
    }

    async fn send(&self, req: Value) -> chat_core::error::Result<Message> {
        let req: SendMessageRequest = serde_json::from_value(req).unwrap();
        self.core.run(move |i| async move { i.send_message(req).await }).await
    }

    /// Sends to the group what a modified app would, past every check.
    async fn send_raw(&self, group_id: &str, n: u32, text: &str) {
        let (g, data) = (group_id.to_string(), json!({
            "id": format!("{n:08x}-1111-4222-8333-944455556666"), "body": text, "everyone": { "start": 0, "length": 9 },
            "sent_at": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64,
        }));
        self.core.run(move |i| async move { i.insecure_send_group_raw(&g, data).await }).await.unwrap();
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

/// What the apps decide in a muted chat (notificationProfiles.ts, notification_profiles.dart).
fn breaks_mute(conv: &Conversation, m: &Value) -> bool {
    assert!(conv.muted_until.is_some());
    (conv.notify_mentions && m["mentions_me"] == true) || (conv.notify_everyone && m["everyone_alert"] == true)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_admin_mentions_everyone() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let (ana, bob, cara) = (Client::new("ana"), Client::new("bob"), Client::new("cara"));
    let mut acc = Vec::new();
    for c in [&ana, &bob, &cara] {
        let u = server();
        let r = c.core.run(move |i| async move { i.register(&u, "everyone test password", "test").await }).await.unwrap();
        c.wait("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
        acc.push(r.account.account_id);
    }
    let req: CreateGroupRequest = serde_json::from_value(json!({ "name": "Climbing", "member_account_ids": [acc[1], acc[2]] })).unwrap();
    let ag = ana.core.run(move |i| async move { i.create_group(req).await }).await.unwrap().id;
    let mut convs = Vec::new();
    for c in [&bob, &cara] {
        let v = c.wait("in the group", |n, v| n == "conversation_updated" && v["title"] == "Climbing").await;
        let id = v["id"].as_str().unwrap().to_string();
        let i2 = id.clone();
        c.core.run(move |i| async move { i.accept_conversation(&i2).await }).await.unwrap();
        convs.push(id);
    }
    let (bg, cg) = (convs[0].clone(), convs[1].clone());
    let gid = ana.conv(&ag).await.group_id.unwrap();
    bob.set(json!({ "conversation_id": bg, "muted_until": -1 })).await;
    let c = cara.set(json!({ "conversation_id": cg, "muted_until": -1, "notify_everyone": false })).await;
    assert!(!c.notify_everyone);
    assert!(ana.conv(&ag).await.can_mention_everyone);
    assert!(!bob.conv(&bg).await.can_mention_everyone);

    // A member: refused by their own app; from a modified app, ordinary text for the others.
    let everyone = |conv: &str, text: &str| json!({ "conversation_id": conv, "text": text, "everyone": { "start": 0, "length": 9 } });
    assert!(bob.send(everyone(&bg, "@everyone not mine to say")).await.is_err());
    bob.send_raw(&gid, 1, "@everyone forged").await;
    for (c, conv) in [(&cara, &cg), (&ana, &ag)] {
        let m = c.incoming("@everyone forged").await;
        assert!(m.get("everyone").is_none() && m.get("everyone_alert").is_none(), "{m}");
        assert_eq!(c.conv(conv).await.unread_mentions, 0);
    }

    // An admin: it gets through Bob's mute; Cara turned it off, and only sees it.
    let sent = ana.send(everyone(&ag, "@everyone at noon")).await.unwrap();
    assert!(sent.everyone.is_some());
    let at_bob = bob.incoming("@everyone at noon").await;
    assert_eq!((at_bob["everyone"].clone(), at_bob["mentions_me"].clone()), (json!({ "start": 0, "length": 9 }), json!(false)));
    let conv = bob.conv(&bg).await;
    assert!(breaks_mute(&conv, &at_bob), "{at_bob}");
    assert_eq!(conv.unread_mentions, 1);
    let at_cara = cara.incoming("@everyone at noon").await;
    let conv = cara.conv(&cg).await;
    assert!(at_cara["everyone"].is_object() && !breaks_mute(&conv, &at_cara), "{at_cara}");
    assert_eq!(conv.unread_mentions, 0);

    // Again at once: Ana's app refuses; from a modified app it arrives, highlighted and quiet.
    assert!(ana.conv(&ag).await.everyone_wait_until.is_some());
    assert!(ana.send(everyone(&ag, "@everyone hurry")).await.is_err());
    ana.send_raw(&gid, 2, "@everyone hurry").await;
    let m = bob.incoming("@everyone hurry").await;
    assert!(m["everyone"].is_object() && !breaks_mute(&bob.conv(&bg).await, &m), "{m}");
    assert_eq!(bob.conv(&bg).await.unread_mentions, 1);

    // An ordinary message still goes, and nothing about it changed.
    ana.send(json!({ "conversation_id": ag, "text": "see you" })).await.unwrap();
    let m = bob.incoming("see you").await;
    assert!(m.get("everyone").is_none());
}
