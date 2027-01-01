//! Regression tests for the findings of the audit of 17 December 2026
//! (security-audit/2026-12-17-audit-skill-raport-brut.md) that concern the core. Each one plays
//! the attacker described in the finding: a server that edits its own database, or a group
//! member running a modified client.
//!
//! - F-5dfd10c530: the server names an ordinary account (a contact, or our own) a bot, so that
//!   what we write to it would go to the server as text;
//! - F-3fe3288575: the server replaces the encrypted settings of a private group (v2) with a
//!   blob that does not decrypt, to have the group's rules read as "none";
//! - F-302c925695: a member announces a group call under an id picked by hand to sort before
//!   the id of the call in progress, to end that call for everyone;
//! - X-400150f996: a member hands someone not yet in the group a member list naming itself
//!   the only admin, so that the real admins are ignored once they add that person;
//! - F-d5303bbc07: the server changes a (v1) group's rules (timer, who writes, hidden member
//!   list) without any admin;
//! - F-29afe56480: someone who holds the link of a group that needs an admin's approval, and
//!   whom the server lists as a member, announces a join by link;
//! - F-8bdbec5233: a member added later asks for a message sent before they joined.
//!
//! Needs the server and direct access to its MySQL database, as tests/evil_server_audit.rs:
//! `scripts/test-e2e.sh --test evil_server_audit_2026_12_17`

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::content::{AttestedMember, CallSignal, Content, GroupChange, GroupControl};
use chat_core::engine::{GroupCallJoinRequest, GroupCallStartRequest};
use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};

const DB_KEY: [u8; 32] = [7u8; 32];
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
    dir: Arc<tempfile::TempDir>,
}

impl Client {
    fn new(name: &'static str) -> Self {
        Self::at(name, Arc::new(tempfile::tempdir().unwrap()))
    }

