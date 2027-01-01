//! Call links end to end against a real server (engine/call_links.rs): creating one gives a
//! link that leads to its call, not to a chat; with "approve new participants" whoever opens
//! it waits in the lobby until an admin lets them in or turns them away; the turned away cannot
//! ask again with that link but can with the next one; the call starts in it; an admin changes
//! the expiry and deletes it, which takes it off everyone's list.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8080 cargo test -p chat-core --test e2e_call_links -- --nocapture`

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::engine::call_links::{CallLink, CreateCallLinkRequest, UpdateCallLinkRequest, MAX_PEOPLE};
use chat_core::engine::GroupCallStartRequest;
use chat_core::error::ErrorCode;
use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::Value;

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);

impl EventSink for Events {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

struct Client {
    name: String,
    core: Core,
    events: Arc<Events>,
    account: AccountInfo,
    _dir: tempfile::TempDir,
}

impl Client {
    async fn new(name: &str) -> Self {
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
        let u = server();
        let r = core.run(move |i| async move { i.register(&u, "correct horse battery", "test device").await }).await.unwrap();
        let c = Self { name: name.to_string(), core, events, account: r.account, _dir: dir };
        c.wait_event("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
        c
    }

    async fn wait_event(&self, what: &str, pred: impl Fn(&str, &Value) -> bool) -> Value {
        for _ in 0..300 {
            if let Some((_, v)) = self.events.0.lock().unwrap().iter().find(|(n, v)| pred(n, v)) {
                return v.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}", self.name);
    }

    async fn join(&self, link: &str) -> chat_core::error::Result<chat_core::engine::invites::JoinResult> {
        let l = link.to_string();
        self.core.run(move |i| async move { i.join_group_by_link(&l).await }).await
    }

    /// What the server answers to a lookup of the link, as a modified client would read it.
    async fn raw_lookup(&self, link: &str) -> Value {
        let (token, _) = chat_core::crypto::invite_keys(&chat_core::engine::invites::parse_invite_link(link).unwrap());
        let body = serde_json::json!({ "token": chat_core::crypto::b64(token) });
        self.core.run(move |i| async move { i.session()?.api.post("/v1/invites/lookup", &body).await }).await.unwrap()
    }

    async fn links(&self) -> Vec<CallLink> {
        self.core.run(|i| async move { i.list_call_links() }).await.unwrap()
    }

    /// Waits until the call links listed here say so.
    async fn wait_links(&self, what: &str, pred: impl Fn(&[CallLink]) -> bool) -> Vec<CallLink> {
        for _ in 0..300 {
            let l = self.links().await;
            if pred(&l) {
                return l;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}", self.name);
    }

    async fn preview(&self, link: &str) -> chat_core::engine::invites::InvitePreview {
        let l = link.to_string();
        self.core.run(move |i| async move { i.preview_group_invite(&l).await }).await.unwrap()
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn call_links() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let ana = Client::new("ana").await;
    let bob = Client::new("bob").await;
    let cris = Client::new("cris").await;

    // --- create: a group of one, its link, approval on ------------------------------------------
    let bad = CreateCallLinkRequest { name: "x".into(), approval: true, expires_at: Some(now_ms() - 1000) };
    assert!(ana.core.run(move |i| async move { i.create_call_link(bad).await }).await.is_err(), "an expiry in the past");
    let req = CreateCallLinkRequest { name: "Standup".into(), approval: true, expires_at: None };
    let cl = ana.core.run(move |i| async move { i.create_call_link(req).await }).await.unwrap();
    assert_eq!(cl.name, "Standup");
    assert!(cl.mine && cl.admin && cl.approval && cl.link_on && !cl.expired);
    assert_eq!((cl.member_count, cl.max_people, cl.expires_at), (1, MAX_PEOPLE, None));
    let link = cl.link.clone().expect("the creator has the link");
    assert_eq!(ana.links().await.len(), 1);
    // Not a chat: the conversation says it is a call link.
    let cid = cl.conversation_id.clone();
    let conv = ana.core.run(move |i| async move { i.get_conversation(&cid) }).await.unwrap();
    assert!(conv.call_link);

    // --- the lobby: Bob and Cris ask, Ana lets Bob in and turns Cris away ------------------------
    let p = bob.preview(&link).await;
    assert_eq!(p.name, "Standup");
    assert!(p.approval && !p.is_member);
    assert!(!p.call_link.as_ref().expect("the link says it is a call link").ended);
    assert_eq!(bob.join(&link).await.unwrap().status, "requested");
    assert_eq!(cris.join(&link).await.unwrap().status, "requested");
    assert!(bob.preview(&link).await.requested);
    let conv = cl.conversation_id.clone();
    let requests = ana.core.run(move |i| async move { i.group_join_requests(&conv).await }).await.unwrap();
    assert_eq!(requests.len(), 2);
    let (conv, cris_id) = (cl.conversation_id.clone(), cris.account.account_id.clone());
    ana.core.run(move |i| async move { i.reject_join_request(&conv, &cris_id).await }).await.unwrap();
    let (conv, bob_id) = (cl.conversation_id.clone(), bob.account.account_id.clone());
    ana.core.run(move |i| async move { i.approve_join_request(&conv, &bob_id).await }).await.unwrap();
    let bob_links = bob.wait_links("let in", |l| l.len() == 1).await;
    assert_eq!(bob_links[0].name, "Standup");
    assert!(!bob_links[0].admin && bob_links[0].link.is_none(), "participants do not hand out the link");
    // Turned away: not with this link.
    let p = cris.preview(&link).await;
    assert!(p.banned && !p.requested);
    assert_eq!(cris.join(&link).await.unwrap_err().code, ErrorCode::Banned);
    // The blob of a link with approval has no key in it, and the apps need it to say so.
    let raw = cris.raw_lookup(&link).await;
    assert!(raw["banned"] == true && raw["approval"] == true && raw["blob"].is_string(), "the blob stays: {raw}");

    // --- the call ------------------------------------------------------------------------------
    let conv = cl.conversation_id.clone();
    let call = ana
        .core
        .run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: conv, video: false, sfu: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    assert!(call.joined);
    let conv = cl.conversation_id.clone();
    ana.core.run(move |i| async move { i.group_call_leave(&conv) }).await.unwrap();

    // --- a new link: the old one stops working, the turned away may ask again --------------------
    let conv = cl.conversation_id.clone();
    let reset = ana.core.run(move |i| async move { i.reset_call_link(&conv).await }).await.unwrap();
    let new_link = reset.link.clone().expect("a new link");
    assert_ne!(new_link, link);
    assert!(cris.join(&link).await.is_err(), "the replaced link lets nobody in");
    let p = cris.preview(&new_link).await;
    assert!(!p.banned, "a new link: whoever was turned away may ask again");
    assert_eq!(cris.join(&new_link).await.unwrap().status, "requested");

    // --- expiry, then deleting it ------------------------------------------------------------------
    let until = now_ms() + 3_600_000;
    let req = UpdateCallLinkRequest { conversation_id: cl.conversation_id.clone(), name: None, approval: Some(false), expires_at: Some(until), clear_expiry: false };
    let changed = ana.core.run(move |i| async move { i.update_call_link(req).await }).await.unwrap();
    assert_eq!(changed.expires_at, Some(until));
    assert!(!changed.approval);
    bob.wait_links("the expiry", |l| l.first().is_some_and(|c| c.expires_at == Some(until))).await;
    let conv = cl.conversation_id.clone();
    ana.core.run(move |i| async move { i.delete_call_link(&conv).await }).await.unwrap();
    assert!(ana.links().await.is_empty());
    bob.wait_links("deleted", |l| l.is_empty()).await;
    assert!(cris.join(&new_link).await.is_err(), "a deleted call link lets nobody in");
}

/// A call link anyone may enter keeps its link when somebody is removed: the server gives that
/// account no blob (it holds the group's new key) and it does not get back in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_participant_gets_nothing_from_the_link() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let ana = Client::new("ana").await;
    let bob = Client::new("bob").await;
    let cris = Client::new("cris").await;
    let req = CreateCallLinkRequest { name: "Open room".into(), approval: false, expires_at: None };
    let cl = ana.core.run(move |i| async move { i.create_call_link(req).await }).await.unwrap();
    let link = cl.link.clone().unwrap();
    assert!(bob.raw_lookup(&link).await["blob"].is_string());
    assert_eq!(bob.join(&link).await.unwrap().status, "joined");
    let (conv, id) = (cl.conversation_id.clone(), bob.account.account_id.clone());
    ana.core.run(move |i| async move { i.remove_group_member(&conv, &id).await }).await.unwrap();

    let raw = bob.raw_lookup(&link).await;
    assert!(raw["banned"] == true && raw["blob"].is_null(), "no blob for a banned account: {raw}");
    let p = bob.preview(&link).await;
    assert!(p.banned && !p.is_member);
    assert_eq!(p.name, "Open room", "what this device already knew");
    assert!(p.call_link.is_some());
    assert_eq!(bob.join(&link).await.unwrap_err().code, ErrorCode::Banned);
    // Nothing changes for anyone else.
    let raw = cris.raw_lookup(&link).await;
    assert!(raw["banned"] == false && raw["blob"].is_string());
    assert_eq!(cris.join(&link).await.unwrap().status, "joined");
}
