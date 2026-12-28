//! Regression tests for F-c9b2e47a23 of the audit of 17 December 2026
//! (security-audit/2026-12-17-audit-skill-raport-brut.md): a newly linked device whose vault
//! manifest the server withholds must not, after some time, restore "without the anchor" and
//! take whichever older copies of its records the server chooses to return. Each test plays
//! the server, editing its own database:
//!
//! - the server keeps the manifest the linking device uploaded from the new device (stores it
//!   empty, also when it is uploaded again) and serves older genuine copies of a chat's timer
//!   and of a blocked contact;
//! - the server refuses to store the manifest at all while a device is being linked.
//!
//! Needs the server and direct access to its MySQL database:
//! `scripts/test-e2e.sh --test evil_server_vault_anchor`

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
}

impl Client {
    fn new(name: &'static str) -> Self {
        let dir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: DB_KEY,
            default_server_url: server(),
            platform: "cli".into(),
            events: events.clone(),
        })
        .unwrap();
        Self { name, core, events }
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

async fn send_text(c: &Client, conv: &str, text: &str) -> Message {
    let req: SendMessageRequest = serde_json::from_value(json!({ "conversation_id": conv, "text": text })).unwrap();
    c.core.run(move |i| async move { i.send_message(req).await }).await.unwrap()
}

/// `a` adds `b` as a contact and opens the chat; returns a's conversation id.
async fn open_chat(a: &Client, b: &AccountInfo) -> String {
    let (num, id) = (b.number.clone(), b.account_id.clone());
    a.core.run(move |i| async move { i.add_contact_by_number(&num, None).await }).await.unwrap();
    a.core.run(move |i| async move { i.open_direct_conversation(&id).await }).await.unwrap().id
}

/// The vault records of an account as the server stores them: record id -> hex(data).
fn vault_snapshot(account: &str) -> BTreeMap<String, String> {
    sql(&format!("SELECT record_id, HEX(data) FROM vault_records WHERE account_id = '{account}' AND data IS NOT NULL"))
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(id, data)| (id.to_string(), data.to_string()))
        .collect()
}

/// Waits until the vault stops changing (the pending uploads went out), then returns it.
async fn settled_vault(account: &str) -> BTreeMap<String, String> {
    let mut last = vault_snapshot(account);
    let mut same = 0;
    for _ in 0..120 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let now = vault_snapshot(account);
        same = if now == last { same + 1 } else { 0 };
        last = now;
        if same >= 6 {
            return last;
        }
    }
    panic!("the vault of {account} never settled");
}

/// The server puts back what it stored earlier for these records, under new sequence numbers
/// (so they look like fresh changes).
fn roll_back(account: &str, old: &BTreeMap<String, String>, ids: &[String]) {
    let mut seq: i64 = sql("SELECT value FROM vault_counter WHERE id = 1").parse().unwrap();
    let mut script = String::new();
    for id in ids {
        let data = &old[id];
        seq += 1;
        script.push_str(&format!(
            "UPDATE vault_records SET data = X'{data}', size = {size}, seq = {seq} WHERE account_id = '{account}' AND record_id = '{id}';",
            size = data.len() / 2
        ));
    }
    script.push_str(&format!("UPDATE vault_counter SET value = {seq} WHERE id = 1;"));
    sql(&script);
}

/// Alice with two chats; then a one-hour timer for the chat with Bob, and Carol blocked.
/// Returns (alice's vault before those two changes, the ids of the records they changed).
async fn timer_and_block(alice: &Client, acc: &[AccountInfo]) -> (BTreeMap<String, String>, Vec<String>) {
    let me = acc[0].account_id.clone();
    let mut bob_conv = String::new();
    for (peer, text) in [(&acc[2], "hi carol"), (&acc[1], "hi bob")] {
        bob_conv = open_chat(alice, peer).await;
        send_text(alice, &bob_conv, text).await;
    }
    let old = settled_vault(&me).await;
    let patch: ConversationSettingsPatch = serde_json::from_value(json!({ "conversation_id": bob_conv, "disappearing_seconds": 3600 })).unwrap();
    alice.core.run(move |i| async move { i.set_conversation_settings(patch).await }).await.unwrap();
    let id = acc[2].account_id.clone();
    alice.core.run(move |i| async move { i.set_blocked(&id, true) }).await.unwrap();
    let new = settled_vault(&me).await;
    let changed: Vec<String> = old.iter().filter(|(id, data)| new.get(*id) != Some(*data)).map(|(id, _)| id.clone()).collect();
    assert!(changed.len() >= 2, "the timer and the block changed records the server can roll back");
    (old, changed)
}

