//! End-to-end tests of username aliases (engine/aliases.rs, server-rs api/username.rs): more
//! names for one account, their limit, the shared namespace with usernames, alias links, and
//! "found you through @alias" carried inside the encrypted message.
//!
//! `scripts/test-e2e.sh --test e2e_aliases`

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::crypto::{b64, unb64};
use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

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
    fn new(name: &'static str) -> Self {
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

    async fn wait_event(&self, what: &str, pred: impl Fn(&str, &Value) -> bool) -> Value {
        for _ in 0..300 {
            if let Some((_, v)) = self.events.0.lock().unwrap().iter().rev().find(|(n, v)| pred(n, v)) {
                return v.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}", self.name);
    }

    async fn register(&self, device: &'static str) -> AccountInfo {
        let u = server();
        let r = self.core.run(move |i| async move { i.register(&u, PASSWORD, device).await }).await.unwrap();
        self.wait_event("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
        r.account
    }

    /// A command as the UIs call it (rpc.rs).
    async fn rpc(&self, cmd: &str, req: Value) -> Result<Value, chat_core::CoreError> {
        chat_core::rpc::dispatch(&self.core, cmd, req).await
    }

    async fn aliases(&self) -> Vec<String> {
        let list = self.rpc("list_aliases", json!({})).await.unwrap();
        list["aliases"].as_array().unwrap().iter().map(|a| a["alias"].as_str().unwrap().to_string()).collect()
    }

    async fn add_alias(&self, alias: &str) -> Result<Value, chat_core::CoreError> {
        self.rpc("add_alias", json!({ "alias": alias })).await
    }

    async fn find(&self, query: &str) -> Option<FoundAccount> {
        let q = query.to_string();
        self.core.run(move |i| async move { i.find_account(&q).await }).await.unwrap()
    }

    /// Opens the direct chat with an account and sends one text.
    async fn write_to(&self, account_id: &str, text: &str) {
        let conv = self.rpc("open_direct_conversation", json!({ "account_id": account_id })).await.unwrap();
        self.rpc("send_message", json!({ "conversation_id": conv["id"], "text": text })).await.unwrap();
    }

    async fn wait_message(&self, text: &str) {
        let t = text.to_string();
        self.wait_event(&format!("message '{text}'"), move |n, v| {
            n == "message" && v["message"]["text"].as_str() == Some(t.as_str())
        })
        .await;
    }

    /// The conversation with `account_id`, as the UIs get it.
    async fn conversation_with(&self, account_id: &str) -> Value {
        let list = self.rpc("list_conversations", json!({})).await.unwrap();
        list.as_array()
            .unwrap()
            .iter()
            .find(|c| c["peer_account_id"].as_str() == Some(account_id))
            .cloned()
            .unwrap_or_else(|| panic!("{}: no conversation with {account_id}", self.name))
    }

    /// The aliases this client's messages still announce, by account.
    async fn announcing(&self) -> BTreeMap<String, String> {
        self.core
            .run(|i| async move { i.db.borrow().kv_get_json::<BTreeMap<String, String>>("found_via") })
            .await
            .unwrap()
            .unwrap_or_default()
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
    false
}

/// A name nobody else in this run uses.
fn name(prefix: &str) -> String {
    format!("{prefix}{}", &uuid::Uuid::new_v4().simple().to_string()[..10])
}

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

/// The operator marks an account as official through the admin API, signed with the test
/// admin key of scripts/test-e2e.sh (as tests/e2e_operator.rs).
async fn grant_badge(account_id: &str, label: &str) {
    let key = SigningKey::from_bytes(&std::array::from_fn(|i| i as u8));
    let identity = unb64(&sql(&format!("SELECT TO_BASE64(identity_key) FROM accounts WHERE id = '{account_id}'")).replace('\n', "")).unwrap();
    let issued_at = now_ms();
    let signed = format!("dialog-operator-badge-v1\n{account_id}\n{}\n{issued_at}\n{label}", b64(&identity));
    let body = json!({ "label": label, "issued_at": issued_at, "key": b64(key.verifying_key().to_bytes()),
                       "signature": b64(key.sign(signed.as_bytes()).to_bytes()) })
    .to_string()
    .into_bytes();
    let path = format!("/v1/admin/accounts/{account_id}/badge");
    let ts = now_ms().to_string();
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let message = format!("dialog-admin-v1\nPOST\n{path}\n{ts}\n{nonce}\n{}", hex::encode(Sha256::digest(&body)));
    let r = reqwest::Client::new()
        .post(format!("{}{path}", server()))
        .header("X-Admin-Key", b64(key.verifying_key().to_bytes()))
        .header("X-Admin-Timestamp", &ts)
        .header("X-Admin-Nonce", &nonce)
        .header("X-Admin-Signature", b64(key.sign(message.as_bytes()).to_bytes()))
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "grant badge: {}", r.status());
}

/// Aliases are created, listed and removed; they share one namespace with usernames (both
/// ways, across accounts and inside one); an ordinary account has three, an official one as
/// many as it likes; a removed alias stays reserved for the account that had it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn aliases_limit_and_namespace() {
    if skip() {
        return;
    }
    let (ana, bob) = (Client::new("ana"), Client::new("bob"));
    let ana_acc = ana.register("ana").await;
    bob.register("bob").await;

    let list = ana.rpc("list_aliases", json!({})).await.unwrap();
    assert_eq!(list["aliases"], json!([]));
    assert_eq!(list["limit"], json!(3));

    // Same shape rules as a username.
    for bad in ["ab", "1abc", "a..b", "has space", "p\u{0430}ypal"] {
        assert_eq!(ana.add_alias(bad).await.unwrap_err().code.as_str(), "invalid_input", "{bad}");
    }
    assert_eq!(ana.add_alias(&format!("{}.1", name("d"))).await.unwrap_err().code.as_str(), "invalid_input");

    let (a1, a2, a3) = (name("app"), name("shop"), name("game"));
    let added = ana.add_alias(&format!("@{}", a1.to_uppercase())).await.unwrap();
    assert_eq!(added["aliases"][0]["alias"], json!(a1), "stored lowercase, without @");
    // Adding it again changes nothing.
    ana.add_alias(&a1).await.unwrap();
    assert_eq!(ana.aliases().await, vec![a1.clone()]);

    // Someone else's alias is taken, as an alias and as a username.
    assert_eq!(bob.add_alias(&a1).await.unwrap_err().code.as_str(), "conflict");
    let u = a1.clone();
    let err = bob.core.run(move |i| async move { i.set_username(Some(u)).await }).await.unwrap_err();
    assert_eq!(err.code.as_str(), "conflict");
    // One's own alias cannot also be one's username.
    let u = a1.clone();
    let err = ana.core.run(move |i| async move { i.set_username(Some(u)).await }).await.unwrap_err();
    assert_eq!(err.code.as_str(), "conflict");
    // A username is taken as an alias: someone else's and one's own.
    let (ana_name, bob_name) = (name("ana"), name("bob"));
    let (u, v) = (ana_name.clone(), bob_name.clone());
    ana.core.run(move |i| async move { i.set_username(Some(u)).await }).await.unwrap();
    bob.core.run(move |i| async move { i.set_username(Some(v)).await }).await.unwrap();
    assert_eq!(ana.add_alias(&bob_name).await.unwrap_err().code.as_str(), "conflict");
    assert_eq!(ana.add_alias(&ana_name).await.unwrap_err().code.as_str(), "conflict");
    // A name Bob released a moment ago is still his.
    let released = bob_name.clone();
    bob.core.run(move |i| async move { i.set_username(None).await }).await.unwrap();
    assert_eq!(ana.add_alias(&released).await.unwrap_err().code.as_str(), "conflict");

    // Three, not four.
    ana.add_alias(&a2).await.unwrap();
    ana.add_alias(&a3).await.unwrap();
    let a4 = name("more");
    let err = ana.add_alias(&a4).await.unwrap_err();
    assert_eq!(err.code.as_str(), "alias_limit");
    assert_eq!(ana.aliases().await.len(), 3);

    // The main username still resolves, and each alias resolves to the same account.
    assert_eq!(bob.find(&ana_name).await.unwrap().account_id, ana_acc.account_id);
    for a in [&a1, &a2, &a3] {
        let found = bob.find(a).await.unwrap();
        assert_eq!(found.account_id, ana_acc.account_id);
        assert_eq!(found.number, ana_acc.number);
        // The alias stands where the username would: the main name is not handed over.
        assert_eq!(found.username.as_deref(), Some(a.as_str()));
        assert_eq!(found.via_alias.as_deref(), Some(a.as_str()));
    }
    let found = bob.find(&ana_name).await.unwrap();
    assert_eq!((found.username.as_deref(), found.via_alias), (Some(ana_name.as_str()), None));

    // Removing one frees a place; the name stays reserved for Ana: Bob cannot take it (as an
    // alias or as a username), Ana can take it back.
    let left = ana.rpc("remove_alias", json!({ "alias": a3 })).await.unwrap();
    assert_eq!(left["aliases"].as_array().unwrap().len(), 2);
    assert!(bob.find(&a3).await.is_none(), "a removed alias still resolves");
    assert_eq!(bob.add_alias(&a3).await.unwrap_err().code.as_str(), "conflict");
    let u = a3.clone();
    assert_eq!(bob.core.run(move |i| async move { i.set_username(Some(u)).await }).await.unwrap_err().code.as_str(), "conflict");
    ana.add_alias(&a4).await.unwrap();
    assert_eq!(ana.add_alias(&a3).await.unwrap_err().code.as_str(), "alias_limit");
    ana.rpc("remove_alias", json!({ "alias": a4 })).await.unwrap();
    ana.add_alias(&a3).await.unwrap();
    // Removing what is not ours (or not there) is a 404, and does not touch the owner's.
    assert_eq!(bob.rpc("remove_alias", json!({ "alias": a1 })).await.unwrap_err().code.as_str(), "not_found");
    assert_eq!(ana.aliases().await.len(), 3);

    // An official account has no limit.
    grant_badge(&ana_acc.account_id, "Dialog Support").await;
    let list = ana.rpc("list_aliases", json!({})).await.unwrap();
    assert_eq!(list["limit"], Value::Null);
    for _ in 0..4 {
        ana.add_alias(&name("extra")).await.unwrap();
    }
    assert_eq!(ana.aliases().await.len(), 7);
    // Bob, an ordinary account, is still held to three.
    for _ in 0..3 {
        bob.add_alias(&name("b")).await.unwrap();
    }
    assert_eq!(bob.add_alias(&name("b")).await.unwrap_err().code.as_str(), "alias_limit");

    // A deleted account's aliases stop resolving and stay reserved.
    let dave = Client::new("dave");
    dave.register("dave").await;
    let d = name("dave");
    dave.add_alias(&d).await.unwrap();
    dave.core.run(|i| async move { i.delete_account(PASSWORD).await }).await.unwrap();
    assert!(bob.find(&d).await.is_none());
    let carol = Client::new("carol");
    carol.register("carol").await;
    assert_eq!(carol.add_alias(&d).await.unwrap_err().code.as_str(), "conflict");
}

/// Each alias has its own link, in the format of username links; opening it leads to the
/// account through that alias.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn alias_links() {
    if skip() {
        return;
    }
    let (ana, bob) = (Client::new("ana"), Client::new("bob"));
    let ana_acc = ana.register("ana").await;
    bob.register("bob").await;
    let (a1, a2) = (name("app"), name("shop"));
    ana.add_alias(&a1).await.unwrap();
    ana.add_alias(&a2).await.unwrap();

    let l1 = ana.rpc("get_alias_link", json!({ "alias": a1 })).await.unwrap();
    let l2 = ana.rpc("get_alias_link", json!({ "alias": a2 })).await.unwrap();
    let (link1, link2) = (l1["link"].as_str().unwrap().to_string(), l2["link"].as_str().unwrap().to_string());
    assert_eq!(l1["username"], json!(a1));
    assert!(link1.starts_with("chatapp://u?"), "{link1}");
    assert_ne!(link1, link2);
    for hidden in [&a1, &ana_acc.number] {
        assert!(!link1.contains(hidden.as_str()), "the link shows {hidden}");
    }
    // Stable: asking again gives the same link.
    assert_eq!(ana.rpc("get_alias_link", json!({ "alias": a1 })).await.unwrap()["link"], json!(link1));
    // No link for a name that is not our alias.
    assert_eq!(ana.rpc("get_alias_link", json!({ "alias": name("nope") })).await.unwrap_err().code.as_str(), "not_found");

    let found = bob.rpc("resolve_username_link", json!({ "link": link2 })).await.unwrap();
    assert_eq!(found["account_id"], json!(ana_acc.account_id));
    assert_eq!(found["via_alias"], json!(a2));
    let contact = bob.rpc("add_contact_from_link", json!({ "link": link1 })).await.unwrap();
    assert_eq!(contact["account_id"], json!(ana_acc.account_id));
    assert_eq!(bob.announcing().await.get(&ana_acc.account_id), Some(&a1), "the last link opened is the way in");

    // Removing the alias kills its link.
    ana.rpc("remove_alias", json!({ "alias": a2 })).await.unwrap();
    assert_eq!(bob.rpc("resolve_username_link", json!({ "link": link2 })).await.unwrap_err().code.as_str(), "not_found");
}

