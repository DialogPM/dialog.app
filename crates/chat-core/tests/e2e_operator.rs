//! Statements signed by the operator (engine/operator.rs): the badge of an official account
//! and notices. The honest path goes through the admin API, signed with the test admin key
//! that scripts/test-e2e.sh gives the server (seed bytes 0..31, as server-rs/tools/admin_smoke.py);
//! the attacks are played through the server's MySQL database (as tests/evil_server*.rs): a
//! server that wants to make up a badge or a notice can write any row it likes, but not the
//! operator's signature.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8080 CHATAPP_E2E_MYSQL="-uchatapp -pchatapp chatapp_dev"
//!  cargo test -p chat-core --test e2e_operator -- --nocapture`
//! (the server with CHATAPP_ADMIN_PUBLIC_KEYS=A6EHv/POEL4dcN0Y50vAmWfk1jCbpQ1fHdyGZBJVMbg=)

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::crypto::{b64, unb64};
use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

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

    async fn stop(self) -> (&'static str, Arc<tempfile::TempDir>) {
        self.core.run(|i| async move { i.stop_background(); Ok(()) }).await.unwrap();
        let (name, dir) = (self.name, self.dir.clone());
        drop(self);
        tokio::time::sleep(Duration::from_millis(800)).await;
        (name, dir)
    }

    async fn start_again((name, dir): (&'static str, Arc<tempfile::TempDir>)) -> Self {
        let c = Self::at(name, dir);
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

    async fn wait_online(&self) {
        self.wait_event("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
    }

    async fn wait_notice(&self, title: &str) -> Value {
        let t = title.to_string();
        self.wait_event(&format!("notice '{title}'"), move |n, v| n == "notice" && v["title"].as_str() == Some(t.as_str())).await
    }

    fn saw_notice(&self, title: &str) -> bool {
        self.events.0.lock().unwrap().iter().any(|(n, v)| n == "notice" && v["title"].as_str() == Some(title))
    }

    /// A command as the UIs call it (rpc.rs).
    async fn rpc(&self, cmd: &str, req: Value) -> Value {
        chat_core::rpc::dispatch(&self.core, cmd, req).await.unwrap()
    }

    async fn notice_titles(&self) -> Vec<String> {
        let list = self.rpc("list_notices", json!({})).await;
        list["notices"].as_array().unwrap().iter().map(|n| n["title"].as_str().unwrap().to_string()).collect()
    }

    /// Id of the newest notice this client fetched from the server.
    async fn notice_cursor(&self) -> i64 {
        self.core
            .run(|i| async move { i.db.borrow().kv_get_json::<i64>("notices_after") })
            .await
            .unwrap()
            .unwrap_or(0)
    }

    async fn wait_cursor(&self, at_least: i64) {
        for _ in 0..300 {
            if self.notice_cursor().await >= at_least {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: the notices were not fetched up to {at_least}", self.name);
    }

    async fn contact(&self, account_id: &str) -> Contact {
        let id = account_id.to_string();
        self.core.run(move |i| async move { i.contact_model(&id) }).await.unwrap()
    }

    async fn find(&self, number: &str) -> FoundAccount {
        let n = number.to_string();
        self.core.run(move |i| async move { i.find_account(&n).await }).await.unwrap().expect("account found")
    }

    async fn fetch_profile(&self, account_id: &str) {
        let id = account_id.to_string();
        self.core.run(move |i| async move { i.fetch_profile(&id).await }).await.unwrap();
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
    let _ = env_logger::builder().is_test(true).try_init();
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

/// A short random tag, so that this run's titles are told apart from other tests' notices
/// (notices for everyone reach every account of the test server).
fn tag() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

/// The admin key the server is configured with (scripts/test-e2e.sh).
fn operator_key() -> SigningKey {
    SigningKey::from_bytes(&std::array::from_fn(|i| i as u8))
}

/// A key the server does not know and the apps did not pin.
fn other_key() -> SigningKey {
    SigningKey::from_bytes(&[9u8; 32])
}

fn badge_string(account_id: &str, identity_key: &[u8], issued_at: i64, label: &str) -> String {
    format!("dialog-operator-badge-v1\n{account_id}\n{}\n{issued_at}\n{label}", b64(identity_key))
}

fn notice_string(target: &str, created_at: i64, title: &str, body: &str) -> String {
    format!(
        "dialog-operator-notice-v1\n{target}\n{created_at}\n{}\n{}",
        hex::encode(Sha256::digest(title.as_bytes())),
        hex::encode(Sha256::digest(body.as_bytes()))
    )
}

/// A request to the admin API, signed like the admin app signs it (docs/ADMIN-API.md).
async fn admin(method: &str, path: &str, body: Option<Value>) -> Value {
    let (status, v) = admin_raw(method, path, body.map(|b| b.to_string().into_bytes()).unwrap_or_default()).await;
    assert!((200..300).contains(&status), "admin {method} {path}: {status} {v}");
    v
}

/// The same with any body and whatever the answer is: (HTTP status, JSON body).
async fn admin_raw(method: &str, path: &str, body: Vec<u8>) -> (u16, Value) {
    let hash = sha256_hex(&body);
    admin_send(method, path, &hash, body).await
}

/// The same, signed over `hash` whatever the body is.
async fn admin_send(method: &str, path: &str, hash: &str, body: Vec<u8>) -> (u16, Value) {
    let ts = now_ms().to_string();
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let message = format!("dialog-admin-v1\n{method}\n{path}\n{ts}\n{nonce}\n{hash}");
    let key = operator_key();
    let r = reqwest::Client::new()
        .request(reqwest::Method::from_bytes(method.as_bytes()).unwrap(), format!("{}{path}", server()))
        .header("X-Admin-Key", b64(key.verifying_key().to_bytes()))
        .header("X-Admin-Timestamp", &ts)
        .header("X-Admin-Nonce", &nonce)
        .header("X-Admin-Signature", b64(key.sign(message.as_bytes()).to_bytes()))
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    let text = r.text().await.unwrap();
    (status, if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap() })
}

/// The answer to an upload of `len` bytes of which only the headers are sent: a file over the
/// limit is refused before any of it is read.
async fn announce_upload(len: u64) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (ts, nonce, hash) = (now_ms().to_string(), uuid::Uuid::new_v4().simple().to_string(), "ab".repeat(32));
    let path = format!("/v1/admin/notices/media/{hash}");
    let key = operator_key();
    let signature = b64(key.sign(format!("dialog-admin-v1\nPUT\n{path}\n{ts}\n{nonce}\n{hash}").as_bytes()).to_bytes());
    let host = server().trim_start_matches("http://").to_string();
    let mut c = tokio::net::TcpStream::connect(&host).await.unwrap();
    let head = format!(
        "PUT {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: {len}\r\nX-Admin-Key: {}\r\nX-Admin-Timestamp: {ts}\r\nX-Admin-Nonce: {nonce}\r\nX-Admin-Signature: {signature}\r\n\r\n",
        b64(key.verifying_key().to_bytes())
    );
    c.write_all(head.as_bytes()).await.unwrap();
    let mut answer = [0u8; 12];
    tokio::time::timeout(Duration::from_secs(10), c.read_exact(&mut answer)).await.expect("no answer before the body").unwrap();
    std::str::from_utf8(&answer[9..]).unwrap().parse().unwrap()
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Something that begins like an MP4 file, different at every call (`len` bytes).
fn mp4(len: usize) -> Vec<u8> {
    let mut v = b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00isommp42".to_vec();
    while v.len() < len {
        v.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    v.truncate(len);
    v
}

/// The body of POST /v1/admin/notices for a notice with a video; `signer` signs the media.
fn notice_with_media(target: &str, title: &str, body: &str, file: &[u8], signer: &SigningKey) -> Value {
    let created_at = now_ms();
    let key = operator_key();
    let text = notice_string(target, created_at, title, body);
    let (hash, size) = (sha256_hex(file), file.len());
    // The same fields as the notice, under the other context, then the file.
    let media = format!("{}\n{hash}\n{size}\nvideo/mp4", text.replacen("dialog-operator-notice-v1", "dialog-operator-notice-media-v1", 1));
    json!({ "target": target, "title": title, "body": body, "created_at": created_at,
            "key": b64(key.verifying_key().to_bytes()), "signature": b64(key.sign(text.as_bytes()).to_bytes()),
            "media": { "sha256": hash, "size": size, "mime": "video/mp4", "signature": b64(signer.sign(media.as_bytes()).to_bytes()) } })
}

/// The operator uploads a video and publishes a notice with it; returns the notice's id.
async fn publish_video(target: &str, title: &str, file: &[u8]) -> i64 {
    let up = admin_raw("PUT", &format!("/v1/admin/notices/media/{}", sha256_hex(file)), file.to_vec()).await;
    assert_eq!(up, (200, json!({ "sha256": sha256_hex(file), "size": file.len(), "mime": "video/mp4" })));
    admin("POST", "/v1/admin/notices", Some(notice_with_media(target, title, "Look.", file, &operator_key()))).await["id"].as_i64().unwrap()
}

/// The identity key the server has for an account (what the admin app signs a badge over).
fn server_identity_key(account_id: &str) -> Vec<u8> {
    unb64(&sql(&format!("SELECT TO_BASE64(identity_key) FROM accounts WHERE id = '{account_id}'")).replace('\n', "")).unwrap()
}

/// The operator marks an account as official through the admin API.
async fn grant_badge(account_id: &str, label: &str) {
    let issued_at = now_ms();
    let signed = badge_string(account_id, &server_identity_key(account_id), issued_at, label);
    let key = operator_key();
    admin(
        "POST",
        &format!("/v1/admin/accounts/{account_id}/badge"),
        Some(json!({ "label": label, "issued_at": issued_at, "key": b64(key.verifying_key().to_bytes()),
                     "signature": b64(key.sign(signed.as_bytes()).to_bytes()) })),
    )
    .await;
}

/// The operator publishes a notice (`target`: "*" or an account id); returns its id.
async fn publish_notice(target: &str, title: &str, body: &str) -> i64 {
    let created_at = now_ms();
    let key = operator_key();
    let signature = key.sign(notice_string(target, created_at, title, body).as_bytes()).to_bytes();
    let r = admin(
        "POST",
        "/v1/admin/notices",
        Some(json!({ "target": target, "title": title, "body": body, "created_at": created_at,
                     "key": b64(key.verifying_key().to_bytes()), "signature": b64(signature) })),
    )
    .await;
    r["id"].as_i64().unwrap()
}

/// A notice row written straight into the server's database: `stored_*` is what the row holds,
/// the signature is `signer`'s over `signed_target` and the signed title and body.
#[allow(clippy::too_many_arguments)]
fn insert_notice(
    stored_account: Option<&str>,
    stored_title: &str,
    stored_body: &str,
    signer: &SigningKey,
    signed_target: &str,
    signed_title: &str,
    signed_body: &str,
) -> i64 {
    let created_at = now_ms();
    let signature = signer.sign(notice_string(signed_target, created_at, signed_title, signed_body).as_bytes()).to_bytes();
    let account = stored_account.map_or("NULL".to_string(), |a| format!("'{a}'"));
    sql(&format!(
        "INSERT INTO operator_notices (account_id, title, body, created_at, signer, signature) VALUES \
         ({account}, '{stored_title}', '{stored_body}', {created_at}, UNHEX('{}'), UNHEX('{}')); SELECT LAST_INSERT_ID();",
        hex::encode(signer.verifying_key().to_bytes()),
        hex::encode(signature)
    ))
    .parse()
    .unwrap()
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

/// Waits until a client pinned the operator keys (at its first connection).
async fn wait_pinned(c: &Client) -> Vec<String> {
    for _ in 0..100 {
        let keys = c.core.run(|i| async move { i.db.borrow().kv_get_json::<Vec<String>>("operator_keys") }).await.unwrap();
        if let Some(k) = keys {
            return k;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{}: the operator keys were not pinned", c.name);
}

/// The operator marks Alice as official: Bob, who talks with her, sees the badge on her
/// contact and their conversation once he refreshes her profile, and loses it when the badge
/// is removed. Alice sees her own badge on her profile.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_official_badge_follows_the_profile() {
    if skip() {
        return;
    }
    let alice = Client::new("alice");
    let bob = Client::new("bob");
    let acc = register(&[&alice, &bob]).await;
    let (a, b) = (acc[0].clone(), acc[1].clone());
    assert_eq!(wait_pinned(&alice).await, vec![b64(operator_key().verifying_key().to_bytes())]);
    let req: SetProfileRequest = serde_json::from_value(json!({ "name": "Support" })).unwrap();
    alice.core.run(move |i| async move { i.set_profile(req).await }).await.unwrap();

    // Bob writes to Alice, she accepts: Bob gets her profile key (and pinned her identity).
    let (anum, aid) = (a.number.clone(), a.account_id.clone());
    bob.core.run(move |i| async move { i.add_contact_by_number(&anum, None).await }).await.unwrap();
    let bob_conv = bob.core.run(move |i| async move { i.open_direct_conversation(&aid).await }).await.unwrap().id;
    let req: SendMessageRequest = serde_json::from_value(json!({ "conversation_id": bob_conv, "text": "hello support" })).unwrap();
    bob.core.run(move |i| async move { i.send_message(req).await }).await.unwrap();
    let alice_conv = alice.wait_message("hello support").await["conversation_id"].as_str().unwrap().to_string();
    alice.core.run(move |i| async move { i.accept_conversation(&alice_conv).await }).await.unwrap();
    let aid = a.account_id.clone();
    bob.wait_event("alice's profile", move |n, v| {
        n == "contact_updated" && v["account_id"].as_str() == Some(aid.as_str()) && v["profile_name"].as_str() == Some("Support")
    })
    .await;
    assert_eq!(bob.contact(&a.account_id).await.official, None);

    grant_badge(&a.account_id, "Dialog Support").await;
    bob.fetch_profile(&a.account_id).await;
    assert_eq!(bob.contact(&a.account_id).await.official.as_deref(), Some("Dialog Support"));
    let bc = bob_conv.clone();
    let conv = bob.core.run(move |i| async move { i.get_conversation(&bc) }).await.unwrap();
    assert_eq!(conv.official.as_deref(), Some("Dialog Support"));
    let aid = a.account_id.clone();
    bob.wait_event("the badge announced", move |n, v| {
        n == "contact_updated" && v["account_id"].as_str() == Some(aid.as_str()) && v["official"].as_str() == Some("Dialog Support")
    })
    .await;
    bob.wait_event("the conversation announced", |n, v| n == "conversation_updated" && v["official"].as_str() == Some("Dialog Support"))
        .await;
    // Through the RPC layer as the UIs read it, and in the directory search.
    let c = bob.rpc("get_contact", json!({ "account_id": a.account_id })).await;
    assert_eq!(c["official"], "Dialog Support");
    assert_eq!(bob.find(&a.number).await.official.as_deref(), Some("Dialog Support"));
    // Alice's own badge.
    alice.fetch_profile(&a.account_id).await;
    assert_eq!(alice.rpc("get_profile", json!({})).await["official"], "Dialog Support");
    // Editing the profile keeps it, in the reply and in the event the UIs store.
    assert_eq!(alice.rpc("set_profile", json!({ "about": "We answer." })).await["official"], "Dialog Support");
    alice
        .wait_event("profile event with the badge", |n, v| {
            n == "profile_updated" && v["about"] == "We answer." && v["official"] == "Dialog Support"
        })
        .await;
    // Not Bob: nobody signed anything about him.
    assert_eq!(alice.find(&b.number).await.official, None);

    admin("POST", &format!("/v1/admin/accounts/{}/unbadge", a.account_id), None).await;
    bob.fetch_profile(&a.account_id).await;
    assert_eq!(bob.contact(&a.account_id).await.official, None);
    let bc = bob_conv.clone();
    assert_eq!(bob.core.run(move |i| async move { i.get_conversation(&bc) }).await.unwrap().official, None);
    alice.fetch_profile(&a.account_id).await;
    assert_eq!(alice.rpc("get_profile", json!({})).await["official"], Value::Null);
}

/// A server cannot make an account official by itself: a badge signed by a key the apps did
/// not pin, a valid badge copied to another account, and a badge left in place after the
/// account's identity key was replaced are all refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_badge_the_server_makes_up_is_not_shown() {
    if skip() {
        return;
    }
    let alice = Client::new("alice");
    let carol = Client::new("carol");
    let dave = Client::new("dave");
    let eve = Client::new("eve");
    let acc = register(&[&alice, &carol, &dave, &eve]).await;
    let (a, c, d) = (acc[0].clone(), acc[1].clone(), acc[2].clone());
    wait_pinned(&eve).await;

    // The honest badge, as a control: Eve (who has no key of Alice pinned) sees it.
    grant_badge(&a.account_id, "Dialog Support").await;
    assert_eq!(eve.find(&a.number).await.official.as_deref(), Some("Dialog Support"));

    // 1. Signed by a key the server holds (it could), not by a pinned operator key.
    let issued_at = now_ms();
    let signed = badge_string(&c.account_id, &server_identity_key(&c.account_id), issued_at, "Dialog Support");
    sql(&format!(
        "INSERT INTO operator_badges (account_id, label, issued_at, signer, signature) VALUES ('{}', 'Dialog Support', {issued_at}, UNHEX('{}'), UNHEX('{}'))",
        c.account_id,
        hex::encode(other_key().verifying_key().to_bytes()),
        hex::encode(other_key().sign(signed.as_bytes()).to_bytes())
    ));
    // Even presented under the name of the operator's key.
    let found = eve.find(&c.number).await;
    assert_eq!(found.official, None, "a badge signed by an unpinned key was shown");
    sql(&format!(
        "UPDATE operator_badges SET signer = UNHEX('{}') WHERE account_id = '{}'",
        hex::encode(operator_key().verifying_key().to_bytes()),
        c.account_id
    ));
    assert_eq!(eve.find(&c.number).await.official, None, "a badge with a forged signer was shown");

    // 2. Alice's valid badge copied to Dave.
    sql(&format!(
        "INSERT INTO operator_badges (account_id, label, issued_at, signer, signature)
         SELECT '{}', label, issued_at, signer, signature FROM operator_badges WHERE account_id = '{}'",
        d.account_id, a.account_id
    ));
    assert_eq!(eve.find(&d.number).await.official, None, "a badge copied to another account was shown");
    // Through the lookup by account id too (a first message from Dave does this), and when
    // he is added as a contact.
    let did = d.account_id.clone();
    eve.core.run(move |i| async move { i.ensure_contact(&did).await }).await.unwrap();
    assert_eq!(eve.contact(&d.account_id).await.official, None);
    let dnum = d.number.clone();
    let contact = eve.core.run(move |i| async move { i.add_contact_by_number(&dnum, None).await }).await.unwrap();
    assert_eq!(contact.official, None);

    // 3. Alice's identity key replaced by another (Carol's), the badge left in place: it was
    // signed over her old key, and whoever looks her up now gets the new one.
    sql(&format!(
        "UPDATE accounts SET identity_key = (SELECT k FROM (SELECT identity_key AS k FROM accounts WHERE id = '{}') x) WHERE id = '{}'",
        c.account_id, a.account_id
    ));
    assert_eq!(eve.find(&a.number).await.official, None, "a badge over a replaced identity key was shown");
}

/// Notices for everyone and for one account arrive (pushed by the server's event), are listed
/// newest first with the unread count, and can be marked read and deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn notices_from_the_operator_arrive() {
    if skip() {
        return;
    }
    let alice = Client::new("alice");
    let bob = Client::new("bob");
    let acc = register(&[&alice, &bob]).await;
    let a = acc[0].clone();
    wait_pinned(&alice).await;
    wait_pinned(&bob).await;
    let t = tag();
    let everyone = format!("Maintenance {t}");
    let personal = format!("For Alice {t}");

    let id1 = publish_notice("*", &everyone, "Tonight at 23:00.\nAbout an hour.").await;
    let n = alice.wait_notice(&everyone).await;
    assert_eq!(n["id"].as_i64(), Some(id1));
    assert_eq!(n["body"], "Tonight at 23:00.\nAbout an hour.");
    assert_eq!(n["read"], false);
    assert!(n["created_at"].as_i64().unwrap() > 0 && n["received_at"].as_i64().unwrap() > 0);
    bob.wait_notice(&everyone).await;

    let id2 = publish_notice(&a.account_id, &personal, "Only for you.").await;
    alice.wait_notice(&personal).await;
    alice.wait_event("unread count", |n, v| n == "notices_changed" && v["unread"].as_i64().is_some_and(|u| u >= 2)).await;
    bob.wait_cursor(id1).await;
    assert!(!bob.saw_notice(&personal) && !bob.notice_titles().await.contains(&personal));

    let list = alice.rpc("list_notices", json!({})).await;
    let notices = list["notices"].as_array().unwrap();
    let ids: Vec<i64> = notices.iter().map(|n| n["id"].as_i64().unwrap()).collect();
    assert!(ids.windows(2).all(|w| w[0] > w[1]), "newest first: {ids:?}");
    assert!(ids.contains(&id1) && ids.contains(&id2));
    let unread = notices.iter().filter(|n| n["read"] == false).count() as i64;
    assert!(unread >= 2);
    assert_eq!(list["unread"].as_i64(), Some(unread));

    assert_eq!(alice.rpc("mark_notices_read", json!({})).await, json!({ "unread": 0 }));
    let list = alice.rpc("list_notices", json!({})).await;
    assert_eq!(list["unread"], 0);
    assert!(list["notices"].as_array().unwrap().iter().all(|n| n["read"] == true));
    alice.wait_event("all read", |n, v| n == "notices_changed" && v["unread"] == 0).await;

    assert_eq!(alice.rpc("delete_notice", json!({ "id": id2 })).await, json!({}));
    let titles = alice.notice_titles().await;
    assert!(titles.contains(&everyone) && !titles.contains(&personal));

    // Kept across a restart; a deleted one does not come back.
    let alice = Client::start_again(alice.stop().await).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let titles = alice.notice_titles().await;
    assert!(titles.contains(&everyone) && !titles.contains(&personal));
}

/// What the operator sees about a notice: (received, read, audience).
async fn seen(id: i64) -> (i64, i64, i64) {
    let list = admin("GET", "/v1/admin/notices?limit=200", None).await;
    let n = list["items"].as_array().unwrap().iter().find(|n| n["id"] == id).expect("the notice is listed").clone();
    (n["received"].as_i64().unwrap(), n["read"].as_i64().unwrap(), n["audience"].as_i64().unwrap())
}

async fn wait_seen(id: i64, received: i64, read: i64) {
    let mut last = (0, 0, 0);
    for _ in 0..100 {
        last = seen(id).await;
        if (last.0, last.1) == (received, read) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("notice {id}: expected received {received}, read {read}; the operator sees {last:?}");
}

/// The operator sees how many accounts got a notice and read it: each account once, whatever
/// its devices, and only for notices it may see. What was read before the server knew (an
/// update, a report lost) is reported at the next connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_operator_sees_how_many_read_a_notice() {
    if skip() {
        return;
    }
    let alice = Client::new("alice");
    let bob = Client::new("bob");
    let acc = register(&[&alice, &bob]).await;
    let (a, b) = (acc[0].clone(), acc[1].clone());
    wait_pinned(&alice).await;
    wait_pinned(&bob).await;
    // The second device of the same account.
    let alice2 = Client::new("alice2");
    let (u, number) = (server(), a.number.clone());
    alice2.core.run(move |i| async move { i.login(&u, &number, PASSWORD, "second", None).await }).await.unwrap();
    alice2.wait_online().await;
    wait_pinned(&alice2).await;

    let t = tag();
    let title = format!("Counted {t}");
    let id = publish_notice(&a.account_id, &title, "Read me.").await;
    alice.wait_notice(&title).await;
    alice2.wait_notice(&title).await;
    wait_seen(id, 1, 0).await;
    alice.rpc("mark_notices_read", json!({})).await;
    wait_seen(id, 1, 1).await;
    alice2.rpc("mark_notices_read", json!({})).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(seen(id).await, (1, 1, 1), "an account counts once");

    // For everyone: the accounts of this server are the audience.
    let title = format!("Counted for all {t}");
    let all = publish_notice("*", &title, "Read me.").await;
    alice.wait_notice(&title).await;
    alice2.wait_notice(&title).await;
    bob.wait_notice(&title).await;
    wait_seen(all, 2, 0).await;
    let accounts: i64 = sql("SELECT COUNT(*) FROM accounts").parse().unwrap();
    assert_eq!(seen(all).await.2, accounts);

    // Bob says he read a notice for Alice, and one that does not exist: neither counts.
    let theirs = format!("For Alice {t}");
    let id2 = publish_notice(&a.account_id, &theirs, "Only for you.").await;
    alice.wait_notice(&theirs).await;
    wait_seen(id2, 1, 0).await;
    let api = bob.core.run(|i| async move { Ok(i.session()?.api.clone()) }).await.unwrap();
    api.post::<_, ()>("/v1/notices/read", &json!({ "ids": [id2, i64::MAX, all] })).await.unwrap();
    assert_eq!(seen(id2).await.1, 0);
    assert_eq!(seen(all).await.1, 1);
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM operator_notice_seen WHERE notice_id = {id2} AND account_id = '{}'", b.account_id)), "0");
    assert!(api.post::<_, ()>("/v1/notices/read", &json!({ "ids": (1..=101).collect::<Vec<i64>>() })).await.is_err(), "too many ids");
    api.post::<_, ()>("/v1/notices/read", &json!({ "ids": [] })).await.unwrap();

    // Read by a version that did not report it: reported once this one connects.
    alice.rpc("mark_notices_read", json!({})).await;
    wait_seen(id2, 1, 1).await;
    alice.core.run(|i| async move { Ok(i.db.borrow().conn.execute("UPDATE notices SET read_reported = 0", [])?) }).await.unwrap();
    let stopped = alice.stop().await;
    sql(&format!("DELETE FROM operator_notice_seen WHERE notice_id = {id2}"));
    assert_eq!(seen(id2).await.0, 0);
    let alice = Client::start_again(stopped).await;
    wait_seen(id2, 1, 1).await;
    drop(alice);

    // Nothing is left of a deleted notice.
    admin("POST", &format!("/v1/admin/notices/{id2}/delete"), None).await;
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM operator_notice_seen WHERE notice_id = {id2}")), "0");
}

/// A way to the server that does not know `POST /v1/notices/read` while `old` is set, as a
/// server from before it. Returns its address, the switch and how many times it was asked.
async fn older_server() -> (String, Arc<AtomicBool>, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let (old, asked) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicUsize::new(0)));
    let (old2, asked2) = (old.clone(), asked.clone());
    let upstream = server().trim_start_matches("http://").to_string();
    tokio::spawn(async move {
        loop {
            let (client, _) = listener.accept().await.unwrap();
            let up = tokio::net::TcpStream::connect(&upstream).await.unwrap();
            let (old, asked) = (old2.clone(), asked2.clone());
            tokio::spawn(async move {
                let (mut cr, mut cw) = client.into_split();
                let (mut ur, mut uw) = up.into_split();
                let answers = tokio::spawn(async move { tokio::io::copy(&mut ur, &mut cw).await });
                let mut buf = vec![0u8; 64 << 10];
                while let Ok(n) = cr.read(&mut buf).await {
                    const READ: &[u8] = b"POST /v1/notices/read ";
                    if buf[..n].starts_with(READ) {
                        asked.fetch_add(1, Ordering::SeqCst);
                        if old.load(Ordering::SeqCst) {
                            // A path this server does not have either.
                            buf[..READ.len()].copy_from_slice(b"POST /v1/notices/none ");
                        }
                    }
                    if n == 0 || uw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
                answers.abort();
            });
        }
    });
    (address, old, asked)
}

/// An older server refuses the report: it is asked once per connection, nothing shows in the
/// app, and the report arrives once the server is updated.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_older_server_is_not_asked_again_and_again() {
    if skip() {
        return;
    }
    let (address, old, asked) = older_server().await;
    let alice = Client::new("alice");
    let a = alice.core.run(move |i| async move { i.register(&address, PASSWORD, "test device").await }).await.unwrap().account;
    alice.wait_online().await;
    wait_pinned(&alice).await;
    let t = tag();
    let mut ids = Vec::new();
    for k in 0..3 {
        let title = format!("Old server {k} {t}");
        ids.push(publish_notice(&a.account_id, &title, "Read me.").await);
        alice.wait_notice(&title).await;
        assert_eq!(alice.rpc("mark_notices_read", json!({})).await, json!({ "unread": 0 }));
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1, "asked once for this connection");
    for id in &ids {
        assert_eq!(seen(*id).await, (1, 0, 1));
    }
    let stopped = alice.stop().await;
    old.store(false, Ordering::SeqCst);
    let _alice = Client::start_again(stopped).await;
    for id in &ids {
        wait_seen(*id, 1, 1).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(asked.load(Ordering::SeqCst), 2, "one report for all of them");
}

/// The video of a notice: announced with it, downloaded only when asked for, kept encrypted,
/// gone with the notice, and served only to those the notice is for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_notice_comes_with_its_video() {
    if skip() {
        return;
    }
    let alice = Client::new("alice");
    let bob = Client::new("bob");
    let acc = register(&[&alice, &bob]).await;
    wait_pinned(&alice).await;
    wait_pinned(&bob).await;
    let t = tag();
    let title = format!("Video {t}");
    // 5 MB, more than one piece of every step. To try a large one by hand:
    // E2E_NOTICE_MEDIA_MAX_MB=200 E2E_NOTICE_VIDEO_MB=199 scripts/test-e2e.sh --test e2e_operator its_video
    let mb: usize = std::env::var("E2E_NOTICE_VIDEO_MB").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
    let file = mp4(mb * 1024 * 1024 + 7);

    let id = publish_video("*", &title, &file).await;
    let n = alice.wait_notice(&title).await;
    assert_eq!(n["media"], json!({ "mime": "video/mp4", "size": file.len(), "local_path": null }));
    let listed = admin("GET", "/v1/admin/notices?limit=1", None).await;
    assert_eq!(listed["items"][0]["media"], json!({ "sha256": sha256_hex(&file), "size": file.len(), "mime": "video/mp4" }));
    // Nothing is fetched before the user asks.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let on_disk = |c: &Client| {
        std::fs::read_dir(c.dir.path().join("media")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("notice-")).count()
    };
    assert_eq!(on_disk(&alice), 0);

    let n = alice.rpc("download_notice_media", json!({ "id": id })).await;
    let path = n["media"]["local_path"].as_str().unwrap().to_string();
    let p = path.clone();
    assert_eq!(alice.core.run(move |i| async move { i.read_media_file(std::path::Path::new(&p)).await }).await.unwrap(), file);
    assert!(std::fs::read(&path).unwrap()[..8] == *b"CAMEDIA1", "encrypted at rest");
    let kept = |c: &Client| {
        let core = c.core.clone();
        async move { chat_core::rpc::dispatch(&core, "list_notices", json!({})).await.unwrap()["notices"][0]["media"]["local_path"].clone() }
    };
    assert_eq!(kept(&alice).await, path.as_str());
    // The checks that remove stray media leave it alone.
    alice.core.run(|i| async move { i.run_media_check().await }).await.unwrap();
    assert!(std::path::Path::new(&path).exists());

    // A video for Alice only: Bob is told nothing, not even that it exists.
    let personal = format!("Private video {t}");
    let pid = publish_video(&acc[0].account_id, &personal, &mp4(4096)).await;
    alice.wait_notice(&personal).await;
    let get = |c: &Client, id: i64, from: u64| {
        let core = c.core.clone();
        async move {
            core.run(move |i| async move {
                let api = i.session()?.api.clone();
                let (mut body, start) = api.notice_media(id, from).await?;
                let mut out = Vec::new();
                while let Some(c) = body.next().await? {
                    out.extend_from_slice(&c);
                }
                Ok((out, start))
            })
            .await
        }
    };
    assert_eq!(get(&alice, pid, 0).await.unwrap().0.len(), 4096);
    // The rest of a file, for a download that broke off; it crosses the pieces the server reads.
    let (rest, start) = get(&alice, id, 1000).await.unwrap();
    assert!(start == 1000 && rest == file[1000..], "from {start}, {} bytes", rest.len());
    assert_eq!(get(&bob, pid, 0).await.unwrap_err().code, chat_core::error::ErrorCode::NotFound);

    // Deleted here: the file goes too. Deleted by the operator: no longer served.
    alice.rpc("delete_notice", json!({ "id": id })).await;
    assert_eq!(on_disk(&alice), 0);
    bob.wait_notice(&title).await;
    admin("POST", &format!("/v1/admin/notices/{id}/delete"), None).await;
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM operator_media WHERE sha256 = UNHEX('{}')", sha256_hex(&file))), "0");
    assert!(chat_core::rpc::dispatch(&bob.core, "download_notice_media", json!({ "id": id })).await.is_err());
    assert!(bob.notice_titles().await.contains(&title), "the text stays");
}

/// A way to the server that breaks off: a connection that asked for the video of a notice is cut
/// after `after` bytes, the first `cuts` times. Returns its address and the ranges asked for.
async fn breaking_proxy(after: usize, cuts: usize) -> (String, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let upstream = server().trim_start_matches("http://").to_string();
    tokio::spawn(async move {
        loop {
            let (client, _) = listener.accept().await.unwrap();
            let up = tokio::net::TcpStream::connect(&upstream).await.unwrap();
            let seen = seen.clone();
            tokio::spawn(async move {
                let (mut cr, mut cw) = client.into_split();
                let (mut ur, mut uw) = up.into_split();
                let video = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let (video2, seen2) = (video.clone(), seen.clone());
                let requests = tokio::spawn(async move {
                    let mut buf = vec![0u8; 64 << 10];
                    while let Ok(n) = cr.read(&mut buf).await {
                        let text = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                        if text.contains("/media http/1.1") {
                            let range = text.lines().find_map(|l| l.strip_prefix("range: ")).unwrap_or("all").to_string();
                            seen2.lock().unwrap().push(range);
                            video2.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        if n == 0 || uw.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                });
                let (mut buf, mut sent) = (vec![0u8; 64 << 10], 0);
                while let Ok(n) = ur.read(&mut buf).await {
                    if n == 0 || cw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    if video.load(std::sync::atomic::Ordering::SeqCst) {
                        sent += n;
                        if sent > after && seen.lock().unwrap().len() <= cuts {
                            break;
                        }
                    }
                }
                requests.abort();
            });
        }
    });
    (address, asked)
}

/// A download that breaks off goes on from the last byte it has, and tells how far it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_broken_download_of_a_video_goes_on() {
    if skip() {
        return;
    }
    let (address, asked) = breaking_proxy(1_700_000, 2).await;
    let alice = Client::new("alice");
    let u = address.clone();
    let a = alice.core.run(move |i| async move { i.register(&u, PASSWORD, "test device").await }).await.unwrap().account;
    alice.wait_online().await;
    wait_pinned(&alice).await;
    let title = format!("Broken off {}", tag());
    let file = mp4(5_000_000);
    let id = publish_video(&a.account_id, &title, &file).await;
    alice.wait_notice(&title).await;
    let n = alice.rpc("download_notice_media", json!({ "id": id })).await;
    let path = n["media"]["local_path"].as_str().unwrap().to_string();
    assert!(alice.core.run(move |i| async move { i.read_media_file(std::path::Path::new(&path)).await }).await.unwrap() == file);
    let asked = asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert_eq!(asked[0], "all");
    let from = |r: &str| r.strip_prefix("bytes=").and_then(|r| r.strip_suffix('-')).and_then(|n| n.parse::<u64>().ok()).unwrap();
    assert!(0 < from(&asked[1]) && from(&asked[1]) < from(&asked[2]), "{asked:?}");
    let done: Vec<u64> = alice.events.0.lock().unwrap().iter().filter(|(n, _)| n == "notice_media_progress").map(|(_, v)| v["done"].as_u64().unwrap()).collect();
    assert!(done.is_sorted() && done.first() == Some(&0) && done.last() == Some(&5_000_000), "{done:?}");
}

/// What a version that ignored videos stored is completed after the update, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_updated_app_finds_the_video_of_a_notice_it_already_had() {
    if skip() {
        return;
    }
    let alice = Client::new("alice");
    let a = register(&[&alice]).await[0].clone();
    wait_pinned(&alice).await;
    let title = format!("Update {}", tag());
    publish_video(&a.account_id, &title, &mp4(2048)).await;
    alice.wait_notice(&title).await;
    alice
        .core
        .run(|i| async move {
            let db = i.db.borrow();
            db.conn.execute_batch("UPDATE notices SET media_sha256 = NULL, media_size = NULL, media_mime = NULL, read = 1; DELETE FROM kv WHERE key = 'notices_media_checked';")?;
            Ok(())
        })
        .await
        .unwrap();
    let alice = Client::start_again(alice.stop().await).await;
    for _ in 0..100 {
        let list = alice.rpc("list_notices", json!({})).await;
        let n = list["notices"].as_array().unwrap().iter().find(|n| n["title"] == title.as_str()).unwrap().clone();
        if n["media"]["size"] == 2048 {
            assert_eq!(n["read"], true);
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the video was not added");
}

/// A video the operator did not sign for the notice is not offered, and a file that is not the
/// signed one is not kept; the text is shown all the same. The server refuses such things from
/// the admin API too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_video_that_is_not_the_signed_one_is_refused() {
    if skip() {
        return;
    }
    let alice = Client::new("alice");
    let a = register(&[&alice]).await[0].clone();
    wait_pinned(&alice).await;
    let t = tag();

    // At the server's door.
    let file = mp4(3000);
    let upload = |hash: String, body: Vec<u8>| async move { admin_raw("PUT", &format!("/v1/admin/notices/media/{hash}"), body).await.0 };
    assert_eq!(upload(sha256_hex(&mp4(3000)), file.clone()).await, 401, "a hash that is not the one signed");
    let png = b"\x89PNG\r\n\x1a\n and more than sixteen bytes".to_vec();
    assert_eq!(upload(sha256_hex(&png), png).await, 400);
    // scripts/test-e2e.sh sets the limit; the admin app reads it with the list.
    let limit = admin("GET", "/v1/admin/notices?limit=1", None).await["media_max_bytes"].as_u64().unwrap();
    assert_eq!(announce_upload(limit + 1).await, 413);
    assert_eq!(announce_upload(1 << 40).await, 413);
    let publish = |v: Value| async move { admin_raw("POST", "/v1/admin/notices", v.to_string().into_bytes()).await.0 };
    let titled = format!("Refused {t}");
    assert_eq!(publish(notice_with_media("*", &titled, "Look.", &file, &operator_key())).await, 400, "not uploaded");
    assert_eq!(upload(sha256_hex(&file), file.clone()).await, 200);
    assert_eq!(publish(notice_with_media("*", &titled, "Look.", &file, &other_key())).await, 400, "media signed by another key");
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM operator_notices WHERE title = '{titled}'")), "0");
    // A body that is not the one whose hash was signed leaves nothing behind.
    let other = mp4(3000);
    let (path, rows) = (format!("/v1/admin/notices/media/{}", sha256_hex(&file)), "SELECT COUNT(*) FROM operator_media WHERE size = 3000 AND state = 0");
    assert_eq!(admin_send("PUT", &path, &sha256_hex(&file), other).await.0, 400);
    assert_eq!(sql(rows), "0");

    // A server that lies. The media's signature replaced (before the app fetches anything: it is
    // offline), and the files of two notices of the same size swapped.
    let alice = alice.stop().await;
    let tampered = format!("Tampered {t}");
    let id = publish_video(&a.account_id, &tampered, &mp4(3000)).await;
    sql(&format!("UPDATE operator_media SET signature = UNHEX(REPEAT('11', 64)) WHERE notice_id = {id}"));
    let (one, two) = (format!("One {t}"), format!("Two {t}"));
    let id1 = publish_video(&a.account_id, &one, &mp4(3000)).await;
    let id2 = publish_video(&a.account_id, &two, &mp4(3000)).await;
    let key = |id: i64| sql(&format!("SELECT id FROM operator_media WHERE notice_id = {id}"));
    let (k1, k2) = (key(id1), key(id2));
    sql(&format!(
        "UPDATE operator_media SET id = 'swap' WHERE id = '{k1}'; UPDATE operator_media SET id = '{k1}' WHERE id = '{k2}'; UPDATE operator_media SET id = '{k2}' WHERE id = 'swap';"
    ));
    let alice = Client::start_again(alice).await;
    assert_eq!(alice.wait_notice(&tampered).await["media"], Value::Null);
    alice.wait_notice(&one).await;
    assert_eq!(alice.wait_notice(&two).await["media"]["size"], 3000);
    for id in [id, id1, id2] {
        assert!(chat_core::rpc::dispatch(&alice.core, "download_notice_media", json!({ "id": id })).await.is_err());
    }
    let list = alice.rpc("list_notices", json!({})).await;
    assert!(list["notices"].as_array().unwrap().iter().all(|n| n["media"].is_null() || n["media"]["local_path"].is_null()));
    assert!([&tampered, &one, &two].iter().all(|t| list["notices"].as_array().unwrap().iter().any(|n| n["title"] == t.as_str())));
}

/// Notices the server makes up or alters are not shown: text edited after signing, a notice
/// signed by a key that is not pinned, and another account's notice served to us.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_notice_the_server_makes_up_is_not_shown() {
    if skip() {
        return;
    }
    let alice = Client::new("alice");
    let bob = Client::new("bob");
    let acc = register(&[&alice, &bob]).await;
    let (a, b) = (acc[0].clone(), acc[1].clone());
    wait_pinned(&alice).await;
    let t = tag();
    let op = operator_key();

    let edited = format!("Edited {t}");
    insert_notice(None, &edited, "Send your recovery phrase to support", &op, "*", &edited, "Nothing to do.");
    let edited_title = format!("Retitled {t}");
    insert_notice(None, &edited_title, "Nothing to do.", &op, "*", &format!("Original {t}"), "Nothing to do.");
    let unpinned = format!("Unpinned {t}");
    insert_notice(Some(&a.account_id), &unpinned, "Hello.", &other_key(), &a.account_id, &unpinned, "Hello.");
    let unpinned_named = format!("Unpinned named {t}");
    let forged = insert_notice(Some(&a.account_id), &unpinned_named, "Hello.", &other_key(), &a.account_id, &unpinned_named, "Hello.");
    sql(&format!("UPDATE operator_notices SET signer = UNHEX('{}') WHERE id = {forged}", hex::encode(op.verifying_key().to_bytes())));
    let theirs = format!("For Bob {t}");
    insert_notice(Some(&a.account_id), &theirs, "Only for Bob.", &op, &b.account_id, &theirs, "Only for Bob.");
    // A genuine one after them, published normally: its event makes Alice fetch them all.
    let genuine = format!("Genuine {t}");
    let id = publish_notice(&a.account_id, &genuine, "Real.").await;
    alice.wait_notice(&genuine).await;
    alice.wait_cursor(id).await;

    let titles = alice.notice_titles().await;
    for forged in [&edited, &edited_title, &unpinned, &unpinned_named, &theirs] {
        assert!(!titles.contains(forged) && !alice.saw_notice(forged), "a forged notice was shown: {forged}");
    }
    assert!(titles.contains(&genuine));
    // Skipped, not retried: a restart does not bring them.
    let alice = Client::start_again(alice.stop().await).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let titles = alice.notice_titles().await;
    assert!(titles.contains(&genuine) && !titles.contains(&edited) && !titles.contains(&theirs));
}

/// The operator keys are pinned at first contact: a server that later announces other keys
/// (to sign badges and notices of its own) does not get them adopted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_operator_keys_are_pinned() {
    if skip() {
        return;
    }
    let alice = Client::new("alice");
    let a = register(&[&alice]).await[0].clone();
    let served = wait_pinned(&alice).await;
    assert_eq!(served, vec![b64(operator_key().verifying_key().to_bytes())]);

    // The pin is now another key than the one the server announces: from the client's point
    // of view, the server's keys changed since they were pinned.
    let pinned = vec![b64(other_key().verifying_key().to_bytes())];
    let p = pinned.clone();
    alice.core.run(move |i| async move { i.db.borrow().kv_set_json("operator_keys", &p) }).await.unwrap();
    let alice = Client::start_again(alice.stop().await).await;
    for _ in 0..30 {
        let keys = alice.core.run(|i| async move { i.db.borrow().kv_get_json::<Vec<String>>("operator_keys") }).await.unwrap();
        assert_eq!(keys.as_ref(), Some(&pinned), "the server replaced the pinned operator keys");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // What the pinned key signed is shown; what the server's announced key signed is not.
    let t = tag();
    let by_pinned = format!("Pinned key {t}");
    insert_notice(Some(&a.account_id), &by_pinned, "Hello.", &other_key(), &a.account_id, &by_pinned, "Hello.");
    let by_announced = format!("Announced key {t}");
    let id = publish_notice(&a.account_id, &by_announced, "Hello.").await;
    alice.wait_notice(&by_pinned).await;
    alice.wait_cursor(id).await;
    assert!(!alice.notice_titles().await.contains(&by_announced) && !alice.saw_notice(&by_announced));

    // A badge too: the operator's real key is not pinned here.
    grant_badge(&a.account_id, "Dialog Support").await;
    alice.fetch_profile(&a.account_id).await;
    assert_eq!(alice.rpc("get_profile", json!({})).await["official"], Value::Null);
}

/// The operator takes a username away from one account (docs/ADMIN-API.md): the account keeps
/// working and can choose another name; with `block` nobody can take the removed one again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_operator_removes_a_username_from_an_account() {
    if skip() {
        return;
    }
    let alice = Client::new("alice");
    let bob = Client::new("bob");
    let accounts = register(&[&alice, &bob]).await;
    let name = format!("boss{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let username = |c: &Client| {
        let core = c.core.clone();
        async move { core.run(|i| async move { i.account_details().await }).await.unwrap().username }
    };
    let take = |c: &Client, n: String| {
        let core = c.core.clone();
        async move { core.run(move |i| async move { i.set_username(Some(n)).await }).await }
    };
    let remove = format!("/v1/admin/accounts/{}/username/remove", accounts[0].account_id);

    // Removed without blocking: the name is free again, for anyone.
    take(&alice, name.clone()).await.unwrap();
    let r = admin("POST", &remove, Some(json!({}))).await;
    assert_eq!((r["username"].as_str(), r["blocked"].as_bool()), (Some(name.as_str()), Some(false)));
    assert_eq!(username(&alice).await, None);
    take(&bob, name.clone()).await.unwrap();

    // Removed and blocked: neither the name nor its numbered forms can be taken any more,
    // while the account stays signed in and may choose another one.
    let name = format!("chief{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    take(&alice, name.clone()).await.unwrap();
    let r = admin("POST", &remove, Some(json!({ "block": true }))).await;
    assert_eq!(r["blocked"].as_bool(), Some(true));
    assert_eq!(username(&alice).await, None);
    assert!(take(&alice, name.clone()).await.is_err());
    assert!(take(&bob, format!("{name}.01")).await.is_err());
    take(&alice, format!("{name}_ok")).await.unwrap();
    assert_eq!(username(&alice).await, Some(format!("{name}_ok")));
    admin("POST", "/v1/admin/usernames/unblock", Some(json!({ "pattern": name }))).await;
}

/// One Bot API call: (HTTP status, body).
async fn bot_api(token: &str, method: &str, params: Value) -> (u16, Value) {
    let resp = reqwest::Client::new().post(format!("{}/bot/{token}/{method}", server())).json(&params).send().await.unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_operator_switches_a_bot_off_and_deletes_it() {
    if skip() {
        return;
    }
    let owner = Client::new("owner");
    let user = Client::new("user");
    let accounts = register(&[&owner, &user]).await;
    let username = format!("op{}_bot", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let name = username.clone();
    let created = owner.core.run(move |i| async move { i.bot_create(&name, "Spammer", "").await }).await.unwrap();
    let (bot, token) = (created.bot.id.clone(), created.token.clone());
    let id = bot.clone();
    user.core.run(move |i| async move { i.bot_start(&id).await }).await.unwrap();

    // The operator finds it by name, with its owner and how many people started it.
    let list = admin("GET", &format!("/v1/admin/bots?q={username}"), None).await;
    assert_eq!(list["total"], 1);
    let item = &list["items"][0];
    assert_eq!(item["id"], bot.as_str());
    assert_eq!(item["owner_account_id"], accounts[0].account_id.as_str());
    assert_eq!(item["owner_number"], accounts[0].number.as_str());
    assert_eq!((item["subscribers"].as_i64(), item["disabled_at"].is_null()), (Some(1), true));
    assert!(item.get("token").is_none() && item.get("token_hash").is_none());

    // Off: the token is refused and nobody can start the bot; it still exists.
    admin("POST", &format!("/v1/admin/bots/{bot}/disable"), Some(json!({}))).await;
    let (status, body) = bot_api(&token, "getMe", json!({})).await;
    assert_eq!((status, body["reason"].as_str()), (403, Some("bot_disabled")), "{body}");
    let id = bot.clone();
    assert!(user.core.run(move |i| async move { i.bot_start(&id).await }).await.is_err());
    let list = admin("GET", &format!("/v1/admin/bots?q={username}"), None).await;
    assert!(list["items"][0]["disabled_at"].as_i64().is_some());

    // On again: the same token works.
    admin("POST", &format!("/v1/admin/bots/{bot}/enable"), Some(json!({}))).await;
    assert_eq!(bot_api(&token, "getMe", json!({})).await.0, 200);

    // Deleted: gone for its owner too, and its name is free.
    admin("POST", &format!("/v1/admin/bots/{bot}/delete"), Some(json!({}))).await;
    assert_eq!(bot_api(&token, "getMe", json!({})).await.0, 401);
    assert!(owner.core.run(|i| async move { i.bots_list().await }).await.unwrap().is_empty());
    assert_eq!(admin("GET", &format!("/v1/admin/bots?q={username}"), None).await["total"], 0);
    let name = username.clone();
    owner.core.run(move |i| async move { i.bot_create(&name, "Again", "").await }).await.unwrap();
}