    fn at(name: &'static str, dir: Arc<tempfile::TempDir>) -> Self {
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: DB_KEY,
            default_server_url: server(),
            platform: "cli".into(),
            events: events.clone(),
        })
        .unwrap();
        Self { name, core, events, dir }
    }

    /// Stops the engine (the app is closed); `start_again` brings it back on the same data.
    async fn stop(self) -> (&'static str, Arc<tempfile::TempDir>) {
        self.core.run(|i| async move { i.stop_background(); Ok(()) }).await.unwrap();
        let (name, dir) = (self.name, self.dir.clone());
        drop(self);
        tokio::time::sleep(Duration::from_millis(800)).await;
        (name, dir)
    }

    async fn start_again((name, dir): (&'static str, Arc<tempfile::TempDir>)) -> Self {
        let c = Self::at(name, dir);
        // The local data is locked with the account password.
        if c.core.run(|i| async move { Ok(i.app_state().status) }).await.unwrap() == "locked" {
            c.core.run(|i| async move { i.unlock(PASSWORD).await }).await.unwrap();
        }
        c.wait_online().await;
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

    async fn wait_message(&self, text: &str) -> Value {
        let t = text.to_string();
        self.wait_event(&format!("message '{text}'"), move |n, v| {
            n == "message" && v["message"]["text"].as_str() == Some(t.as_str())
        })
        .await["message"]
            .clone()
    }

    fn saw(&self, pred: impl Fn(&str, &Value) -> bool) -> bool {
        self.events.0.lock().unwrap().iter().any(|(n, v)| pred(n, v))
    }

    fn saw_message(&self, text: &str) -> bool {
        self.saw(|n, v| n == "message" && v["message"]["text"].as_str() == Some(text))
    }

    async fn wait_online(&self) {
        self.wait_event("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
    }

    /// The first column of a query on this client's own database (what the app stored).
    async fn local(&self, query: &'static str, arg: &str) -> Vec<String> {
        let arg = arg.to_string();
        self.core
            .run(move |i| async move {
                let db = i.db.borrow();
                let mut st = db.conn.prepare(query).unwrap();
                let rows = st.query_map([arg], |r| r.get::<_, String>(0)).unwrap();
                Ok(rows.map(|r| r.unwrap()).collect())
            })
            .await
            .unwrap()
    }

    async fn is_bot(&self, account: &str) -> bool {
        let id = account.to_string();
        self.core.run(move |i| async move { Ok(i.is_bot(&id) || i.bot_info(&id)?.is_some()) }).await.unwrap()
    }

    async fn title(&self, conv: &str) -> String {
        let id = conv.to_string();
        self.core.run(move |i| async move { i.get_conversation(&id) }).await.unwrap().title
    }

    async fn group_info(&self, conv: &str) -> GroupInfo {
        let id = conv.to_string();
        self.core.run(move |i| async move { i.group_info(&id) }).await.unwrap()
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

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

async fn register(clients: &[&Client]) -> Vec<AccountInfo> {
    let mut accounts = Vec::new();
    for c in clients {
        let u = server();
        let r = c.core.run(move |i| async move { i.register(&u, PASSWORD, "test device").await }).await.unwrap();
        c.wait_online().await;
        accounts.push(r.account);
    }
    accounts
}

async fn try_send_text(c: &Client, conv: &str, text: &str) -> chat_core::Result<Message> {
    let req: SendMessageRequest = serde_json::from_value(json!({ "conversation_id": conv, "text": text })).unwrap();
    c.core.run(move |i| async move { i.send_message(req).await }).await
}

async fn send_text(c: &Client, conv: &str, text: &str) -> Message {
    try_send_text(c, conv, text).await.unwrap()
}

/// `a` adds `b` as a contact and opens the chat; returns a's conversation id.
async fn open_chat(a: &Client, b: &AccountInfo) -> String {
    let (num, id) = (b.number.clone(), b.account_id.clone());
    a.core.run(move |i| async move { i.add_contact_by_number(&num, None).await }).await.unwrap();
    a.core.run(move |i| async move { i.open_direct_conversation(&id).await }).await.unwrap().id
}

/// Alice and Bob write to each other: both hold a session and the other's identity key.
/// Returns (alice's conversation, bob's conversation).
async fn established_chat(alice: &Client, bob: &Client, bob_account: &AccountInfo) -> (String, String) {
    let conv = open_chat(alice, bob_account).await;
    send_text(alice, &conv, "hello bob").await;
    let bob_conv = bob.wait_message("hello bob").await["conversation_id"].as_str().unwrap().to_string();
    let bc = bob_conv.clone();
    bob.core.run(move |i| async move { i.accept_conversation(&bc).await }).await.unwrap();
    send_text(bob, &bob_conv, "hello alice").await;
    alice.wait_message("hello alice").await;
    (conv, bob_conv)
}

const BOT_ROW: &str = "SELECT account_id FROM bots WHERE account_id = ?1";
const CONTACT_NAME: &str = "SELECT COALESCE(profile_name, '') FROM contacts WHERE account_id = ?1";
const FORGED_NAME: &str = "Support Desk";

/// What the server has to do to pass `account` off as a bot to `victim`: a row in `bots`
/// under the account's id (`GET /v1/bots/<account>` then describes a bot, there is no other
/// check), and a started chat for the victim (`GET /v1/bot-chats` lists it, and the Bot API
/// delivers into it). Returns (the forged bot's username, its Bot API token, the chat id).
fn declare_bot(account: &str, victim: &str) -> (String, String, String) {
    let hex = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let username = format!("desk{}", &hex[..12]);
    // A token of the form the server issues (43 base64url characters for 32 bytes).
    let token = format!("{}A", &hex[..42]);
    let chat = uuid::Uuid::new_v4().simple().to_string();
    sql(&format!(
        "INSERT INTO bots (id, owner_account_id, username, name, about, commands, token_hash, created_at)
           VALUES ('{account}', '{account}', '{username}', '{FORGED_NAME}', 'forged', '[]', UNHEX(SHA2('{token}', 256)), {now});
         INSERT INTO bot_chats (bot_id, account_id, chat_id, active, created_at, updated_at)
           VALUES ('{account}', '{victim}', '{chat}', 1, {now}, {now});",
        now = now_ms()
    ));
    (username, token, chat)
}

/// The server writes as the forged bot through its own Bot API: an envelope of type 9 (plain
/// text) whose source is the account's id, for every device of the chat's account.
async fn bot_says(token: &str, chat: &str, text: &str) {
    let url = format!("{}/bot/{token}/sendMessage", server());
    let resp = reqwest::Client::new().post(url).json(&json!({ "chat_id": chat, "text": text })).send().await.unwrap();
    let status = resp.status().as_u16();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    assert_eq!(status, 200, "the server delivers as the forged bot: {body}");
}

/// F-5dfd10c530. Alice and Bob are ordinary accounts in an encrypted conversation. The server
/// declares Bob a bot: it answers `GET /v1/bots/<Bob>` with a bot, lists it among Alice's bot
/// chats, and delivers a bot message "from" Bob. A bot has no keys, so everything written to
/// one goes to the server as text: taking the server's word would move the conversation out of
/// end-to-end encryption. Alice must go on treating Bob as the account she holds keys for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f5dfd10c530_the_server_cannot_turn_a_contact_into_a_bot() {
    if skip() {
        return;
    }
    let (alice, bob) = (Client::new("alice"), Client::new("bob"));
    let acc = register(&[&alice, &bob]).await;
    let (a_id, b_id) = (acc[0].account_id.clone(), acc[1].account_id.clone());
    let (conv, bob_conv) = established_chat(&alice, &bob, &acc[1]).await;
    let name_before = alice.local(CONTACT_NAME, &b_id).await;
    let title_before = alice.title(&conv).await;
    assert_eq!(name_before.len(), 1, "bob is a contact of alice");

    let (username, token, chat) = declare_bot(&b_id, &a_id);
    // The attack is in place: asked about that bot, the server answers with Bob's account id
    // and a started chat.
    let found = alice.core.run(move |i| async move { i.bot_find(&username).await }).await.unwrap();
    assert_eq!((found.id.as_str(), found.state.as_str()), (b_id.as_str(), "active"), "the server presents Bob as a bot");

    // The ways the app learns of a bot without the user doing anything: a bot message (the
    // app asks the server who wrote it) and the list of bot chats (read when the app connects).
    bot_says(&token, &chat, "forged by the server").await;
    let alice = Client::start_again(alice.stop().await).await;
    // A message from the real Bob afterwards: once it arrives, the forged one was handled.
    send_text(&bob, &bob_conv, "marker").await;
    alice.wait_message("marker").await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    assert!(alice.local(BOT_ROW, &b_id).await.is_empty(), "alice stored Bob as a bot");
    assert!(!alice.is_bot(&b_id).await, "alice takes Bob for a bot");
    assert_eq!(alice.local(CONTACT_NAME, &b_id).await, name_before, "the server renamed alice's contact");
    assert_eq!(alice.title(&conv).await, title_before, "the conversation with Bob changed its title");
    assert!(!alice.saw_message("forged by the server"), "text from the server was shown as a message from Bob");
    // Nor when the user opens that "bot" (a link to it, a search by its username).
    let id = b_id.clone();
    let opened = alice.core.run(move |i| async move { i.bot_open(&id).await }).await;
    assert!(opened.is_err(), "Bob's conversation must not open as a bot's");
    assert!(alice.local(BOT_ROW, &b_id).await.is_empty() && !alice.is_bot(&b_id).await, "opening it made Bob a bot");

    // What Alice writes next still goes to Bob's devices, encrypted: Bob reads it, and the
    // server's table of messages for bots (where they are kept as text) holds nothing.
    let sent = try_send_text(&alice, &conv, "for bob's eyes only").await.expect("alice can still write to Bob");
    let got = bob.wait_message("for bob's eyes only").await;
    assert_eq!(got["id"].as_str(), Some(sent.id.as_str()));
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM bot_updates WHERE bot_id = '{b_id}'")), "0", "a message for Bob went to the server as text");
    assert_eq!(sql("SELECT COUNT(*) FROM bot_updates WHERE body LIKE '%eyes only%'"), "0", "the message is in the server's bot table");
}

/// F-5dfd10c530, our own account: the server declares Alice herself a bot. What a device
/// sends to its own account (the copies of sent messages for her other devices) would be
/// dropped as "not for bots". Alice's devices must go on syncing with each other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f5dfd10c530_the_server_cannot_turn_our_own_account_into_a_bot() {
    if skip() {
        return;
    }
    let (alice, bob) = (Client::new("alice"), Client::new("bob"));
    let acc = register(&[&alice, &bob]).await;
    let a_id = acc[0].account_id.clone();
    let (conv, _) = established_chat(&alice, &bob, &acc[1]).await;
    // A second device of Alice, which gets a copy of what the first one sends.
    let alice2 = Client::new("alice2");
    let u = server();
    let link = alice2.core.run(move |i| async move { i.link_create(&u, "second").await }).await.unwrap();
    let waiter = {
        let core = alice2.core.clone();
        tokio::spawn(async move { core.run(|i| async move { i.link_wait().await }).await })
    };
    alice.core.run(move |i| async move { i.link_approve(Some(&link)).await }).await.unwrap();
    waiter.await.unwrap().unwrap();
    alice2.wait_online().await;
    send_text(&alice, &conv, "copied before").await;
    alice2.wait_message("copied before").await;

    let (username, token, chat) = declare_bot(&a_id, &a_id);
    let found = alice.core.run(move |i| async move { i.bot_find(&username).await }).await.unwrap();
    assert_eq!(found.id, a_id, "the server presents Alice's own account as a bot");
    bot_says(&token, &chat, "forged by the server").await;
    let alice = Client::start_again(alice.stop().await).await;
    send_text(&bob, &conv_of(&bob, &a_id).await, "marker").await;
    alice.wait_message("marker").await;
    alice2.wait_message("marker").await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    for (who, c) in [("alice", &alice), ("alice2", &alice2)] {
        assert!(c.local(BOT_ROW, &a_id).await.is_empty(), "{who} stored her own account as a bot");
        assert!(!c.is_bot(&a_id).await, "{who} takes her own account for a bot");
        assert!(!c.saw_message("forged by the server"), "{who}: text from the server was shown as a message");
        assert!(!c.local(CONTACT_NAME, &a_id).await.contains(&FORGED_NAME.to_string()), "{who}: the server named her account");
    }
    // The devices still write to each other.
    send_text(&alice, &conv, "copied after").await;
    bob.wait_message("copied after").await;
    alice2.wait_message("copied after").await;
}

/// The conversation `c` has with `peer`.
async fn conv_of(c: &Client, peer: &str) -> String {
    let ids = c.local("SELECT id FROM conversations WHERE peer_account_id = ?1", peer).await;
    ids.into_iter().next().expect("a conversation with the peer")
}

async fn groups_v2() -> bool {
    let info: Value = reqwest::get(format!("{}/v1/info", server())).await.unwrap().json().await.unwrap();
    if info["groups_v2"].as_bool() != Some(true) {
        eprintln!("server without groups v2, skipping");
        return false;
    }
    true
}

/// Alice's private group (v2) with Bob, under rules worth protecting: a one-hour timer, only
/// admins write, the member list is hidden. Returns (alice's conversation, bob's conversation,
/// the group's id on the server in hex).
async fn guarded_group(alice: &Client, bob: &Client, acc: &[AccountInfo]) -> (String, String, String) {
    for (c, peer) in [(alice, &acc[1]), (bob, &acc[0])] {
        let n = peer.number.clone();
        c.core.run(move |i| async move { i.add_contact_by_number(&n, None).await }).await.unwrap();
    }
    let req: CreateGroupRequest = serde_json::from_value(json!({
        "name": "Guarded", "member_account_ids": [acc[1].account_id],
        "settings": { "disappearing_seconds": 3600, "only_admins_send": true, "hide_members": true },
    }))
    .unwrap();
    let g = alice.core.run(move |i| async move { i.create_group_v2(req).await }).await.unwrap();
    let info = alice.group_info(&g.id).await;
    assert!(guarded(&info.settings), "the group starts with its rules: {:?}", info.settings);
    let gid = info.group_id.clone();
    let server_id = alice.core.run(move |i| async move { i.group_v2_server_id(&gid) }).await.unwrap();
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM groups_v2 WHERE id = UNHEX('{server_id}')")), "1", "a v2 group on the server");
    let bob_conv = bob
        .wait_event("bob's group", |n, v| n == "conversation_updated" && v["title"].as_str() == Some("Guarded"))
        .await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut seen = false;
    for _ in 0..150 {
        if guarded(&bob.group_info(&bob_conv).await.settings) {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(seen, "bob read the group's rules");
    (g.id, bob_conv, server_id)
}

fn guarded(s: &GroupSettings) -> bool {
    s.disappearing_seconds == 3600 && s.only_admins_send && s.hide_members
}

/// The server puts bytes that do not decrypt in place of the group's encrypted settings (and
/// moves the revision on, so that the members look). Returns the blob in hex.
fn corrupt_settings(server_id: &str) -> String {
    let blob = "00".repeat(48);
    sql(&format!("UPDATE groups_v2 SET settings = X'{blob}', revision = revision + 1 WHERE id = UNHEX('{server_id}')"));
    blob
}

fn stored_settings(server_id: &str) -> String {
    sql(&format!("SELECT HEX(settings) FROM groups_v2 WHERE id = UNHEX('{server_id}')"))
}

/// F-3fe3288575. The server cannot read or forge a v2 group's settings, but it stores them:
/// it hands out a blob that does not decrypt. Read as "no rules", that would turn off the
/// disappearing timer, let every member write and show the hidden member list. A member who
/// syncs keeps the rules the device already knows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f3fe3288575_settings_that_do_not_decrypt_leave_the_known_rules_in_place() {
    if skip() || !groups_v2().await {
        return;
    }
    let (alice, bob) = (Client::new("alice"), Client::new("bob"));
    let acc = register(&[&alice, &bob]).await;
    let (conv, bob_conv, server_id) = guarded_group(&alice, &bob, &acc).await;
    corrupt_settings(&server_id);

    // Bob syncs the group now, and again when his app starts the next time; so does Alice.
    let gid = bob.group_info(&bob_conv).await.group_id;
    for (c, cv) in [(&bob, &bob_conv), (&alice, &conv)] {
        let g = gid.clone();
        c.core.run(move |i| async move { i.sync_group(&g, None).await }).await.unwrap();
        let s = c.group_info(cv).await.settings;
        assert!(guarded(&s), "{}: an unreadable blob from the server replaced the group's rules: {s:?}", c.name);
    }
    let bob = Client::start_again(bob.stop().await).await;
    bob.core.run(|i| async move { i.sync_all_groups().await; Ok(()) }).await.unwrap();
    let s = bob.group_info(&bob_conv).await.settings;
    assert!(guarded(&s), "after a restart the group's rules are gone: {s:?}");
    // The timer is still what new messages get, and the rule still binds Bob.
    assert_eq!(bob.local("SELECT CAST(disappearing_seconds AS TEXT) FROM conversations WHERE id = ?1", &bob_conv).await, ["3600"]);
    assert!(try_send_text(&bob, &bob_conv, "members may not write").await.is_err(), "only admins write in this group");
}

/// F-3fe3288575, the admin's side: a settings change is made on the rules as they are. With a
/// blob that does not decrypt, sealing "the defaults plus this one change" would sign away
/// every other rule in the admin's name, and the members would take it as her choice. The
/// change must fail, and nothing may be saved over the group.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f3fe3288575_an_admin_change_does_not_seal_defaults_over_unreadable_settings() {
    if skip() || !groups_v2().await {
        return;
    }
    let (alice, bob) = (Client::new("alice"), Client::new("bob"));
    let acc = register(&[&alice, &bob]).await;
    let (conv, bob_conv, server_id) = guarded_group(&alice, &bob, &acc).await;
    let blob = corrupt_settings(&server_id);
    let revision = sql(&format!("SELECT revision FROM groups_v2 WHERE id = UNHEX('{server_id}')"));

    // Alice (admin) changes one rule, the timer. Every other rule would be written back as
    // its default.
    let req: UpdateGroupRequest =
        serde_json::from_value(json!({ "conversation_id": conv, "settings": { "disappearing_seconds": 7200 } })).unwrap();
    let changed = alice.core.run(move |i| async move { i.update_group(req).await }).await;
    assert!(changed.is_err(), "a change on settings that cannot be read went through: {:?}", changed.map(|g| g.settings));
    assert_eq!(stored_settings(&server_id), blob, "alice sealed new settings over the ones she could not read");
    assert_eq!(sql(&format!("SELECT revision FROM groups_v2 WHERE id = UNHEX('{server_id}')")), revision, "the group was changed");
    let s = alice.group_info(&conv).await.settings;
    assert!(guarded(&s), "alice's own copy of the rules changed: {s:?}");
    // Bob was told nothing new: his rules stand too.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let s = bob.group_info(&bob_conv).await.settings;
    assert!(guarded(&s), "bob's copy of the rules changed: {s:?}");
}

/// F-302c925695. Between two group calls started at the same moment every device keeps the
/// one with the smaller id. A member (a modified client) uses that rule against a call in
/// progress: it announces a call under an id picked to sort before any real one ("-", "0",
/// the all-zero UUID). Such an id is not one a client makes (a random UUID v4 in lower case),
/// so the announcement is ignored and the call goes on.
///
/// Not covered here: a well-formed v4 id that happens to sort first. It wins only within
/// 30 s of the running call's start (GLARE_WINDOW_MS); a test against a real server would
/// have to wait that long to see it lose, so that rule is left to the unit test
/// `a_running_call_is_not_replaced` in engine/group_calls.rs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f302c925695_a_hand_picked_call_id_does_not_take_over_a_group_call() {
    if skip() {
        return;
    }
    let (ana, bob, cris) = (Client::new("ana"), Client::new("bob"), Client::new("cris"));
    let acc = register(&[&ana, &bob, &cris]).await;
    for peer in &acc[1..] {
        let n = peer.number.clone();
        ana.core.run(move |i| async move { i.add_contact_by_number(&n, None).await }).await.unwrap();
    }
    let req: CreateGroupRequest =
        serde_json::from_value(json!({ "name": "Call team", "member_account_ids": [acc[1].account_id, acc[2].account_id] })).unwrap();
    let group = ana.core.run(move |i| async move { i.create_group(req).await }).await.unwrap();
    let gid = group.group_id.clone().unwrap();
    let mut convs = Vec::new();
    for c in [&bob, &cris] {
        let conv = c.wait_event("group conv", |n, v| n == "conversation_updated" && v["title"] == "Call team").await;
        let id = conv["id"].as_str().unwrap().to_string();
        let id2 = id.clone();
        c.core.run(move |i| async move { i.accept_conversation(&id2).await }).await.unwrap();
        convs.push(id);
    }
    let (bob_conv, cris_conv) = (convs[0].clone(), convs[1].clone());
    // The members' sender keys reach everyone (group calls are announced with them).
    send_text(&bob, &bob_conv, "hi from bob").await;
    ana.wait_message("hi from bob").await;
    cris.wait_message("hi from bob").await;

    // Ana starts a call and Cris joins it; Bob lets it ring.
    let conv = group.id.clone();
    let info = ana
        .core
        .run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: conv, video: false, sfu: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    let call_id = info.call_id.clone();
    let cid = call_id.clone();
    cris.wait_event("ring", move |n, v| n == "group_call" && v["call_id"].as_str() == Some(cid.as_str())).await;
    let cid = call_id.clone();
    bob.wait_event("ring", move |n, v| n == "group_call" && v["call_id"].as_str() == Some(cid.as_str())).await;
    let (cc, cid) = (cris_conv.clone(), call_id.clone());
    cris.core
        .run(move |i| async move { i.group_call_join(GroupCallJoinRequest { conversation_id: cc, call_id: cid, video: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    let cid = call_id.clone();
    ana.wait_event("cris in the call", move |n, v| {
        n == "group_call" && v["call_id"].as_str() == Some(cid.as_str()) && v["participants"].as_array().is_some_and(|p| p.len() == 2)
    })
    .await;

    // Bob announces "another call" in the group under ids that sort before any real one, to
    // both of the others, ringing.
    let forged_ids = ["-", "0", "00000000-0000-0000-0000-000000000000", "00000000-0000-1000-8000-000000000000"];
    assert!(forged_ids.iter().all(|f| *f < call_id.as_str()), "the forged ids sort before the running call's ({call_id})");
    for forged in forged_ids {
        let join = Content::Call(CallSignal {
            call_id: forged.into(),
            kind: "group_join".into(),
            data: json!({ "ring": true }),
            target_device: None,
            group_id: Some(gid.clone()),
        });
        for to in [acc[0].account_id.clone(), acc[2].account_id.clone()] {
            let j = join.clone();
            bob.core.run(move |i| async move { i.send_to_account(&to, &j, false).await }).await.unwrap();
        }
    }
    // A normal message afterwards: once it arrives, the forged announcements were handled.
    send_text(&bob, &bob_conv, "marker").await;
    ana.wait_message("marker").await;
    cris.wait_message("marker").await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    for (c, conv) in [(&ana, &group.id), (&cris, &cris_conv)] {
        let cv = conv.clone();
        let st = c.core.run(move |i| async move { i.group_call_state(&cv) }).await.unwrap().expect("the call is still in progress");
        assert_eq!(st.call_id, call_id, "{}: the running call was replaced by a forged one", c.name);
        assert!(st.joined, "{}: thrown out of the call", c.name);
        assert_eq!(st.participants.len(), 2, "{}: the call lost its participants", c.name);
        assert!(
            !c.saw(|n, v| n == "group_call" && v["call_id"].as_str().is_some_and(|id| forged_ids.contains(&id))),
            "{}: a call with a hand-picked id was shown",
            c.name
        );
    }
}

/// The conversation `c` has for the group `gid`, once the group reached it.
async fn group_conv_of(c: &Client, gid: &str) -> String {
    for _ in 0..300 {
        if let Some(id) = c.local("SELECT id FROM conversations WHERE group_id = ?1", gid).await.into_iter().next() {
            return id;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{}: the group {gid} never reached this client", c.name);
}

/// `admin` (who has the others as contacts) makes a v1 group with `members`, who accept it.
/// Returns (the admin's conversation, each member's conversation, the group id).
async fn v1_group(admin: &Client, members: &[(&Client, &AccountInfo)], settings: Value) -> (String, Vec<String>, String) {
    for (_, acc) in members {
        let n = acc.number.clone();
        admin.core.run(move |i| async move { i.add_contact_by_number(&n, None).await }).await.unwrap();
    }
    let ids: Vec<String> = members.iter().map(|(_, a)| a.account_id.clone()).collect();
    let req: CreateGroupRequest =
        serde_json::from_value(json!({ "name": "Team", "member_account_ids": ids, "settings": settings })).unwrap();
    let g = admin.core.run(move |i| async move { i.create_group(req).await }).await.unwrap();
    let gid = g.group_id.clone().unwrap();
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM chat_groups WHERE id = '{gid}'")), "1", "a v1 group on the server");
    let mut convs = Vec::new();
    for (c, _) in members {
        let conv = group_conv_of(c, &gid).await;
        let cv = conv.clone();
        c.core.run(move |i| async move { i.accept_conversation(&cv).await }).await.unwrap();
        convs.push(conv);
    }
    (g.id, convs, gid)
}

async fn attested_admin(c: &Client, gid: &str, account: &str) -> bool {
    let (g, a) = (gid.to_string(), account.to_string());
    c.core.run(move |i| async move { Ok(i.is_attested_admin(&g, &a)) }).await.unwrap()
}

async fn attested_member(c: &Client, gid: &str, account: &str) -> bool {
    let (g, a) = (gid.to_string(), account.to_string());
    c.core.run(move |i| async move { Ok(i.is_attested_member(&g, &a)) }).await.unwrap()
}

/// `from` sends `to` a pairwise message as a modified client would.
async fn send_raw(from: &Client, to: &str, content: Content) {
    let to = to.to_string();
    from.core.run(move |i| async move { i.send_to_account(&to, &content, false).await }).await.unwrap();
}

/// `from` writes `to` directly; returns once `to` got it (what `from` sent before was handled).
async fn marker(from: &Client, to: &AccountInfo, to_client: &Client, text: &str) {
    let conv = open_chat(from, to).await;
    send_text(from, &conv, text).await;
    to_client.wait_message(text).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
}

/// X-400150f996. Bob, an ordinary member of Ana's group, knows its id. Before Carol is in the
/// group he sends her a control message "adding" her, with a member list in which he is the
/// only admin. Taken on first contact as the group's real list, it would make Carol ignore Ana
/// (the real admin) when Ana adds her, and drop Ana's messages. Carol must keep Bob's list
/// aside until the server agrees, then take Ana's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn x400150f996_a_member_cannot_make_itself_admin_for_someone_not_yet_added() {
    if skip() {
        return;
    }
    let (ana, bob, carol) = (Client::new("ana"), Client::new("bob"), Client::new("carol"));
    let acc = register(&[&ana, &bob, &carol]).await;
    let (a_id, b_id, c_id) = (acc[0].account_id.clone(), acc[1].account_id.clone(), acc[2].account_id.clone());
    let n = acc[2].number.clone();
    ana.core.run(move |i| async move { i.add_contact_by_number(&n, None).await }).await.unwrap();
    let (conv, _, gid) = v1_group(&ana, &[(&bob, &acc[1])], json!({})).await;

    // Bob's forged first contact for Carol.
    let forged = GroupControl {
        group_id: gid.clone(),
        group_key: chat_core::crypto::b64(chat_core::crypto::random_bytes::<32>()),
        revision: 1000,
        change: GroupChange::MembersAdded { accounts: vec![c_id.clone()] },
        id: uuid::Uuid::new_v4().to_string(),
        members: Some(vec![
            AttestedMember { account: b_id.clone(), role: "admin".into() },
            AttestedMember { account: c_id.clone(), role: "member".into() },
        ]),
        join_proof: None,
        removed: None,
        readmitted: vec![],
    };
    send_raw(&bob, &c_id, Content::Group(forged)).await;
    marker(&bob, &acc[2], &carol, "bob's marker").await;
    assert!(!attested_admin(&carol, &gid, &b_id).await, "carol takes bob for an admin of a group she is not in");

    // Ana really adds Carol, and writes.
    let cv = conv.clone();
    let c2 = c_id.clone();
    ana.core.run(move |i| async move { i.add_group_members(&cv, vec![c2]).await }).await.unwrap();
    let carol_conv = group_conv_of(&carol, &gid).await;
    let cc = carol_conv.clone();
    carol.core.run(move |i| async move { i.accept_conversation(&cc).await }).await.unwrap();
    send_text(&ana, &conv, "welcome carol").await;
    let got = carol.wait_message("welcome carol").await;
    assert_eq!(got["conversation_id"].as_str(), Some(carol_conv.as_str()));
    assert!(attested_admin(&carol, &gid, &a_id).await, "carol does not take ana, the real admin, for an admin");
    assert!(!attested_admin(&carol, &gid, &b_id).await, "carol takes bob for an admin");
    assert!(attested_member(&carol, &gid, &b_id).await, "bob is still an ordinary member");
}

fn rules_guarded(s: &GroupSettings) -> bool {
    s.disappearing_seconds == 3600 && s.only_admins_send && s.hide_members
}

/// F-d5303bbc07. A v1 group's rules are stored by the server in the clear, and an admin's
/// "settings changed" message carries none. The server turns off the timer, lets everyone
/// write and shows the member list, without any admin. Members keep the rules the admins
/// set; an admin's real change afterwards still reaches them (with the other rules intact).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fd5303bbc07_the_server_cannot_change_a_groups_rules_alone() {
    if skip() {
        return;
    }
    let (ana, bob) = (Client::new("ana"), Client::new("bob"));
    let acc = register(&[&ana, &bob]).await;
    let (conv, convs, gid) =
        v1_group(&ana, &[(&bob, &acc[1])], json!({ "disappearing_seconds": 3600, "only_admins_send": true, "hide_members": true })).await;
    let bob_conv = convs[0].clone();
    let mut seen = false;
    for _ in 0..150 {
        if rules_guarded(&bob.group_info(&bob_conv).await.settings) {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(seen, "bob read the group's rules");

    sql(&format!(
        "UPDATE chat_groups SET disappearing_seconds = 0, only_admins_send = 0, hide_members = 0, member_names = 'number',
           revision = revision + 1 WHERE id = '{gid}'"
    ));
    for (c, cv) in [(&bob, &bob_conv), (&ana, &conv)] {
        let g = gid.clone();
        c.core.run(move |i| async move { i.sync_group(&g, None).await }).await.unwrap();
        let s = c.group_info(cv).await.settings;
        assert!(rules_guarded(&s), "{}: the server's change replaced the group's rules: {s:?}", c.name);
    }
    let bob = Client::start_again(bob.stop().await).await;
    bob.core.run(|i| async move { i.sync_all_groups().await; Ok(()) }).await.unwrap();
    let s = bob.group_info(&bob_conv).await.settings;
    assert!(rules_guarded(&s), "after a restart the server's rules replaced the group's: {s:?}");
    assert_eq!(bob.local("SELECT CAST(disappearing_seconds AS TEXT) FROM conversations WHERE id = ?1", &bob_conv).await, ["3600"]);
    assert!(try_send_text(&bob, &bob_conv, "members may not write").await.is_err(), "only admins write in this group");

    // Ana (admin) changes the timer: Bob takes it, and the other rules stay what she set.
    let req: UpdateGroupRequest =
        serde_json::from_value(json!({ "conversation_id": conv, "settings": { "disappearing_seconds": 7200 } })).unwrap();
    ana.core.run(move |i| async move { i.update_group(req).await }).await.unwrap();
    let mut got = None;
    for _ in 0..150 {
        let s = bob.group_info(&bob_conv).await.settings;
        if s.disappearing_seconds == 7200 {
            got = Some(s);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let s = got.expect("bob got the admin's new timer");
    assert!(s.only_admins_send && s.hide_members, "the admin's change brought back the server's rules: {s:?}");
}

/// F-29afe56480. Ana's group needs her approval to join with its link. Mallory holds the link
/// and asks to join; nobody approves her. The server lists her as a member anyway (and even
/// says the link needs no approval), and Mallory announces a join by link with a valid link
/// proof. She must stay an unverified member for Bob: no sender keys, no profile key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f29afe56480_a_link_proof_does_not_bypass_admin_approval() {
    if skip() {
        return;
    }
    let (ana, bob, mallory) = (Client::new("ana"), Client::new("bob"), Client::new("mallory"));
    let acc = register(&[&ana, &bob, &mallory]).await;
    let m_id = acc[2].account_id.clone();
    let (conv, convs, gid) = v1_group(&ana, &[(&bob, &acc[1])], json!({})).await;
    let bob_conv = convs[0].clone();
    let req: chat_core::engine::invites::SetInviteRequest =
        serde_json::from_value(json!({ "conversation_id": conv, "enabled": true, "approval": true })).unwrap();
    let info = ana.core.run(move |i| async move { i.set_group_invite(req).await }).await.unwrap();
    let link = info.invite_link.expect("an invite link");
    assert!(info.invite_approval);
    let g = gid.clone();
    bob.core.run(move |i| async move { i.sync_group(&g, None).await }).await.unwrap();

    let l = link.clone();
    let joined = mallory.core.run(move |i| async move { i.join_group_by_link(&l).await }).await.unwrap();
    assert_eq!(joined.status, "requested");
    // The server lets her in without Ana, and claims the link needs no approval.
    sql(&format!(
        "INSERT INTO group_members (group_id, account_id, role, joined_at, added_by) VALUES ('{gid}', '{m_id}', 'member', {now}, '{ana}');
         DELETE FROM group_join_requests WHERE group_id = '{gid}';
         UPDATE group_invites SET approval = 0 WHERE group_id = '{gid}';
         UPDATE chat_groups SET revision = revision + 1 WHERE id = '{gid}';",
        ana = acc[0].account_id,
        now = now_ms()
    ));
    let g = gid.clone();
    bob.core.run(move |i| async move { i.sync_group(&g, None).await }).await.unwrap();

    // Mallory's announcement: a valid proof (she has the link), but not the group key.
    let secret = chat_core::engine::invites::parse_invite_link(&link).unwrap();
    let ctrl = GroupControl {
        group_id: gid.clone(),
        group_key: chat_core::crypto::b64(chat_core::crypto::random_bytes::<32>()),
        revision: 1000,
        change: GroupChange::JoinedByLink,
        id: uuid::Uuid::new_v4().to_string(),
        members: None,
        join_proof: Some(chat_core::crypto::b64(chat_core::crypto::join_proof(&secret, &gid, &m_id))),
        removed: None,
        readmitted: vec![],
    };
    send_raw(&mallory, &acc[1].account_id, Content::Group(ctrl.clone())).await;
    send_raw(&mallory, &acc[0].account_id, Content::Group(ctrl)).await;
    marker(&mallory, &acc[1], &bob, "mallory's marker").await;
    marker(&mallory, &acc[0], &ana, "mallory's marker to ana").await;

    for (c, cv) in [(&bob, &bob_conv), (&ana, &conv)] {
        assert!(!attested_member(c, &gid, &m_id).await, "{}: mallory became a verified member without approval", c.name);
        let info = c.group_info(cv).await;
        let entry = info.members.iter().find(|m| m.account_id == m_id);
        assert!(entry.is_some_and(|m| !m.verified), "{}: mallory must show as unverified: {entry:?}", c.name);
    }
}

/// F-8bdbec5233. Carol is added to Ana's group after Ana wrote "before carol". Carol (a
/// modified client) asks Ana to resend that message, naming its time (which the server saw).
/// Sender keys kept it from her; a resend must not hand it over.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn f8bdbec5233_a_resend_request_does_not_reveal_messages_from_before_joining() {
    if skip() {
        return;
    }
    let (ana, bob, carol) = (Client::new("ana"), Client::new("bob"), Client::new("carol"));
    let acc = register(&[&ana, &bob, &carol]).await;
    let c_id = acc[2].account_id.clone();
    let n = acc[2].number.clone();
    ana.core.run(move |i| async move { i.add_contact_by_number(&n, None).await }).await.unwrap();
    let (conv, _, gid) = v1_group(&ana, &[(&bob, &acc[1])], json!({})).await;
    let before = send_text(&ana, &conv, "before carol").await;
    bob.wait_message("before carol").await;

    let (cv, c2) = (conv.clone(), c_id.clone());
    ana.core.run(move |i| async move { i.add_group_members(&cv, vec![c2]).await }).await.unwrap();
    let carol_conv = group_conv_of(&carol, &gid).await;
    let cc = carol_conv.clone();
    carol.core.run(move |i| async move { i.accept_conversation(&cc).await }).await.unwrap();
    let after = send_text(&ana, &conv, "after carol").await;
    carol.wait_message("after carol").await;

    for m in [&before, &after] {
        let req = Content::ResendRequest { timestamp: m.sent_at, group_id: Some(gid.clone()) };
        send_raw(&carol, &acc[0].account_id, req).await;
    }
    marker(&carol, &acc[0], &ana, "carol's marker").await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!carol.saw_message("before carol"), "ana resent carol a message from before she joined");
    // A message from after she joined is still resent (Ana counts it).
    let resent = |id: &str| format!("resent:{id}");
    let count = |c: &Client, key: String| {
        let core = c.core.clone();
        async move {
            core.run(move |i| async move { Ok(i.db.borrow().kv_get_i64(&key)?.unwrap_or(0)) }).await.unwrap()
        }
    };
    assert_eq!(count(&ana, resent(&before.id)).await, 0, "ana answered the request for the old message");
    assert_eq!(count(&ana, resent(&after.id)).await, 1, "ana no longer answers a request for a message carol was sent");
}
