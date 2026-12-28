//! Ratings of calls and the retention of new accounts in the admin statistics
//! (`POST /v1/calls/feedback`, `GET /v1/admin/calls/feedback`, `GET /v1/admin/retention`,
//! docs/ADMIN-API.md). A rating is counted in the day's totals under the system of the device
//! that sent it and leaves nothing about the account; retention is computed from when an
//! account was created and when it was last connected. The admin requests are signed with the
//! test admin key that scripts/test-e2e.sh gives the server.
//!
//! `scripts/test-e2e.sh --test e2e_call_feedback`

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::crypto::b64;
use chat_core::{Core, CoreConfig, EventSink};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::Value;
use sha2::{Digest, Sha256};

const DB_KEY: [u8; 32] = [7u8; 32];
const PASSWORD: &str = "correct horse battery";
const DAY_MS: i64 = 86_400_000;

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
    _dir: tempfile::TempDir,
}

impl Client {
    fn new(platform: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: DB_KEY,
            default_server_url: server(),
            platform: platform.into(),
            events: events.clone(),
        })
        .unwrap();
        Self { core, events, _dir: dir }
    }

    /// Registers an account and waits for the delivery socket; returns the account id.
    async fn register(&self) -> String {
        let u = server();
        let r = self.core.run(move |i| async move { i.register(&u, PASSWORD, "test device").await }).await.unwrap();
        for _ in 0..300 {
            if self.events.0.lock().unwrap().iter().any(|(n, v)| n == "connection" && v.as_str() == Some("online")) {
                return r.account.account_id;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for the connection");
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

/// A signed request to the admin API (docs/ADMIN-API.md); returns the status and the body.
async fn admin_get(path: &str) -> (u16, Value) {
    let ts = now_ms().to_string();
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let message = format!("dialog-admin-v1\nGET\n{path}\n{ts}\n{nonce}\n{}", hex::encode(Sha256::digest(b"")));
    let key = SigningKey::from_bytes(&std::array::from_fn(|i| i as u8));
    let r = reqwest::Client::new()
        .get(format!("{}{path}", server()))
        .header("X-Admin-Key", b64(key.verifying_key().to_bytes()))
        .header("X-Admin-Timestamp", &ts)
        .header("X-Admin-Nonce", &nonce)
        .header("X-Admin-Signature", b64(key.sign(message.as_bytes()).to_bytes()))
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    (status, serde_json::from_str(&r.text().await.unwrap()).unwrap_or(Value::Null))
}

use chat_core::engine::CallFeedbackRequest;

async fn ratings() -> Value {
    let (status, v) = admin_get("/v1/admin/calls/feedback?days=2").await;
    assert_eq!(status, 200, "{v}");
    v
}

fn n(v: &Value) -> i64 {
    v.as_i64().unwrap_or_else(|| panic!("not a number: {v}"))
}

/// The ratings of `system` in an answer of `ratings()`: (total, stars).
fn system(v: &Value, system: &str) -> (i64, Vec<i64>) {
    match v["systems"].as_array().unwrap().iter().find(|s| s["system"] == system) {
        Some(s) => (n(&s["total"]), s["stars"].as_array().unwrap().iter().map(n).collect()),
        None => (0, vec![0; 5]),
    }
}

fn issue(v: &Value, issue: &str) -> i64 {
    n(&v["issues"].as_array().unwrap().iter().find(|i| i["issue"] == issue).unwrap_or_else(|| panic!("{issue} missing"))["count"])
}

async fn rate(c: &Client, stars: u8, video: bool, issues: &[&str], version: &str) -> chat_core::Result<()> {
    let req = CallFeedbackRequest { stars, video, issues: issues.iter().map(|s| s.to_string()).collect(), version: Some(version.into()), stats: None };
    c.core.run(move |i| async move { i.send_call_feedback(req).await }).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ratings_are_counted_in_totals_only() {
    if skip() {
        return;
    }
    let this_os = std::env::consts::OS;
    let phone = Client::new("android");
    let p = phone.register().await;
    let desktop = Client::new("desktop");
    desktop.register().await;
    let before = ratings().await;
    let rows_before: i64 = sql("SELECT COUNT(*) FROM daily_stats").parse().unwrap();

    rate(&phone, 5, false, &[], "1.0.23").await.unwrap();
    rate(&phone, 2, true, &["frozen", "cut", "cut"], "1.0.23").await.unwrap();
    rate(&desktop, 4, false, &[], "0.2.18").await.unwrap();
    // What is not a rating is refused and counts nothing.
    assert!(rate(&phone, 0, false, &[], "1.0.23").await.is_err());
    assert!(rate(&phone, 6, false, &[], "1.0.23").await.is_err());
    assert!(rate(&phone, 3, false, &["something else"], "1.0.23").await.is_err());
    // A version that is not a plain number is left out; the rating still counts.
    rate(&desktop, 1, true, &["dropped"], "0.2.18-beta+<script>").await.unwrap();

    let after = ratings().await;
    assert_eq!(n(&after["total"]) - n(&before["total"]), 4);
    let stars = |v: &Value| -> Vec<i64> { v["stars"].as_array().unwrap().iter().map(n).collect() };
    let diff: Vec<i64> = stars(&after).iter().zip(stars(&before)).map(|(a, b)| a - b).collect();
    assert_eq!(diff, [1, 1, 0, 1, 1]);
    assert_eq!(n(&after["audio"]["total"]) - n(&before["audio"]["total"]), 2);
    assert_eq!(n(&after["video"]["total"]) - n(&before["video"]["total"]), 2);
    // Under the system of the device that sent it, whatever the app says about itself.
    assert_eq!(system(&after, "android").0 - system(&before, "android").0, 2);
    assert_eq!(system(&after, this_os).0 - system(&before, this_os).0, 2);
    // An issue ticked twice in one rating counts once.
    assert_eq!(issue(&after, "cut") - issue(&before, "cut"), 1);
    assert_eq!(issue(&after, "frozen") - issue(&before, "frozen"), 1);
    assert_eq!(issue(&after, "dropped") - issue(&before, "dropped"), 1);
    assert_eq!(issue(&after, "echo") - issue(&before, "echo"), 0);
    let version = |v: &Value, sys: &str, ver: &str| -> i64 {
        v["versions"].as_array().unwrap().iter().find(|x| x["system"] == sys && x["version"] == ver).map_or(0, |x| n(&x["total"]))
    };
    assert_eq!(version(&after, "android", "1.0.23") - version(&before, "android", "1.0.23"), 2);
    assert_eq!(version(&after, this_os, "0.2.18") - version(&before, this_os, "0.2.18"), 1);
    assert!(after["versions"].as_array().unwrap().iter().all(|x| !x["version"].as_str().unwrap().contains("beta")));
    let today = after["series"].as_array().unwrap().last().unwrap();
    assert!(n(&today["total"]) >= 4);
    assert!(after["average"].as_f64().is_some_and(|a| (1.0..=5.0).contains(&a)));

    // Nothing of the account is written: the only rows are totals named by kind, system,
    // version, stars and issue.
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM daily_stats WHERE metric LIKE '%{p}%'")), "0");
    let metrics = sql("SELECT GROUP_CONCAT(DISTINCT SUBSTRING_INDEX(metric, ':', 1) ORDER BY 1) FROM daily_stats WHERE metric LIKE 'c_:%'");
    assert_eq!(metrics, "cf,ci,cv");
    let rows_after: i64 = sql("SELECT COUNT(*) FROM daily_stats").parse().unwrap();
    assert!(rows_after > rows_before);

    // Without a login nothing is counted.
    let r = reqwest::Client::new().post(format!("{}/v1/calls/feedback", server())).json(&serde_json::json!({"stars": 5})).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 401);
    assert_eq!(n(&ratings().await["total"]), n(&after["total"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retention_is_counted_from_creation_and_last_connection() {
    if skip() {
        return;
    }
    let (status, v) = admin_get("/v1/admin/retention?weeks=12").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["weeks"].as_array().unwrap().len(), 12);
    let (status, _) = admin_get("/v1/admin/retention?weeks=0").await;
    assert_eq!(status, 400);

    // Three accounts registered 12 days ago: one came back after 8 days, one was last seen on
    // its second day, one never connected again.
    let clients: Vec<Client> = (0..3).map(|_| Client::new("android")).collect();
    let mut ids = Vec::new();
    for c in &clients {
        ids.push(c.register().await);
    }
    // The apps close before their rows are set in the past: a connected device, and one that
    // disconnects, writes "now" as its last connection.
    for c in &clients {
        c.core.shutdown().await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let total = |v: &Value, k: &str| n(&v["total"][k]);
    let (_, before) = admin_get("/v1/admin/retention?weeks=12").await;
    let created = now_ms() - 12 * DAY_MS;
    for (id, seen) in ids.iter().zip([created + 8 * DAY_MS, created + DAY_MS, created]) {
        sql(&format!("UPDATE accounts SET created_at = {created}, last_seen_at = {seen} WHERE id = '{id}'"));
        sql(&format!("UPDATE devices SET created_at = {created}, last_seen_at = {seen} WHERE account_id = '{id}'"));
    }
    let (_, after) = admin_get("/v1/admin/retention?weeks=12").await;
    // Other tests register accounts at the same time, none of them in the past: the figures
    // of the old enough days change only by these three.
    assert_eq!(total(&after, "eligible_7") - total(&before, "eligible_7"), 3, "{after}");
    assert_eq!(total(&after, "retained_7") - total(&before, "retained_7"), 1, "{after}");
    assert_eq!(total(&after, "eligible_30") - total(&before, "eligible_30"), 0);
    assert_eq!(total(&after, "retained_30") - total(&before, "retained_30"), 0);
    // A week never keeps more than it registered, and the newest week is first.
    let weeks = after["weeks"].as_array().unwrap();
    assert!(weeks[0]["from"].as_str().unwrap() > weeks[1]["from"].as_str().unwrap());
    for w in weeks {
        assert!(n(&w["retained_7"]) <= n(&w["eligible_7"]) && n(&w["eligible_7"]) <= n(&w["registered"]), "{w}");
        assert!(n(&w["retained_30"]) <= n(&w["eligible_30"]) && n(&w["eligible_30"]) <= n(&w["registered"]), "{w}");
    }

    // An account deleted since then still counts as one that registered and did not stay.
    sql(&format!("DELETE FROM accounts WHERE id = '{}'", ids[0]));
    sql(&format!("INSERT INTO daily_stats (day, metric, value) VALUES ({}, 'registrations', 3) ON DUPLICATE KEY UPDATE value = GREATEST(value, 3)", created / DAY_MS));
    let (_, deleted) = admin_get("/v1/admin/retention?weeks=12").await;
    assert_eq!(total(&deleted, "eligible_7") - total(&before, "eligible_7"), 3, "{deleted}");
    assert_eq!(total(&deleted, "retained_7") - total(&before, "retained_7"), 0, "{deleted}");
}
