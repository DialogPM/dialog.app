//! Call links against a server that helps one of their members (engine/call_links.rs).
//!
//! Only the admins of a call link write its metadata, and the server is what enforces that. A
//! server that lets Bob, an ordinary participant, write it anyway must not thereby let him
//! decide what the group is for everyone else:
//!
//! - metadata without the call link does not turn the call link into an ordinary chat on the
//!   others' devices (it would show up among their chats, and its calls would ring them);
//! - metadata that says the call link was deleted does not take it off the others' lists:
//!   only an admin's word does, and Bob's "the metadata changed" is not one;
//! - the same help does not turn an ordinary group whose metadata only admins write into a
//!   call link for those who know it as a group;
//! - an admin still deletes the call link for everyone afterwards.
//!
//! Needs the server and direct access to its MySQL database, as tests/evil_server_audit.rs:
//! `scripts/test-e2e.sh --test evil_server_call_links`

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chat_core::content::CallLinkMeta;
use chat_core::engine::call_links::{CallLink, CreateCallLinkRequest};
use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};

const PASSWORD: &str = "correct horse battery";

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
    async fn register(name: &'static str) -> (Self, AccountInfo) {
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
        let c = Self { name, core, events, _dir: dir };
        let u = server();
        let r = c.core.run(move |i| async move { i.register(&u, PASSWORD, name).await }).await.unwrap();
        for _ in 0..300 {
            if c.events.0.lock().unwrap().iter().any(|(n, v)| n == "connection" && v.as_str() == Some("online")) {
                return (c, r.account);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{name}: never online");
    }

    /// The conversation of the group here, once the group reached this device; accepted.
    async fn group_conv(&self, gid: &str) -> String {
        let start = Instant::now();
        let conv = loop {
            let convs = self.core.run(|i| async move { i.list_conversations() }).await.unwrap();
            if let Some(c) = convs.into_iter().find(|c| c.group_id.as_deref() == Some(gid) && !c.title.is_empty()) {
                break c.id;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "{}: the group {gid} never arrived", self.name);
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        let id = conv.clone();
        let _ = self.core.run(move |i| async move { i.accept_conversation(&id).await }).await;
        conv
    }

    async fn is_call_link(&self, conv: &str) -> bool {
        let id = conv.to_string();
        self.core.run(move |i| async move { i.get_conversation(&id) }).await.unwrap().call_link
    }

    async fn description(&self, conv: &str) -> String {
        let id = conv.to_string();
        self.core.run(move |i| async move { i.group_info(&id) }).await.unwrap().description
    }

    async fn stored_call_link(&self, gid: &str) -> Option<CallLinkMeta> {
        let g = gid.to_string();
        self.core.run(move |i| async move { Ok(i.insecure_stored_call_link(&g)) }).await.unwrap()
    }

    async fn links(&self) -> Vec<CallLink> {
        self.core.run(|i| async move { i.list_call_links() }).await.unwrap()
    }

    /// Rewrites the group's metadata as a modified client would, and waits until `readers`
    /// have read it.
    async fn rewrite(&self, conv: &str, meta: Option<CallLinkMeta>, mark: &'static str, readers: &[(&Client, &str)]) {
        let c = conv.to_string();
        self.core.run(move |i| async move { i.insecure_write_call_link(&c, meta, mark).await }).await.unwrap();
        for (reader, conv) in readers {
            wait_until(&format!("{} reads the metadata '{mark}'", reader.name), || async { reader.description(conv).await == mark }).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn skip() -> bool {
    if server().is_empty() || std::env::var("CHATAPP_E2E_MYSQL").is_err() {
        eprintln!("CHATAPP_E2E_SERVER / CHATAPP_E2E_MYSQL not set, skipping");
        return true;
    }
    let _ = env_logger::builder().try_init();
    false
}

/// Runs SQL on the server's database (the attacker's position).
fn sql(query: &str) -> String {
    let args = std::env::var("CHATAPP_E2E_MYSQL").expect("CHATAPP_E2E_MYSQL");
    let out = std::process::Command::new("mysql")
        .args(args.split_whitespace())
        .args(["-N", "-B", "-e", query])
        .output()
        .expect("run mysql");
    assert!(out.status.success(), "mysql: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The server lets every member write the group's metadata, whatever its admins decided.
fn let_members_write(gid: &str) {
    assert_eq!(sql(&format!("SELECT only_admins_edit FROM chat_groups WHERE id = '{gid}'")), "1", "only admins write this group's metadata");
    sql(&format!("UPDATE chat_groups SET only_admins_edit = 0 WHERE id = '{gid}'"));
}

async fn wait_until<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let start = Instant::now();
    while !check().await {
        assert!(start.elapsed() < Duration::from_secs(60), "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_helped_by_the_server_does_not_decide_what_a_call_link_is() {
    if skip() {
        return;
    }
    let (ana, a) = Client::register("ana").await;
    let (bob, b) = Client::register("bob").await;
    let (cris, _) = Client::register("cris").await;
    let req = CreateCallLinkRequest { name: "Standup".into(), approval: false, expires_at: None };
    let cl = ana.core.run(move |i| async move { i.create_call_link(req).await }).await.unwrap();
    let (gid, link) = (cl.group_id.clone(), cl.link.clone().expect("the link"));
    for c in [&bob, &cris] {
        let l = link.clone();
        assert_eq!(c.core.run(move |i| async move { i.join_group_by_link(&l).await }).await.unwrap().status, "joined");
    }
    let (bob_conv, cris_conv) = (bob.group_conv(&gid).await, cris.group_conv(&gid).await);
    // Bob is a member the others take "the metadata changed" from.
    for c in [&ana, &cris] {
        wait_until("bob is known as a member", || async {
            let (g, id) = (gid.clone(), b.account_id.clone());
            c.core.run(move |i| async move { Ok(i.is_attested_member(&g, &id)) }).await.unwrap()
        })
        .await;
    }
    let readers = [(&ana, cl.conversation_id.as_str()), (&cris, cris_conv.as_str())];
    let real = CallLinkMeta { created_by: a.account_id.clone(), expires_at: None, deleted: false };

    // An honest server refuses Bob: only admins write a call link's metadata.
    let c = bob_conv.clone();
    assert!(
        bob.core.run(move |i| async move { i.insecure_write_call_link(&c, None, "refused").await }).await.is_err(),
        "the server let a participant write a call link's metadata"
    );
    let_members_write(&gid);

    // --- metadata without the call link: it stays a call link ------------------------------
    bob.rewrite(&bob_conv, None, "no call link", &readers).await;
    for (c, conv) in readers {
        assert!(c.is_call_link(conv).await, "{}: the call link became an ordinary chat", c.name);
        assert_eq!(c.stored_call_link(&gid).await, Some(real.clone()), "{}", c.name);
        assert_eq!(c.links().await.len(), 1, "{}: the call link left the list", c.name);
    }

    // --- "deleted", and another creator: neither counts on a member's word -------------------
    let deleted = CallLinkMeta { deleted: true, ..real.clone() };
    bob.rewrite(&bob_conv, Some(deleted), "deleted by bob", &readers).await;
    let mine = CallLinkMeta { created_by: b.account_id.clone(), expires_at: None, deleted: true };
    bob.rewrite(&bob_conv, Some(mine), "bob's own", &readers).await;
    for (c, conv) in readers {
        assert_eq!(c.stored_call_link(&gid).await, Some(real.clone()), "{}: a participant changed the call link", c.name);
        assert_eq!(c.links().await.len(), 1, "{}: a participant deleted the call link", c.name);
        assert!(c.is_call_link(conv).await);
    }

    // --- an admin's deletion still reaches everyone ----------------------------------------
    let conv = cl.conversation_id.clone();
    ana.core.run(move |i| async move { i.delete_call_link(&conv).await }).await.unwrap();
    assert!(ana.links().await.is_empty());
    wait_until("the admin's deletion reaches cris", || async { cris.links().await.is_empty() }).await;
    assert!(cris.is_call_link(&cris_conv).await, "a deleted call link does not come back as a chat");
}

/// An ordinary group whose metadata only admins write (so its metadata looks like a call
/// link's could) stays a group for those who know it as one, when the server lets a member
/// write a call link into it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_helped_by_the_server_does_not_hide_a_group_as_a_call_link() {
    if skip() {
        return;
    }
    let (ana, a) = Client::register("ana").await;
    let (bob, b) = Client::register("bob").await;
    let (cris, c) = Client::register("cris").await;
    for other in [&b, &c] {
        let n = other.number.clone();
        ana.core.run(move |i| async move { i.add_contact_by_number(&n, None).await }).await.unwrap();
    }
    let req: CreateGroupRequest = serde_json::from_value(json!({
        "name": "Team", "member_account_ids": [b.account_id, c.account_id], "settings": { "only_admins_edit": true }
    }))
    .unwrap();
    let group = ana.core.run(move |i| async move { i.create_group(req).await }).await.unwrap();
    let gid = group.group_id.clone().unwrap();
    let (bob_conv, cris_conv) = (bob.group_conv(&gid).await, cris.group_conv(&gid).await);
    let readers = [(&ana, group.id.as_str()), (&cris, cris_conv.as_str())];
    let_members_write(&gid);
    let forged = CallLinkMeta { created_by: a.account_id.clone(), expires_at: None, deleted: true };
    bob.rewrite(&bob_conv, Some(forged), "hidden by bob", &readers).await;
    // The server says again that only admins write it, and has everyone read it once more.
    sql(&format!("UPDATE chat_groups SET only_admins_edit = 1 WHERE id = '{gid}'"));
    for (c, conv) in readers {
        let g = gid.clone();
        c.core.run(move |i| async move { i.sync_group(&g, None).await }).await.unwrap();
        assert!(!c.is_call_link(conv).await, "{}: the group was hidden from the chats as a call link", c.name);
        assert_eq!(c.stored_call_link(&gid).await, None, "{}", c.name);
    }
}
