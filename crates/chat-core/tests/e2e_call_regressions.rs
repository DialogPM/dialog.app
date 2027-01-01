//! Calls, call links and the call log against a real server: things that went wrong once and
//! must not again.
//!
//! * A member of an ordinary group writes a call link into its metadata: the group stays a
//!   chat for everyone, and its calls ring (engine/call_links.rs, `meta_read`).
//! * A group call answered, or declined, on one of our devices is not a missed call on the
//!   other (engine/group_calls.rs, `history_value`).
//! * A presence that says "ring" in a call link's call rings nobody (the receiver decides).
//! * A call that goes unanswered after the Calls tab was opened counts as unseen
//!   (engine/call_log.rs, `CallRow::unseen`).
//! * A request to join a call link that was withdrawn or turned down leaves no call link behind.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8080 cargo test -p chat-core --features insecure-test-hooks --test e2e_call_regressions`

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chat_core::content::{CallLinkMeta, CallSignal, Content};
use chat_core::engine::call_links::{CallLink, CreateCallLinkRequest};
use chat_core::engine::{CallLogEntry, CallLogRequest, GroupCallInfo, GroupCallJoinRequest, GroupCallStartRequest, RecordCallRequest};
use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};

const PASSWORD: &str = "Call-regressions-1";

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
    fn start(name: &'static str) -> Self {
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
        Self { name, core, events, _dir: dir }
    }

    /// A new account on a new device.
    async fn register(name: &'static str) -> (Self, AccountInfo) {
        let c = Self::start(name);
        let u = server();
        let r = c.core.run(move |i| async move { i.register(&u, PASSWORD, name).await }).await.unwrap();
        c.wait_online().await;
        (c, r.account)
    }

    /// Another device of `account`.
    async fn login(name: &'static str, account: &AccountInfo) -> Self {
        let c = Self::start(name);
        let (u, n) = (server(), account.number.clone());
        c.core.run(move |i| async move { i.login(&u, &n, PASSWORD, name, None).await }).await.unwrap();
        c.wait_online().await;
        c
    }

    async fn wait_online(&self) {
        self.wait_event("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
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

    fn saw(&self, pred: impl Fn(&str, &Value) -> bool) -> bool {
        self.events.0.lock().unwrap().iter().any(|(n, v)| pred(n, v))
    }

    async fn wait_message(&self, text: &str) {
        let t = text.to_string();
        self.wait_event(&format!("message '{text}'"), move |n, v| n == "message" && v["message"]["text"].as_str() == Some(t.as_str())).await;
    }

    async fn send_text(&self, conv: &str, text: &str) {
        let req: SendMessageRequest = serde_json::from_value(json!({ "conversation_id": conv, "text": text })).unwrap();
        self.core.run(move |i| async move { i.send_message(req).await }).await.unwrap();
    }

    async fn add_contact(&self, other: &AccountInfo) {
        let n = other.number.clone();
        self.core.run(move |i| async move { i.add_contact_by_number(&n, None).await }).await.unwrap();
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
        // Already accepted on another of our devices, perhaps: either way it is afterwards.
        let _ = self.core.run(move |i| async move { i.accept_conversation(&id).await }).await;
        conv
    }

    async fn conversation(&self, conv: &str) -> Conversation {
        let id = conv.to_string();
        self.core.run(move |i| async move { i.get_conversation(&id) }).await.unwrap()
    }

    async fn description(&self, conv: &str) -> String {
        let id = conv.to_string();
        self.core.run(move |i| async move { i.group_info(&id) }).await.unwrap().description
    }

    /// What this device keeps as the group's call link.
    async fn stored_call_link(&self, gid: &str) -> Option<CallLinkMeta> {
        let g = gid.to_string();
        self.core.run(move |i| async move { Ok(i.insecure_stored_call_link(&g)) }).await.unwrap()
    }

    async fn links(&self) -> Vec<CallLink> {
        self.core.run(|i| async move { i.list_call_links() }).await.unwrap()
    }

    async fn join_link(&self, link: &str) -> String {
        let l = link.to_string();
        self.core.run(move |i| async move { i.join_group_by_link(&l).await }).await.unwrap().status
    }

    async fn start_call(&self, conv: &str) -> chat_core::Result<GroupCallInfo> {
        let conv = conv.to_string();
        self.core.run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: conv, video: false, sfu: false, sfu_capable: false, ..Default::default() }).await }).await
    }

    async fn leave_call(&self, conv: &str) {
        let conv = conv.to_string();
        self.core.run(move |i| async move { i.group_call_leave(&conv) }).await.unwrap();
    }

    async fn call_state(&self, conv: &str) -> Option<GroupCallInfo> {
        let conv = conv.to_string();
        self.core.run(move |i| async move { i.group_call_state(&conv) }).await.unwrap()
    }

    async fn wait_ring(&self, call_id: &str) {
        let id = call_id.to_string();
        self.wait_event("the ring", move |n, v| is_call(n, v, &id) && v["ringing"] == true).await;
    }

    async fn wait_call_over(&self, call_id: &str) {
        let id = call_id.to_string();
        self.wait_event("the end of the call", move |n, v| is_call(n, v, &id) && v["ended"] == true).await;
    }

    async fn log(&self) -> Vec<CallLogEntry> {
        self.core.run(|i| async move { i.call_log(CallLogRequest::default()) }).await.unwrap()
    }

    async fn unseen(&self) -> i64 {
        self.core.run(|i| async move { i.call_log_unseen() }).await.unwrap().unseen
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn skip() -> bool {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return true;
    }
    let _ = env_logger::builder().try_init();
    false
}