/// The label at the receiver: whoever wrote after finding an alias is shown with it; whoever
/// came another way is not; a made-up alias is not shown; once answered, the sender stops
/// announcing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn found_through_an_alias() {
    if skip() {
        return;
    }
    let (ana, bob, carol, eve) = (Client::new("ana"), Client::new("bob"), Client::new("carol"), Client::new("eve"));
    let ana_acc = ana.register("ana").await;
    let bob_acc = bob.register("bob").await;
    let carol_acc = carol.register("carol").await;
    let eve_acc = eve.register("eve").await;
    let (app, shop) = (name("app"), name("shop"));
    ana.add_alias(&app).await.unwrap();
    ana.add_alias(&shop).await.unwrap();

    // Bob finds the alias and writes: Ana sees which alias, on the conversation and the contact.
    assert_eq!(bob.find(&format!("@{app}")).await.unwrap().account_id, ana_acc.account_id);
    assert_eq!(bob.announcing().await.get(&ana_acc.account_id), Some(&app));
    bob.write_to(&ana_acc.account_id, "hello from the app").await;
    ana.wait_message("hello from the app").await;
    let conv = ana.conversation_with(&bob_acc.account_id).await;
    assert_eq!(conv["via_alias"], json!(app));
    assert_eq!(conv["accepted"], json!(false), "still a message request");
    let contact = ana.rpc("get_contact", json!({ "account_id": bob_acc.account_id })).await.unwrap();
    assert_eq!(contact["via_alias"], json!(app));

    // Carol has the number: nothing is shown.
    carol.find(&ana_acc.number).await.unwrap();
    carol.write_to(&ana_acc.account_id, "hello by number").await;
    ana.wait_message("hello by number").await;
    assert_eq!(ana.conversation_with(&carol_acc.account_id).await["via_alias"], Value::Null);

    // Eve's modified app claims a name that is not an alias of Ana's (Bob's username).
    let bobs = name("bob");
    let u = bobs.clone();
    bob.core.run(move |i| async move { i.set_username(Some(u)).await }).await.unwrap();
    let (target, lie) = (ana_acc.account_id.clone(), bobs.clone());
    eve.core
        .run(move |i| async move { i.db.borrow().kv_set_json("found_via", &BTreeMap::from([(target, lie)])) })
        .await
        .unwrap();
    eve.write_to(&ana_acc.account_id, "hello with a lie").await;
    ana.wait_message("hello with a lie").await;
    assert_eq!(ana.conversation_with(&eve_acc.account_id).await["via_alias"], Value::Null);

    // Ana answers Bob: he stops announcing the alias; her label stays.
    let conv_id = conv["id"].as_str().unwrap().to_string();
    ana.rpc("accept_conversation", json!({ "conversation_id": conv_id })).await.unwrap();
    ana.rpc("send_message", json!({ "conversation_id": conv_id, "text": "how can I help?" })).await.unwrap();
    bob.wait_message("how can I help?").await;
    for _ in 0..50 {
        if bob.announcing().await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(bob.announcing().await.is_empty(), "still announcing after the answer");
    bob.write_to(&ana_acc.account_id, "thanks").await;
    ana.wait_message("thanks").await;
    assert_eq!(ana.conversation_with(&bob_acc.account_id).await["via_alias"], json!(app));

    // Looked up by alias, then by number before writing: the number is the way in.
    let dan = Client::new("dan");
    let dan_acc = dan.register("dan").await;
    dan.find(&shop).await.unwrap();
    dan.find(&ana_acc.number).await.unwrap();
    assert!(dan.announcing().await.is_empty());
    dan.write_to(&ana_acc.account_id, "hello from dan").await;
    ana.wait_message("hello from dan").await;
    assert_eq!(ana.conversation_with(&dan_acc.account_id).await["via_alias"], Value::Null);
}