const TIMER: &str = "SELECT CAST(disappearing_seconds AS TEXT) FROM conversations WHERE peer_account_id = ?1";

async fn blocked(c: &Client, account: &str) -> bool {
    let id = account.to_string();
    c.core.run(move |i| async move { Ok(i.is_blocked(&id)) }).await.unwrap()
}

/// A new device that shows a link code. Returns the device and the code.
async fn start_link(name: &'static str) -> (Client, String) {
    let c = Client::new(name);
    let u = server();
    let code = c.core.run(move |i| async move { i.link_create(&u, "second").await }).await.unwrap();
    (c, code)
}

/// F-c9b2e47a23. The server keeps the manifest that Alice's first device uploads (and every
/// copy uploaded again) from the device she links, and serves the older copies of a chat's
/// timer and of Carol's contact (unblocked). The new device must not give up on the manifest
/// after a wait: it applies none of the server's copies and shows the restore as still under
/// way. Once the server lets the manifest through, it gets the real state on its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_withheld_manifest_never_turns_into_a_restore_without_the_anchor() {
    if skip() {
        return;
    }
    let (alice, bob, carol) = (Client::new("alice"), Client::new("bob"), Client::new("carol"));
    let acc = register(&[&alice, &bob, &carol]).await;
    let me = acc[0].account_id.clone();
    let (old, changed) = timer_and_block(&alice, &acc).await;
    let known: Vec<String> = vault_snapshot(&me).into_keys().collect();
    roll_back(&me, &old, &changed);
    // Every record the vault did not have yet (the manifest) is stored empty, also when it is
    // uploaded again; the rolled-back records keep their old copies.
    let tag = &me[..8];
    sql(&format!("DROP TRIGGER IF EXISTS hide_new_{tag}"));
    sql(&format!("DROP TRIGGER IF EXISTS hide_upd_{tag}"));
    sql(&format!(
        "CREATE TRIGGER hide_new_{tag} BEFORE INSERT ON vault_records FOR EACH ROW
         SET NEW.data = IF(NEW.account_id = '{me}' AND FIND_IN_SET(NEW.record_id, '{known}') = 0, NULL, NEW.data)",
        known = known.join(",")
    ));
    sql(&format!(
        "CREATE TRIGGER hide_upd_{tag} BEFORE UPDATE ON vault_records FOR EACH ROW
         SET NEW.data = IF(OLD.account_id <> '{me}', NEW.data,
             IF(FIND_IN_SET(OLD.record_id, '{changed}') > 0, OLD.data,
             IF(FIND_IN_SET(OLD.record_id, '{known}') = 0, NULL, NEW.data)))",
        changed = changed.join(","),
        known = known.join(",")
    ));

    let (alice2, link) = start_link("alice2").await;
    let waiter = {
        let core = alice2.core.clone();
        tokio::spawn(async move { core.run(|i| async move { i.link_wait().await }).await })
    };
    alice.core.run(move |i| async move { i.link_approve(Some(&link)).await }).await.unwrap();
    waiter.await.unwrap().unwrap();
    alice2.wait_online().await;
    // As if the wait for the manifest were long over (instead of waiting two minutes).
    alice2.core.run(|i| async move { i.db.borrow().kv_set_json("vault_floor_at", &0i64) }).await.unwrap();
    alice2.wait_event("the manifest reported late", |n, v| n == "vault_incomplete" && v["reason"] == "manifest").await;
    tokio::time::sleep(Duration::from_secs(12)).await;

    assert!(
        alice2.local(TIMER, &acc[1].account_id).await.is_empty(),
        "the new device applied the server's (older) copy of the chat with Bob without the manifest"
    );
    assert!(
        alice2.local("SELECT account_id FROM contacts WHERE account_id = ?1", &acc[2].account_id).await.is_empty(),
        "the new device applied the server's (older, unblocked) copy of Carol's contact without the manifest"
    );
    assert!(!alice2.saw(|n, v| n == "history_sync" && v["done"] == true), "the restore must not be shown as done");
    assert!(
        alice2.saw(|n, v| n == "history_sync" && v["done"] == false && v["waiting"] == "manifest"),
        "the restore is shown as still under way"
    );
    let anchored = alice2.local("SELECT CAST(value AS TEXT) FROM kv WHERE key = ?1", "vault_floor").await;
    assert_eq!(anchored.len(), 1, "the anchor the linking device sent is kept");

    // The server gives in: the new device keeps asking, Alice's first device uploads the
    // manifest and the records again, and the new device takes the real state.
    sql(&format!("DROP TRIGGER hide_new_{tag}"));
    sql(&format!("DROP TRIGGER hide_upd_{tag}"));
    let mut done = false;
    for _ in 0..70 {
        tokio::time::sleep(Duration::from_secs(3)).await;
        if alice2.local(TIMER, &acc[1].account_id).await == ["3600"] && blocked(&alice2, &acc[2].account_id).await {
            done = true;
            break;
        }
    }
    assert!(done, "the new device never got the real timer and block once the manifest came through");
    alice2.wait_event("history restored", |n, v| n == "history_sync" && v["done"] == true).await;
}