fn is_call(n: &str, v: &Value, call_id: &str) -> bool {
    n == "group_call" && v["call_id"].as_str() == Some(call_id)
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

/// Bob, an ordinary member of Ana's group (where, as in any group by default, every member may
/// edit the group's info), rewrites its metadata with a call link that names Ana as its creator
/// and says it was deleted. Taken at its word, every device would treat the group as a deleted
/// call link: gone from the chats, not among the call links, and no call could start in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_member_cannot_turn_a_group_into_a_call_link() {
    if skip() {
        return;
    }
    let (ana, a) = Client::register("ana").await;
    let (bob, b) = Client::register("bob").await;
    let (cris, c) = Client::register("cris").await;
    let (dan, d) = Client::register("dan").await;
    for other in [&b, &c, &d] {
        ana.add_contact(other).await;
    }
    let req: CreateGroupRequest = serde_json::from_value(json!({ "name": "Team", "member_account_ids": [b.account_id, c.account_id] })).unwrap();
    let group = ana.core.run(move |i| async move { i.create_group(req).await }).await.unwrap();
    let gid = group.group_id.clone().unwrap();
    let (bob_conv, cris_conv) = (bob.group_conv(&gid).await, cris.group_conv(&gid).await);
    // Everyone's sender keys reach everyone (group calls are announced with them).
    bob.send_text(&bob_conv, "hi from bob").await;
    ana.wait_message("hi from bob").await;
    cris.wait_message("hi from bob").await;
    ana.send_text(&group.id, "hi from ana").await;
    cris.wait_message("hi from ana").await;

    let forged = CallLinkMeta { created_by: a.account_id.clone(), expires_at: None, deleted: true };
    let (conv, meta) = (bob_conv.clone(), forged.clone());
    bob.core.run(move |i| async move { i.insecure_write_call_link(&conv, Some(meta), "rewritten by bob").await }).await.unwrap();
    // The others read the rewritten metadata (its description shows that they did).
    for (cl, conv) in [(&ana, &group.id), (&cris, &cris_conv)] {
        wait_until("the rewritten metadata is read", || async { cl.description(conv).await == "rewritten by bob" }).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    for (cl, conv) in [(&ana, &group.id), (&cris, &cris_conv), (&bob, &bob_conv)] {
        assert!(!cl.conversation(conv).await.call_link, "{}: the group was hidden from the chats as a call link", cl.name);
        assert_eq!(cl.stored_call_link(&gid).await, None, "{}: a member's call link was stored for an ordinary group", cl.name);
    }

    // Someone added afterwards reads the forged metadata as the first thing about the group.
    let (conv, dan_id) = (group.id.clone(), d.account_id.clone());
    ana.core.run(move |i| async move { i.add_group_members(&conv, vec![dan_id]).await }).await.unwrap();
    let dan_conv = dan.group_conv(&gid).await;
    wait_until("dan reads the metadata", || async { dan.description(&dan_conv).await == "rewritten by bob" }).await;
    assert!(!dan.conversation(&dan_conv).await.call_link, "dan: a group whose metadata any member writes was taken for a call link");
    assert_eq!(dan.stored_call_link(&gid).await, None);

    // Its calls start and ring as before.
    let call = ana.start_call(&group.id).await.expect("a call starts in the group");
    cris.wait_ring(&call.call_id).await;
    ana.leave_call(&group.id).await;
}

/// Ana calls the group; we answer on the phone. On the desktop, which rang too, the call is an
/// answered one in the log, not a missed one with a badge. A call declined on the phone is
/// declined on both. One that nobody takes is still missed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_group_call_taken_on_another_device_is_not_missed() {
    if skip() {
        return;
    }
    let (phone, me) = Client::register("phone").await;
    let (ana, _a) = Client::register("ana").await;
    let desktop = Client::login("desktop", &me).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    ana.add_contact(&me).await;
    let req: CreateGroupRequest = serde_json::from_value(json!({ "name": "Calls", "member_account_ids": [me.account_id] })).unwrap();
    let group = ana.core.run(move |i| async move { i.create_group(req).await }).await.unwrap();
    let gid = group.group_id.clone().unwrap();
    let (phone_conv, desktop_conv) = (phone.group_conv(&gid).await, desktop.group_conv(&gid).await);
    phone.send_text(&phone_conv, "hi from the phone").await;
    ana.wait_message("hi from the phone").await;
    ana.send_text(&group.id, "hi from ana").await;
    phone.wait_message("hi from ana").await;
    desktop.wait_message("hi from ana").await;

    // --- answered on the phone -------------------------------------------------------------
    let call = ana.start_call(&group.id).await.unwrap().call_id;
    phone.wait_ring(&call).await;
    desktop.wait_ring(&call).await;
    let (conv, id) = (phone_conv.clone(), call.clone());
    phone
        .core
        .run(move |i| async move { i.group_call_join(GroupCallJoinRequest { conversation_id: conv, call_id: id, video: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    wait_until("the desktop sees the phone in the call", || async {
        desktop.call_state(&desktop_conv).await.is_some_and(|s| !s.ringing && s.participants.len() == 2)
    })
    .await;
    phone.leave_call(&phone_conv).await;
    ana.leave_call(&group.id).await;
    desktop.wait_call_over(&call).await;
    phone.wait_call_over(&call).await;
    for d in [&desktop, &phone] {
        let log = d.log().await;
        assert_eq!(log.len(), 1, "{}: one call so far", d.name);
        assert_eq!(log[0].direction, "incoming", "{}: a call answered on one of our devices is logged as {}", d.name, log[0].direction);
        assert!(log[0].group && !log[0].unseen);
        assert_eq!(d.unseen().await, 0, "{}: an answered call counts as a missed one", d.name);
    }

    // --- declined on the phone -------------------------------------------------------------
    let call = ana.start_call(&group.id).await.unwrap().call_id;
    phone.wait_ring(&call).await;
    desktop.wait_ring(&call).await;
    let conv = phone_conv.clone();
    phone.core.run(move |i| async move { i.group_call_decline(&conv) }).await.unwrap();
    wait_until("the desktop stops ringing", || async { desktop.call_state(&desktop_conv).await.is_some_and(|s| !s.ringing) }).await;
    ana.leave_call(&group.id).await;
    desktop.wait_call_over(&call).await;
    phone.wait_call_over(&call).await;
    for d in [&desktop, &phone] {
        let log = d.log().await;
        assert_eq!(log[0].direction, "declined", "{}: a declined call is logged as {}", d.name, log[0].direction);
        assert_eq!(d.unseen().await, 0, "{}: a declined call counts as a missed one", d.name);
    }

    // --- taken by nobody: that one is missed -----------------------------------------------
    let call = ana.start_call(&group.id).await.unwrap().call_id;
    phone.wait_ring(&call).await;
    desktop.wait_ring(&call).await;
    ana.leave_call(&group.id).await;
    desktop.wait_call_over(&call).await;
    phone.wait_call_over(&call).await;
    for d in [&desktop, &phone] {
        let log = d.log().await;
        assert_eq!((log[0].direction.as_str(), log[0].unseen), ("missed", true), "{}", d.name);
        assert_eq!(d.unseen().await, 1, "{}", d.name);
    }
}

/// In a call link nobody is rung: people come by the link when they mean to. Cris, who got in
/// with the link (no approval), announces a call in it with a client that says "ring" anyway.
/// The others see that a call is on; their devices do not ring.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_links_call_rings_nobody() {
    if skip() {
        return;
    }
    let (ana, a) = Client::register("ana").await;
    let (bob, b) = Client::register("bob").await;
    let (cris, c) = Client::register("cris").await;
    let req = CreateCallLinkRequest { name: "Open room".into(), approval: false, expires_at: None };
    let cl = ana.core.run(move |i| async move { i.create_call_link(req).await }).await.unwrap();
    let (gid, link) = (cl.group_id.clone(), cl.link.clone().expect("the link"));
    assert_eq!(bob.join_link(&link).await, "joined");
    assert_eq!(cris.join_link(&link).await, "joined");
    let bob_conv = bob.group_conv(&gid).await;
    assert!(bob.conversation(&bob_conv).await.call_link);
    // Cris is a member the others accept signals from.
    for cl in [&ana, &bob] {
        wait_until("cris is known as a member", || async {
            let (g, id) = (gid.clone(), c.account_id.clone());
            cl.core.run(move |i| async move { Ok(i.is_attested_member(&g, &id)) }).await.unwrap()
        })
        .await;
    }

    let call_id = chat_core::util::new_id();
    let join = Content::Call(CallSignal {
        call_id: call_id.clone(),
        kind: "group_join".into(),
        data: json!({ "ring": true, "video": false }),
        target_device: None,
        group_id: Some(gid.clone()),
    });
    for to in [a.account_id.clone(), b.account_id.clone()] {
        let j = join.clone();
        cris.core.run(move |i| async move { i.send_to_account(&to, &j, false).await }).await.unwrap();
    }
    for (cl, conv) in [(&ana, &cl.conversation_id), (&bob, &bob_conv)] {
        let id = call_id.clone();
        cl.wait_event("the call shows as in progress", move |n, v| is_call(n, v, &id)).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let id = call_id.clone();
        assert!(!cl.saw(move |n, v| is_call(n, v, &id) && v["ringing"] == true), "{}: a call link's call rang", cl.name);
        let state = cl.call_state(conv).await.expect("the call is in progress");
        assert_eq!(state.call_id, call_id);
        assert!(!state.ringing, "{}: a call link's call rings", cl.name);
    }
}

/// Bob's call rings while the Calls tab is open (which marks the log as seen) and goes
/// unanswered afterwards. Its entry carries the time the call started, before the log was
/// seen; it is a new missed call all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_missed_after_the_log_was_seen_counts() {
    if skip() {
        return;
    }
    let (me, _) = Client::register("me").await;
    let (_bob, b) = Client::register("bob").await;
    me.add_contact(&b).await;
    let id = b.account_id.clone();
    let conv = me.core.run(move |i| async move { i.open_direct_conversation(&id).await }).await.unwrap().id;

    let rang_at = chat_core::util::now_ms() - 20_000;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(me.core.run(|i| async move { i.call_log_mark_seen() }).await.unwrap().unseen, 0);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let req: RecordCallRequest = serde_json::from_value(json!({
        "conversation_id": conv, "call_id": "late-missed-1", "caller_account_id": b.account_id,
        "status": "missed", "duration_ms": 0, "started_at": rang_at
    }))
    .unwrap();
    me.core.run(move |i| async move { i.record_call(req) }).await.unwrap();
    assert_eq!(me.unseen().await, 1, "a call that went unanswered after the log was seen has no badge");
    let log = me.log().await;
    assert_eq!((log.len(), log[0].direction.as_str(), log[0].unseen), (1, "missed", true));
    // Seen now; and it stays seen.
    assert_eq!(me.core.run(|i| async move { i.call_log_mark_seen() }).await.unwrap().unseen, 0);
    assert!(!me.log().await[0].unseen);
}

/// Asking to join a call link remembers that its group is a call link (so that it is not
/// listed as a chat the moment an admin lets us in). Withdrawing the request, or being turned
/// away, forgets it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_that_ended_leaves_no_call_link_behind() {
    if skip() {
        return;
    }
    let (ana, _) = Client::register("ana").await;
    let (bob, _) = Client::register("bob").await;
    let (cris, c) = Client::register("cris").await;
    let req = CreateCallLinkRequest { name: "Lobby".into(), approval: true, expires_at: None };
    let cl = ana.core.run(move |i| async move { i.create_call_link(req).await }).await.unwrap();
    let (gid, link) = (cl.group_id.clone(), cl.link.clone().expect("the link"));
    assert_eq!(bob.join_link(&link).await, "requested");
    assert_eq!(cris.join_link(&link).await, "requested");
    assert!(bob.stored_call_link(&gid).await.is_some() && cris.stored_call_link(&gid).await.is_some());

    // Bob changes his mind.
    let g = gid.clone();
    bob.core.run(move |i| async move { i.cancel_join_request(&g).await }).await.unwrap();
    assert_eq!(bob.stored_call_link(&gid).await, None, "bob: the call link of a withdrawn request stayed");

    // Cris is turned away; nobody tells him, he sees it when he looks at the link again.
    let (conv, cris_id) = (cl.conversation_id.clone(), c.account_id.clone());
    ana.core.run(move |i| async move { i.reject_join_request(&conv, &cris_id).await }).await.unwrap();
    let l = link.clone();
    let p = cris.core.run(move |i| async move { i.preview_group_invite(&l).await }).await.unwrap();
    assert!(!p.requested && !p.is_member);
    assert_eq!(cris.stored_call_link(&gid).await, None, "cris: the call link of a refused request stayed");
    assert!(bob.links().await.is_empty() && cris.links().await.is_empty());
    assert_eq!(ana.links().await.len(), 1);
}