/// Two accounts that already talk (accepted both ways); one gives an alias a display name,
/// the other looks the alias up and writes. The one who looked up sees the person under the
/// alias' name with the alias (search result, conversation, contact), and keeps seeing it
/// after looking them up some other way; the one who was found sees the label, with the name,
/// although nothing asks to be accepted; writing later through another alias updates it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn named_alias_in_an_existing_conversation() {
    if skip() {
        return;
    }
    let (ana, bob) = (Client::new("ana"), Client::new("bob"));
    let ana_acc = ana.register("ana").await;
    let bob_acc = bob.register("bob").await;

    // They already talk: Bob wrote by number, Ana accepted and answered.
    bob.find(&ana_acc.number).await.unwrap();
    bob.write_to(&ana_acc.account_id, "first contact").await;
    ana.wait_message("first contact").await;
    let ana_conv = ana.conversation_with(&bob_acc.account_id).await["id"].as_str().unwrap().to_string();
    ana.rpc("accept_conversation", json!({ "conversation_id": ana_conv })).await.unwrap();
    ana.rpc("send_message", json!({ "conversation_id": ana_conv, "text": "hi bob" })).await.unwrap();
    bob.wait_message("hi bob").await;
    let before = bob.conversation_with(&ana_acc.account_id).await;
    assert_eq!(before["found_alias"], Value::Null);
    let old_title = before["title"].as_str().unwrap().to_string();

    // Ana adds an alias with a display name (cleaned like any name), and one without.
    let (app, shop) = (name("app"), name("shop"));
    let list = ana.rpc("add_alias", json!({ "alias": app, "name": "  Ana   from\u{202E} MyApp \n" })).await.unwrap();
    assert_eq!(list["aliases"][0]["name"], json!("Ana from MyApp"));
    ana.add_alias(&shop).await.unwrap();
    assert_eq!(ana.rpc("list_aliases", json!({})).await.unwrap()["aliases"][1]["name"], Value::Null);

    // Bob looks the alias up: the person found is the alias' name, with the alias.
    let found = bob.find(&format!("@{app}")).await.unwrap();
    assert_eq!(found.account_id, ana_acc.account_id);
    assert_eq!(found.display_name, "Ana from MyApp");
    assert_eq!(found.alias_name.as_deref(), Some("Ana from MyApp"));
    assert_eq!(found.via_alias.as_deref(), Some(app.as_str()));
    // ...and so is the conversation he already had, and the contact.
    let conv = bob.conversation_with(&ana_acc.account_id).await;
    assert_eq!(conv["title"], json!("Ana from MyApp"), "was {old_title}");
    assert_eq!(conv["found_alias"], json!(app));
    let contact = bob.rpc("get_contact", json!({ "account_id": ana_acc.account_id })).await.unwrap();
    assert_eq!(contact["display_name"], json!("Ana from MyApp"));
    assert_eq!((&contact["found_alias"], &contact["found_alias_name"]), (&json!(app), &json!("Ana from MyApp")));

    // A message of Ana's that crosses his lookup is not an answer to what he has not said yet.
    ana.rpc("send_message", json!({ "conversation_id": ana_conv, "text": "are you there?" })).await.unwrap();
    bob.wait_message("are you there?").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(bob.announcing().await.get(&ana_acc.account_id), Some(&app));

    // Bob writes. Ana, who accepted him long ago, sees through which alias, with its name.
    assert_eq!(ana.conversation_with(&bob_acc.account_id).await["via_alias"], Value::Null);
    bob.write_to(&ana_acc.account_id, "found you in the app").await;
    ana.wait_message("found you in the app").await;
    let conv = ana.conversation_with(&bob_acc.account_id).await;
    assert_eq!(conv["accepted"], json!(true));
    assert_eq!((&conv["via_alias"], &conv["via_alias_name"]), (&json!(app), &json!("Ana from MyApp")));
    let contact = ana.rpc("get_contact", json!({ "account_id": bob_acc.account_id })).await.unwrap();
    assert_eq!((&contact["via_alias"], &contact["via_alias_name"]), (&json!(app), &json!("Ana from MyApp")));
    // Ana did not look Bob up through anything: he is named as before on her side.
    assert_eq!(contact["found_alias"], Value::Null);

    // Looking Ana up by number afterwards does not undo how Bob has her.
    assert_eq!(bob.find(&ana_acc.number).await.unwrap().display_name, "Ana from MyApp");
    assert_eq!(bob.conversation_with(&ana_acc.account_id).await["found_alias"], json!(app));

    // Ana renames the alias: her label follows at once, Bob's name on his next lookup.
    let list = ana.rpc("set_alias_name", json!({ "alias": app, "name": "MyApp support" })).await.unwrap();
    assert_eq!(list["aliases"][0]["name"], json!("MyApp support"));
    assert_eq!(ana.conversation_with(&bob_acc.account_id).await["via_alias_name"], json!("MyApp support"));
    assert_eq!(bob.conversation_with(&ana_acc.account_id).await["title"], json!("Ana from MyApp"));
    bob.find(&app).await.unwrap();
    assert_eq!(bob.conversation_with(&ana_acc.account_id).await["title"], json!("MyApp support"));
    // Only the owner names an alias.
    assert_eq!(bob.rpc("set_alias_name", json!({ "alias": app, "name": "Bob's" })).await.unwrap_err().code.as_str(), "not_found");

    // He looked the alias up again, so his next message says so again; Ana answers it and he
    // stops. Later Bob comes back through the other alias, which has no name: her label
    // changes to it, and he has her under the alias itself (she has no profile name).
    bob.write_to(&ana_acc.account_id, "still me").await;
    ana.wait_message("still me").await;
    ana.rpc("send_message", json!({ "conversation_id": ana_conv, "text": "how can I help?" })).await.unwrap();
    bob.wait_message("how can I help?").await;
    for _ in 0..50 {
        if bob.announcing().await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(bob.announcing().await.is_empty(), "still announcing after the answer");
    assert_eq!(bob.find(&shop).await.unwrap().display_name, format!("@{shop}"));
    bob.write_to(&ana_acc.account_id, "now from the shop").await;
    ana.wait_message("now from the shop").await;
    let conv = ana.conversation_with(&bob_acc.account_id).await;
    assert_eq!((&conv["via_alias"], &conv["via_alias_name"]), (&json!(shop), &Value::Null));
    let conv = bob.conversation_with(&ana_acc.account_id).await;
    assert_eq!((&conv["title"], &conv["found_alias"]), (&json!(format!("@{shop}")), &json!(shop)));

    // A name Bob gives her himself wins over the alias' name; the alias stays under it.
    bob.find(&app).await.unwrap();
    bob.rpc("rename_contact", json!({ "account_id": ana_acc.account_id, "name": "Ana P." })).await.unwrap();
    let conv = bob.conversation_with(&ana_acc.account_id).await;
    assert_eq!((&conv["title"], &conv["found_alias"]), (&json!("Ana P."), &json!(app)));

    // Removing the name: the alias is shown as it was before names existed.
    let list = ana.rpc("set_alias_name", json!({ "alias": app, "name": "" })).await.unwrap();
    assert_eq!(list["aliases"][0]["name"], Value::Null);
    let carol = Client::new("carol");
    carol.register("carol").await;
    let found = carol.find(&app).await.unwrap();
    assert_eq!((found.display_name.as_str(), found.alias_name), (format!("@{app}").as_str(), None));
}