/// F-c9b2e47a23, the other way to an unanchored restore: the server refuses to store the
/// manifest while Alice approves the new device. The approval fails (it can be tried again)
/// instead of sending the new device no anchor at all; once the server stores the manifest,
/// approving again links the device with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_is_not_linked_without_its_manifest() {
    if skip() {
        return;
    }
    let (alice, bob) = (Client::new("alice"), Client::new("bob"));
    let acc = register(&[&alice, &bob]).await;
    let me = acc[0].account_id.clone();
    let conv = open_chat(&alice, &acc[1]).await;
    send_text(&alice, &conv, "hi bob").await;
    let known: Vec<String> = settled_vault(&me).await.into_keys().collect();
    // A record the vault did not have yet cannot be stored (the column may not be NULL).
    let tag = &me[..8];
    sql(&format!("DROP TRIGGER IF EXISTS refuse_new_{tag}"));
    sql(&format!(
        "CREATE TRIGGER refuse_new_{tag} BEFORE INSERT ON vault_records FOR EACH ROW
         SET NEW.account_id = IF(NEW.account_id = '{me}' AND FIND_IN_SET(NEW.record_id, '{known}') = 0, NULL, NEW.account_id)",
        known = known.join(",")
    ));

    let (alice2, link) = start_link("alice2").await;
    let waiter = {
        let core = alice2.core.clone();
        tokio::spawn(async move { core.run(|i| async move { i.link_wait().await }).await })
    };
    let l = link.clone();
    let first = alice.core.run(move |i| async move { i.link_approve(Some(&l)).await }).await;
    assert!(first.is_err(), "the device was linked although its manifest could not be stored");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!waiter.is_finished(), "the new device got the account without an anchor");

    sql(&format!("DROP TRIGGER refuse_new_{tag}"));
    alice.core.run(move |i| async move { i.link_approve(Some(&link)).await }).await.unwrap();
    waiter.await.unwrap().unwrap();
    alice2.wait_online().await;
    alice2.wait_event("history restored", |n, v| n == "history_sync" && v["done"] == true).await;
    let seeded = alice2.local("SELECT CAST(value AS TEXT) FROM kv WHERE key = ?1", "vault_floor_seeded").await;
    assert_eq!(seeded, ["true"], "the new device restored against the manifest");
    let mut got = false;
    for _ in 0..100 {
        if alice2.local(TIMER, &acc[1].account_id).await == ["0"] {
            got = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert!(got, "the chat with Bob was restored");
}
