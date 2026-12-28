//! An account at its device limit, against a real server: a login with the password takes the
//! place of the device idle the longest (`login_replaces_idle_device_hours`), and only then;
//! and signing out of a device tells the server, so that no device is left behind.
//!
//! The devices that fill the account are rows added to the server's database, and the time is
//! simulated by moving the dates of a device back there.
//!
//! `scripts/test-e2e.sh --test e2e_device_limit`

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::model::AccountInfo;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const PASSWORD: &str = "correct horse battery";
const HOUR_MS: i64 = 3_600_000;
/// The server's default limit (`CHATAPP_MAX_DEVICES`).
const LIMIT: usize = 6;
const SETTING: &str = "login_replaces_idle_device_hours";

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);

impl EventSink for Events {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

struct Client {
    core: Core,
    events: Arc<Events>,
    dir: tempfile::TempDir,
}

impl Client {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = start(dir.path());
        Self { core, events, dir }
    }

    async fn wait_event(&self, what: &str, pred: impl Fn(&str, &Value) -> bool) {
        for _ in 0..300 {
            if self.events.0.lock().unwrap().iter().any(|(n, v)| pred(n, v)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for {what}");
    }

    async fn wait_online(&self) {
        self.wait_event("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
    }

    async fn register(&self) -> AccountInfo {
        let u = server();
        let r = self.core.run(move |i| async move { i.register(&u, PASSWORD, "First").await }).await.unwrap();
        self.wait_online().await;
        r.account
    }

    async fn login_with(&self, number: &str, password: &'static str, totp: Option<String>) -> Result<i64, String> {
        let (u, n) = (server(), number.to_string());
        self.core
            .run(move |i| async move { i.login(&u, &n, password, "Another", totp.as_deref()).await })
            .await
            .map(|a| a.device_id as i64)
            .map_err(|e| e.code.as_str().to_string())
    }

    async fn login(&self, number: &str) -> Result<i64, String> {
        self.login_with(number, PASSWORD, None).await
    }
}

fn start(dir: &std::path::Path) -> (Core, Arc<Events>) {
    let events = Arc::new(Events::default());
    let core = Core::start(CoreConfig {
        data_dir: dir.to_path_buf(),
        db_key: [7u8; 32],
        default_server_url: server(),
        platform: "cli".into(),
        events: events.clone(),
    })
    .unwrap();
    (core, events)
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn skip() -> bool {
    let missing = server().is_empty() || std::env::var("CHATAPP_E2E_MYSQL").is_err();
    if missing {
        eprintln!("CHATAPP_E2E_SERVER / CHATAPP_E2E_MYSQL not set, skipping");
    }
    let _ = env_logger::builder().try_init();
    missing
}

/// Runs SQL on the server's database.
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

fn devices(account: &str) -> Vec<i64> {
    sql(&format!("SELECT device_id FROM devices WHERE account_id = '{account}' ORDER BY device_id"))
        .lines()
        .map(|l| l.parse().unwrap())
        .collect()
}

fn hours_ago(h: i64) -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64 - h * HOUR_MS
}

/// A device row as an app that was uninstalled leaves it.
fn add_device(account: &str, device_id: i64, created: i64, seen: i64) {
    sql(&format!(
        "INSERT INTO devices (account_id, device_id, name, platform, registration_id, token_hash, created_at, last_seen_at)
         VALUES ('{account}', {device_id}, 'Dialog', 'android', 77, UNHEX('{}'), {created}, {seen})",
        hex::encode(Sha256::digest(uuid::Uuid::new_v4().as_bytes()))
    ));
}

fn age(account: &str, device_id: i64, hours: i64) {
    let at = hours_ago(hours);
    sql(&format!("UPDATE devices SET created_at = {at}, last_seen_at = {at} WHERE account_id = '{account}' AND device_id = {device_id}"));
}

/// A signed change of a server setting with the test admin key of scripts/test-e2e.sh.
async fn set_setting(value: Value) -> u16 {
    use chat_core::crypto::b64;
    use ed25519_dalek::Signer;
    let path = "/v1/admin/settings";
    let body = json!({ SETTING: value }).to_string().into_bytes();
    let ts = hours_ago(0).to_string();
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let message = format!("dialog-admin-v1\nPUT\n{path}\n{ts}\n{nonce}\n{}", hex::encode(Sha256::digest(&body)));
    let key = ed25519_dalek::SigningKey::from_bytes(&std::array::from_fn(|i| i as u8));
    reqwest::Client::new()
        .put(format!("{}{path}", server()))
        .header("X-Admin-Key", b64(key.verifying_key().to_bytes()))
        .header("X-Admin-Timestamp", &ts)
        .header("X-Admin-Nonce", &nonce)
        .header("X-Admin-Signature", b64(key.sign(message.as_bytes()).to_bytes()))
        .header("Content-Type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// Puts the setting back to the server's default however the test ends.
struct SettingReset;

impl Drop for SettingReset {
    fn drop(&mut self) {
        let status = std::thread::spawn(|| {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(set_setting(Value::Null))
        })
        .join()
        .ok();
        if status != Some(200) && !std::thread::panicking() {
            panic!("the server's setting was not reset: {status:?}");
        }
    }
}

/// Waits until the device registered its remote-wipe secret.
async fn wait_revocation_registered(dir: &std::path::Path) {
    for _ in 0..100 {
        if let Ok(raw) = std::fs::read(dir.join(chat_core::revocation::FILE)) {
            if serde_json::from_slice::<Value>(&raw).ok().and_then(|v| v["registered"].as_bool()) == Some(true) {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("remote wipe secret never registered");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_at_the_limit_replaces_the_device_idle_the_longest() {
    if skip() {
        return;
    }
    // A computer that stays connected, a phone whose app was closed, and devices left behind.
    let desk = Client::new();
    let acc = desk.register().await;
    let id = acc.account_id.as_str();
    let phone = Client::new();
    assert_eq!(phone.login(&acc.number).await, Ok(2));
    phone.wait_online().await;
    wait_revocation_registered(phone.dir.path()).await;
    phone.core.shutdown().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    add_device(id, 3, hours_ago(90), hours_ago(30));
    add_device(id, 4, hours_ago(90), hours_ago(48));
    // Signed in lately; an old "last seen" does not make it idle.
    add_device(id, 5, hours_ago(1), hours_ago(100));
    add_device(id, 6, hours_ago(90), hours_ago(23));
    age(id, 2, 72);
    let all = vec![1, 2, 3, 4, 5, 6];
    assert_eq!(devices(id), all);
    assert_eq!(all.len(), LIMIT);

    // A wrong password removes nothing.
    let new = Client::new();
    assert_eq!(new.login_with(&acc.number, "not the password", None).await, Err("invalid_password".into()));
    assert_eq!(devices(id), all);

    // Turned off: refused, as before the setting.
    {
        let _reset = SettingReset;
        assert_eq!(set_setting(json!(0)).await, 200);
        assert_eq!(new.login(&acc.number).await, Err("too_many_devices".into()));
        assert_eq!(devices(id), all);
    }

    // Linking from a signed-in device never replaces one: that device can unlink another.
    let u = server();
    let linked = Client::new();
    let link = linked.core.run(move |i| async move { i.link_create(&u, "Linked").await }).await.unwrap();
    let core = linked.core.clone();
    let waiting = tokio::spawn(async move { core.run(|i| async move { i.link_wait().await }).await });
    let l = link.clone();
    desk.core.run(move |i| async move { i.link_inspect(&l).await }).await.unwrap();
    desk.core.run(move |i| async move { i.link_approve(Some(&link)).await }).await.unwrap();
    assert_eq!(waiting.await.unwrap().unwrap_err().code.as_str(), "too_many_devices");
    assert_eq!(devices(id), all);

    // The connected computer is not replaced, whatever its dates say.
    age(id, 1, 200);
    assert!(!chat_core::revocation::was_removed(phone.dir.path()).await);
    let new_id = new.login(&acc.number).await.unwrap();
    assert_eq!(new_id, 7, "the id of the replaced device is not given to the new one");
    assert_eq!(devices(id), vec![1, 3, 4, 5, 6, 7], "exactly the phone, idle the longest, is gone");
    new.wait_online().await;

    // The others are told, and the phone learns that it was removed, still locked or not.
    desk.wait_event("the alert of a new device", |n, v| n == "device_alerts" && v.as_array().is_some_and(|a| a.iter().any(|d| d["device_id"] == 7)))
        .await;
    assert!(chat_core::revocation::was_removed(phone.dir.path()).await);

    // The next logins take the next idle ones, then there is none left to replace.
    let second = Client::new();
    second.login(&acc.number).await.unwrap();
    assert!(!devices(id).contains(&4) && devices(id).contains(&3), "{:?}", devices(id));
    second.wait_online().await;
    let third = Client::new();
    third.login(&acc.number).await.unwrap();
    assert!(!devices(id).contains(&3), "{:?}", devices(id));
    third.wait_online().await;
    let left = devices(id);
    assert_eq!(left.len(), LIMIT);
    assert!([1, 5, 6, 7].iter().all(|d| left.contains(d)), "{left:?}");
    let fourth = Client::new();
    assert_eq!(fourth.login(&acc.number).await, Err("too_many_devices".into()), "all recent or connected");
    assert_eq!(devices(id), left);
}

/// TOTP (SHA-1, 30 s, 6 digits) for time step `step`.
fn totp_code(secret_b32: &str, step: u64) -> String {
    use hmac::{Hmac, Mac};
    let mut key = Vec::new();
    let (mut buf, mut bits) = (0u32, 0);
    for c in secret_b32.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            _ => panic!("bad base32"),
        };
        buf = (buf << 5) | v as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            key.push((buf >> bits) as u8);
        }
    }
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(&key).unwrap();
    mac.update(&step.to_be_bytes());
    let h = mac.finalize().into_bytes();
    let o = (h[19] & 0xf) as usize;
    let n = u32::from_be_bytes([h[o] & 0x7f, h[o + 1], h[o + 2], h[o + 3]]);
    format!("{:06}", n % 1_000_000)
}

/// Fills the account up to the limit with devices idle for two days and more.
fn fill(account: &str) -> Vec<i64> {
    for d in 2..=LIMIT as i64 {
        add_device(account, d, hours_ago(90), hours_ago(46 + d));
    }
    devices(account)
}

/// Nothing is removed before the second step of a login: the code of an account with
/// two-step verification, or the approval of one of its devices.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_that_is_not_complete_replaces_nothing() {
    if skip() {
        return;
    }
    let ana = Client::new();
    let acc = ana.register().await;
    let id = acc.account_id.as_str();
    let setup = ana.core.run(|i| async move { i.totp_setup().await }).await.unwrap();
    let secret = setup["secret"].as_str().unwrap().to_string();
    let step = hours_ago(0) as u64 / 30_000;
    let code = totp_code(&secret, step);
    ana.core.run(move |i| async move { i.totp_enable(&code).await }).await.unwrap();
    let all = fill(id);
    let new = Client::new();
    assert_eq!(new.login(&acc.number).await, Err("totp_required".into()));
    assert_eq!(devices(id), all);
    let wrong = if totp_code(&secret, step + 1) == "000000" { "000001" } else { "000000" };
    assert_eq!(new.login_with(&acc.number, PASSWORD, Some(wrong.into())).await, Err("invalid_totp".into()));
    assert_eq!(devices(id), all);
    new.login_with(&acc.number, PASSWORD, Some(totp_code(&secret, step + 1))).await.unwrap();
    assert_eq!(devices(id), vec![1, 2, 3, 4, 5, 7]);

    let bob = Client::new();
    let acc = bob.register().await;
    let id = acc.account_id.as_str();
    bob.core.run(|i| async move { i.set_login_approval(true).await }).await.unwrap();
    let all = fill(id);
    let new = Client::new();
    assert_eq!(new.login(&acc.number).await, Err("approval_required".into()));
    assert_eq!(devices(id), all, "waiting for approval");
    let requests = bob.core.run(|i| async move { i.list_login_requests().await }).await.unwrap();
    let request = requests[0].id.clone();
    bob.core.run(move |i| async move { i.answer_login_request(&request, true).await }).await.unwrap();
    assert_eq!(devices(id), all, "approved, not collected yet");
    new.core.run(|i| async move { i.login_wait_approval().await }).await.unwrap();
    assert_eq!(devices(id), vec![1, 2, 3, 4, 5, 7]);
}

/// Signing in and out again and again on the same phone leaves no device behind. Only the
/// "forgot password" of a locked device cannot tell the server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn signing_out_unlinks_the_device() {
    if skip() {
        return;
    }
    let desk = Client::new();
    let acc = desk.register().await;
    let id = acc.account_id.as_str();
    let phone = Client::new();
    for _ in 0..2 {
        assert_eq!(phone.login(&acc.number).await, Ok(2));
        assert_eq!(devices(id), vec![1, 2]);
        phone.core.run(|i| async move { i.logout().await }).await.unwrap();
        assert_eq!(devices(id), vec![1]);
    }

    // Resetting an unlocked device (with the password) unlinks it too.
    phone.login(&acc.number).await.unwrap();
    assert!(phone.core.run(|i| async move { i.reset_local_data_checked(Some("not the password")).await }).await.is_err());
    assert_eq!(devices(id), vec![1, 2]);
    phone.core.run(|i| async move { i.reset_local_data_checked(Some(PASSWORD)).await }).await.unwrap();
    assert_eq!(devices(id), vec![1]);

    // Locked: the token cannot be read without the password.
    phone.login(&acc.number).await.unwrap();
    phone.core.shutdown().await;
    let (locked, _events) = start(phone.dir.path());
    locked.run(|i| async move { i.reset_local_data_checked(None).await }).await.unwrap();
    assert_eq!(devices(id), vec![1, 2]);
}
