//! Group admin tools (engine/group_admin.rs) between real clients: member labels and who may
//! set them, removing a member together with their messages, and ending a group.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8081 cargo test -p chat-core --test e2e_group_admin`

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

    async fn info(&self, conv: &str) -> GroupInfo {
        let c = conv.to_string();
        self.core.run(move |i| async move { i.group_info(&c) }).await.unwrap()
    }

    /// Waits until the group info satisfies `pred` (polled: the change may come with any event).
    async fn wait_info(&self, conv: &str, what: &str, pred: impl Fn(&GroupInfo) -> bool) -> GroupInfo {
        for _ in 0..300 {
            let g = self.info(conv).await;
            if pred(&g) {
                return g;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}", self.name);
    }

    async fn message(&self, id: &str) -> Message {
        let id = id.to_string();
        self.core.run(move |i| async move { i.get_message(&id) }).await.unwrap()
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

async fn send(c: &Client, conv: &str, text: &str) -> chat_core::error::Result<Message> {
    let req: SendMessageRequest = serde_json::from_value(json!({ "conversation_id": conv, "text": text })).unwrap();
    c.core.run(move |i| async move { i.send_message(req).await }).await
}

fn label_of(g: &GroupInfo, account: &str) -> Option<String> {
    g.members.iter().find(|m| m.account_id == account).and_then(|m| m.label.clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn labels_removal_with_messages_and_ending() {
    use chat_core::engine::invites::SetInviteRequest;
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let (ana, bob, cara) = (Client::new("ana"), Client::new("bob"), Client::new("cara"));
    let mut acc = Vec::new();
    for c in [&ana, &bob, &cara] {
        let u = server();
        let r = c.core.run(move |i| async move { i.register(&u, "group admin test password", "test").await }).await.unwrap();
        c.wait("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
        acc.push(r.account);
    }
    let (a_id, b_id, c_id) = (acc[0].account_id.clone(), acc[1].account_id.clone(), acc[2].account_id.clone());
    let req: CreateGroupRequest =
        serde_json::from_value(json!({ "name": "Stage crew", "member_account_ids": [b_id, c_id] })).unwrap();
    let ag = ana.core.run(move |i| async move { i.create_group(req).await }).await.unwrap().id;
    let mut convs = Vec::new();
    for c in [&bob, &cara] {
        let v = c.wait("in the group", |n, v| n == "conversation_updated" && v["title"] == "Stage crew").await;
        let id = v["id"].as_str().unwrap().to_string();
        let i2 = id.clone();
        c.core.run(move |i| async move { i.accept_conversation(&i2).await }).await.unwrap();
        convs.push(id);
    }
    let (bg, cg) = (convs[0].clone(), convs[1].clone());

    // --- labels ----------------------------------------------------------------------------
    // A member sets their own; everyone sees it next to the name and on the messages.
    let (b2, bid) = (bg.clone(), b_id.clone());
    let g = bob.core.run(move |i| async move { i.set_member_label(&b2, &bid, Some("🎤  Host   of the night")) }).await.unwrap();
    assert_eq!(label_of(&g, &b_id).as_deref(), Some("🎤 Host of the night"));
    ana.wait_info(&ag, "bob's label on ana", |g| label_of(g, &b_id).as_deref() == Some("🎤 Host of the night")).await;
    cara.wait_info(&cg, "bob's label on cara", |g| label_of(g, &b_id).as_deref() == Some("🎤 Host of the night")).await;
    // Not someone else's (a member), and longer text is cut.
    let (b2, cid) = (bg.clone(), c_id.clone());
    let err = bob.core.run(move |i| async move { i.set_member_label(&b2, &cid, Some("boss")) }).await.unwrap_err();
    assert_eq!(err.code.as_str(), "forbidden");
    // An admin sets anyone's.
    let (a2, cid) = (ag.clone(), c_id.clone());
    ana.core.run(move |i| async move { i.set_member_label(&a2, &cid, Some("🎸 Guitar and a very long label text")) }).await.unwrap();
    bob.wait_info(&bg, "cara's label on bob", |g| label_of(g, &c_id).as_deref() == Some("🎸 Guitar and a very long l")).await;
    // Only admins: members cannot change their own anymore; what is set stays.
    let a2 = ag.clone();
    let g = ana.core.run(move |i| async move { i.set_labels_admins_only(&a2, true) }).await.unwrap();
    assert!(g.settings.labels_admins_only);
    bob.wait_info(&bg, "rule on bob", |g| g.settings.labels_admins_only).await;
    let (b2, bid) = (bg.clone(), b_id.clone());
    let err = bob.core.run(move |i| async move { i.set_member_label(&b2, &bid, None) }).await.unwrap_err();
    assert_eq!(err.code.as_str(), "forbidden");
    // The sender's label comes with each message.
    let m = send(&bob, &bg, "testing one two").await.unwrap();
    let v = cara.wait("bob's message", |n, v| n == "message" && v["message"]["text"] == "testing one two").await;
    assert_eq!(v["message"]["sender_label"], "🎤 Host of the night");
    let on_ana = ana.wait("bob's message on ana", |n, v| n == "message" && v["message"]["text"] == "testing one two").await["message"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let on_cara = v["message"]["id"].as_str().unwrap().to_string();
    assert_eq!(on_ana, m.id);

    // --- removing a member with their messages ----------------------------------------------
    let (a2, bid) = (ag.clone(), b_id.clone());
    let g = ana.core.run(move |i| async move { i.remove_group_member_with(&a2, &bid, true).await }).await.unwrap();
    assert_eq!(g.member_count, 2);
    let m = ana.message(&on_ana).await;
    assert!(m.deleted && m.deleted_by.as_deref() == Some("You"), "deleted on ana");
    for _ in 0..300 {
        if cara.message(&on_cara).await.deleted {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let m = cara.message(&on_cara).await;
    assert!(m.deleted, "bob's message deleted on cara");
    assert!(m.deleted_by.is_some(), "as deleted by the admin");

    // --- ending the group --------------------------------------------------------------------
    // A member cannot end it.
    let c2 = cg.clone();
    let err = cara.core.run(move |i| async move { i.end_group(&c2).await }).await.unwrap_err();
    assert_eq!(err.code.as_str(), "forbidden");
    let a2 = ag.clone();
    let link = ana
        .core
        .run(move |i| async move { i.set_group_invite(SetInviteRequest { conversation_id: a2, enabled: true, approval: Some(false), reset: false }).await })
        .await
        .unwrap()
        .invite_link
        .unwrap();
    let a2 = ag.clone();
    let g = ana.core.run(move |i| async move { i.end_group(&a2).await }).await.unwrap();
    let end = g.ended.expect("ended");
    assert_eq!((end.by.as_str(), end.by_name.as_str()), (a_id.as_str(), "You"));
    assert!(g.invite_link.is_none(), "the link is gone");
    let g = cara.wait_info(&cg, "ended on cara", |g| g.ended.is_some()).await;
    assert_eq!(g.ended.unwrap().by, a_id);
    cara.wait("end notice", |n, v| n == "message" && v["message"]["system"]["type"] == "group_ended").await;
    // Nobody sends anymore, not even the admin; the link no longer works; it cannot be reopened.
    assert_eq!(send(&cara, &cg, "still here?").await.unwrap_err().code.as_str(), "forbidden");
    assert_eq!(send(&ana, &ag, "still here?").await.unwrap_err().code.as_str(), "forbidden");
    let l = link.clone();
    assert!(bob.core.run(move |i| async move { i.preview_group_invite(&l).await }).await.is_err());
    let a2 = ag.clone();
    let err = ana
        .core
        .run(move |i| async move { i.set_group_invite(SetInviteRequest { conversation_id: a2, enabled: true, approval: None, reset: false }).await })
        .await
        .unwrap_err();
    assert_eq!(err.code.as_str(), "forbidden");
    let a2 = ag.clone();
    assert!(ana.core.run(move |i| async move { i.end_group(&a2).await }).await.is_err(), "ended once");
    // A member deletes it: they leave and the chat goes.
    let c2 = cg.clone();
    cara.core.run(move |i| async move { i.delete_ended_group(&c2).await }).await.unwrap();
    let c2 = cg.clone();
    cara.wait("chat removed", move |n, v| n == "conversation_removed" && v["conversation_id"] == c2.as_str()).await;
}
