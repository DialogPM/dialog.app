//! The account list of the admin API (`GET /v1/admin/accounts`, docs/ADMIN-API.md): the filters
//! "a device seen in the last N hours" and "created since", alone, together and with a search,
//! and the systems of each account's devices. The admin requests are signed with the test admin
//! key that scripts/test-e2e.sh gives the server; device rows are prepared through its MySQL
//! database.
//!
//! Also the group statistics (`GET /v1/admin/groups`): counts of groups by kind, age and size,
//! and nothing that names a group, a member or a creator.
//!
//! And the daily totals that say who uses calls and which systems are used where, without
//! keeping either for an account (`/v1/admin/stats`, `/v1/admin/countries`).
//!
//! And the daily totals of group traffic, attachment volume and simultaneous connections.
//!
//! `scripts/test-e2e.sh --test e2e_admin_accounts`

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::crypto::b64;
use chat_core::{Core, CoreConfig, EventSink};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::Value;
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

/// The two tests compare totals of the whole database: one at a time.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Every account the list returns for `params` (all pages), with the total it reports.
async fn list(params: &str) -> (i64, Vec<Value>) {
    let mut items = Vec::new();
    loop {
        let (status, v) = admin_get(&format!("/v1/admin/accounts?limit=100&offset={}{params}", items.len())).await;
        assert_eq!(status, 200, "{v}");
        let page = v["items"].as_array().unwrap().clone();
        let total = v["total"].as_i64().unwrap();
        let done = page.len() < 100;
        items.extend(page);
        if done {
            return (total, items);
        }
    }
}

fn find<'a>(items: &'a [Value], account: &str) -> Option<&'a Value> {
    items.iter().find(|i| i["id"] == account)
}

fn platforms(items: &[Value], account: &str) -> Vec<String> {
    let item = find(items, account).unwrap_or_else(|| panic!("{account} missing from the list"));
    item["platforms"].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_string()).collect()
}

/// Another device row of an account, as a linked device would leave it.
fn add_device(account: &str, device_id: i64, platform: &str, os: Option<&str>, last_seen_at: i64) {
    let os = os.map(|o| format!("'{o}'")).unwrap_or_else(|| "NULL".into());
    sql(&format!(
        "INSERT INTO devices (account_id, device_id, name, platform, os, registration_id, token_hash, created_at, last_seen_at)
         VALUES ('{account}', {device_id}, 'Dialog', '{platform}', {os}, 77, UNHEX('{}'), {last_seen_at}, {last_seen_at})",
        hex::encode(Sha256::digest(uuid::Uuid::new_v4().as_bytes()))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn accounts_are_filtered_by_activity_and_creation_and_show_their_systems() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    let this_os = std::env::consts::OS;
    let desktop = Client::new("desktop");
    let d = desktop.register().await;
    let phone = Client::new("android");
    let p = phone.register().await;
    let started = now_ms();

    // Without filters: both accounts, each with the system of its device, and the answer says
    // that no filter was applied.
    let (status, v) = admin_get("/v1/admin/accounts?limit=1").await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["filter"], serde_json::json!({"active_hours": null, "created_since": null, "with_phone": null}));
    let (total, all) = list("").await;
    assert_eq!(total, all.len() as i64);
    assert_eq!(total.to_string(), sql("SELECT COUNT(*) FROM accounts"));
    assert_eq!(platforms(&all, &d), [this_os]);
    assert_eq!(platforms(&all, &p), ["android"]);

    // Several devices: each system once, in the order of the platform statistics; a desktop
    // that has not said its system is "desktop", web and cli are "other".
    let now = now_ms();
    add_device(&p, 2, "android", None, now);
    add_device(&p, 3, "cli", None, now);
    add_device(&p, 4, "ios", None, now);
    add_device(&p, 5, "desktop", Some("linux"), now);
    sql(&format!("UPDATE devices SET os = NULL WHERE account_id = '{d}'"));
    let (_, all) = list("").await;
    assert_eq!(platforms(&all, &p), ["android", "ios", "linux", "other"]);
    assert_eq!(platforms(&all, &d), ["desktop"]);
    sql(&format!("UPDATE devices SET os = '{this_os}' WHERE account_id = '{d}'"));

    // The account detail names each device's system the same way.
    let (status, detail) = admin_get(&format!("/v1/admin/accounts/{p}")).await;
    assert_eq!(status, 200, "{detail}");
    let systems: Vec<(&str, &str)> =
        detail["devices"].as_array().unwrap().iter().map(|x| (x["platform"].as_str().unwrap(), x["system"].as_str().unwrap())).collect();
    assert_eq!(systems, [("android", "android"), ("android", "android"), ("cli", "other"), ("ios", "ios"), ("desktop", "linux")]);
    let (_, detail) = admin_get(&format!("/v1/admin/accounts/{d}")).await;
    assert_eq!(detail["devices"][0]["system"], this_os);

    // The phone stops here: a request of its own would be "seen now" and undo the times set
    // below. The server notes the closing of its socket as a last sign of life; wait for it.
    phone.core.shutdown().await;
    tokio::time::sleep(Duration::from_secs(2)).await;

    // Active in the last hours: an account counts while any of its devices was seen in that
    // time. The phone's account: every device last seen 30 hours ago.
    let hours_ago = |h: i64| now_ms() - h * 3_600_000;
    sql(&format!("UPDATE devices SET last_seen_at = {} WHERE account_id = '{p}'", hours_ago(30)));
    let (total_24, in_24) = list("&active_hours=24").await;
    assert_eq!(total_24, in_24.len() as i64, "the total is the filtered one");
    assert!(find(&in_24, &d).is_some());
    assert!(find(&in_24, &p).is_none(), "last seen 30 hours ago");
    let (total_48, in_48) = list("&active_hours=48").await;
    assert!(find(&in_48, &d).is_some() && find(&in_48, &p).is_some());
    assert!(total_24 < total_48 && total_48 <= list("").await.0);
    let (_, v) = admin_get("/v1/admin/accounts?active_hours=24").await;
    assert_eq!(v["filter"], serde_json::json!({"active_hours": 24, "created_since": null, "with_phone": null}));
    // One device seen again is enough.
    sql(&format!("UPDATE devices SET last_seen_at = {} WHERE account_id = '{p}' AND device_id = 4", hours_ago(1)));
    assert!(find(&list("&active_hours=24").await.1, &p).is_some());
    sql(&format!("UPDATE devices SET last_seen_at = {} WHERE account_id = '{p}'", hours_ago(30)));

    // Created since: the phone's account becomes two days old.
    sql(&format!("UPDATE accounts SET created_at = {} WHERE id = '{p}'", hours_ago(48)));
    let since = started - 3_600_000;
    let (total_new, new) = list(&format!("&created_since={since}")).await;
    assert_eq!(total_new, new.len() as i64);
    assert_eq!(total_new.to_string(), sql(&format!("SELECT COUNT(*) FROM accounts WHERE created_at >= {since}")));
    assert!(find(&new, &d).is_some());
    assert!(find(&new, &p).is_none(), "created two days ago");
    assert!(find(&list("&created_since=0").await.1, &p).is_some());
    let (_, v) = admin_get(&format!("/v1/admin/accounts?created_since={since}")).await;
    assert_eq!(v["filter"], serde_json::json!({"active_hours": null, "created_since": since, "with_phone": null}));

    // Both filters together: created in the last 3 days and active in the last 24 hours.
    let three_days = hours_ago(72);
    let both = list(&format!("&created_since={three_days}&active_hours=24")).await.1;
    assert!(find(&both, &d).is_some() && find(&both, &p).is_none());
    let both = list(&format!("&created_since={three_days}&active_hours=48")).await.1;
    assert!(find(&both, &d).is_some() && find(&both, &p).is_some());

    // A search keeps the filters: the account is found by its number only when it passes them.
    let number = sql(&format!("SELECT number FROM accounts WHERE id = '{p}'"));
    let search = |extra: &str| admin_get_owned(format!("/v1/admin/accounts?query={number}{extra}"));
    let (_, v) = search("").await;
    assert_eq!((v["total"].as_i64(), v["items"][0]["id"].as_str()), (Some(1), Some(p.as_str())));
    assert_eq!(v["items"][0]["platforms"], serde_json::json!(["android", "ios", "linux", "other"]));
    assert_eq!(search("&active_hours=48").await.1["total"], 1);
    let (_, v) = search("&active_hours=24").await;
    assert_eq!((v["total"].as_i64(), v["items"].as_array().unwrap().len()), (Some(0), 0));
    assert_eq!(search(&format!("&created_since={since}")).await.1["total"], 0);

    // Values outside the bounds are refused, not ignored.
    for bad in ["active_hours=0", "active_hours=8761", "active_hours=day", "created_since=-1", "created_since=today"] {
        assert_eq!(admin_get(&format!("/v1/admin/accounts?{bad}")).await.0, 400, "{bad}");
    }
}

async fn admin_get_owned(path: String) -> (u16, Value) {
    admin_get(&path).await
}

/// The counts of one kind of group: (total, new today, new in 7 days, new in 30 days) and the
/// groups per size.
fn kind_counts(v: &Value, kind: &str) -> ([i64; 4], Vec<i64>) {
    let k = v["kinds"].as_array().unwrap().iter().find(|k| k["kind"] == kind).unwrap_or_else(|| panic!("{kind} missing in {v}"));
    let n = |name: &str| k[name].as_i64().unwrap_or_else(|| panic!("{name} missing in {k}"));
    ([n("total"), n("new_today"), n("new_7d"), n("new_30d")], k["sizes"].as_array().unwrap().iter().map(|s| s["groups"].as_i64().unwrap()).collect())
}

fn minus<const N: usize>(a: [i64; N], b: [i64; N]) -> [i64; N] {
    std::array::from_fn(|i| a[i] - b[i])
}

fn minus_vec(a: &[i64], b: &[i64]) -> Vec<i64> {
    a.iter().zip(b).map(|(a, b)| a - b).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn groups_are_counted_by_kind_age_and_size() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    const DAY_MS: i64 = 86_400_000;
    let (status, before) = admin_get("/v1/admin/groups?days=60").await;
    assert_eq!(status, 200, "{before}");
    let sizes: Vec<(i64, Option<i64>)> =
        before["kinds"][0]["sizes"].as_array().unwrap().iter().map(|s| (s["min"].as_i64().unwrap(), s["max"].as_i64())).collect();
    assert_eq!(sizes, [(0, Some(1)), (2, Some(2)), (3, Some(5)), (6, Some(10)), (11, Some(50)), (51, None)]);

    // Groups as the server stores them. Classic ones: one of a single member created 10 days
    // ago, an empty one from 40 days ago. Private ones: 2 members today, 4 members 3 days ago,
    // 60 members 10 days ago (their members are ciphertexts: any bytes do here).
    let client = Client::new("desktop");
    let account = client.register().await;
    let now = now_ms();
    let classic = |created_at: i64| {
        let id = uuid::Uuid::new_v4().to_string();
        sql(&format!("INSERT INTO chat_groups (id, revision, metadata, created_by, created_at) VALUES ('{id}', 1, 'x', '{account}', {created_at})"));
        id
    };
    let solo = classic(now - 10 * DAY_MS);
    sql(&format!("INSERT INTO group_members (group_id, account_id, role, joined_at, added_by) VALUES ('{solo}', '{account}', 'admin', {now}, '{account}')"));
    let empty = classic(now - 40 * DAY_MS);
    let private = |members: usize, created_at: i64| {
        let id = hex::encode(Sha256::digest(uuid::Uuid::new_v4().as_bytes()));
        sql(&format!(
            "INSERT INTO groups_v2 (id, public_params, revision, attributes, settings, edit_access, members_access, created_at, updated_at)
             VALUES (UNHEX('{id}'), 'p', 0, 'a', 's', 2, 2, {created_at}, {created_at})"
        ));
        for m in 0..members {
            sql(&format!("INSERT INTO group_members_v2 (group_id, uid_ciphertext, role, joined_revision) VALUES (UNHEX('{id}'), 'member-{m}', 1, 0)"));
        }
        id
    };
    let private_ids = [private(2, now), private(4, now - 3 * DAY_MS), private(60, now - 10 * DAY_MS)];

    let (status, after) = admin_get("/v1/admin/groups?days=60").await;
    assert_eq!(status, 200, "{after}");
    let ((v1_before, v1_sizes_before), (v2_before, v2_sizes_before)) = (kind_counts(&before, "v1"), kind_counts(&before, "v2"));
    let ((v1, v1_sizes), (v2, v2_sizes)) = (kind_counts(&after, "v1"), kind_counts(&after, "v2"));
    assert_eq!(minus(v1, v1_before), [2, 0, 0, 1], "classic: two more, one of them in the last 30 days");
    assert_eq!(minus_vec(&v1_sizes, &v1_sizes_before), [2, 0, 0, 0, 0, 0], "an empty group and one of a single member");
    assert_eq!(minus(v2, v2_before), [3, 1, 2, 3]);
    assert_eq!(minus_vec(&v2_sizes, &v2_sizes_before), [0, 1, 1, 0, 0, 1]);
    // The totals on top add the two kinds up.
    let top = |v: &Value| ["total", "new_today", "new_7d", "new_30d"].map(|k| v[k].as_i64().unwrap());
    assert_eq!(minus(top(&after), top(&before)), [5, 1, 2, 4]);
    assert_eq!(top(&after), std::array::from_fn(|i| v1[i] + v2[i]));

    // The series: one entry per day of the period, the groups created that day by kind.
    let series = after["series"].as_array().unwrap();
    assert_eq!(series.len(), 60);
    let day = |v: &Value, ago: i64, kind: &str| {
        let s = v["series"].as_array().unwrap();
        s[s.len() - 1 - ago as usize][kind].as_i64().unwrap()
    };
    assert_eq!(day(&after, 0, "v2") - day(&before, 0, "v2"), 1);
    assert_eq!(day(&after, 3, "v2") - day(&before, 3, "v2"), 1);
    assert_eq!(day(&after, 10, "v2") - day(&before, 10, "v2"), 1);
    assert_eq!(day(&after, 10, "v1") - day(&before, 10, "v1"), 1);
    assert_eq!(day(&after, 40, "v1") - day(&before, 40, "v1"), 1);
    assert_eq!(day(&after, 1, "v1") - day(&before, 1, "v1"), 0);
    // A shorter period shortens the series, not the totals.
    let (_, week) = admin_get("/v1/admin/groups?days=7").await;
    assert_eq!(week["series"].as_array().unwrap().len(), 7);
    assert_eq!(top(&week), top(&after));

    // Counts only: no group id, no account, no member.
    let body = after.to_string();
    for secret in [solo.as_str(), empty.as_str(), account.as_str(), "member-"].into_iter().chain(private_ids.iter().map(String::as_str)) {
        assert!(!body.contains(secret), "{secret} in {body}");
    }

    // A deleted group leaves the counts.
    sql(&format!("DELETE FROM groups_v2 WHERE id = UNHEX('{}')", private_ids[0]));
    let (_, gone) = admin_get("/v1/admin/groups?days=60").await;
    assert_eq!(minus(kind_counts(&gone, "v2").0, v2_before), [2, 0, 1, 2]);

    assert_eq!(admin_get("/v1/admin/groups?days=0").await.0, 400);
    assert_eq!(admin_get("/v1/admin/groups?days=366").await.0, 400);
    assert_eq!(admin_get("/v1/admin/groups").await.1["days"], 30);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn call_sessions_and_systems_by_country_are_daily_totals() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    let this_os = std::env::consts::OS;
    let today = |v: &Value, k: &str| v["days"].as_array().unwrap().last().unwrap()[k].as_i64().unwrap_or_else(|| panic!("{k} missing in {v}"));
    // The test server's country database gives the loopback address the country "XT".
    let xt = |v: &Value, system: &str| {
        v["items"].as_array().unwrap().iter().find(|i| i["country"] == "XT").map_or(0, |i| i["systems"][system].as_i64().unwrap())
    };
    let (_, stats_before) = admin_get("/v1/admin/stats?days=1").await;
    let (status, countries_before) = admin_get("/v1/admin/countries?days=1").await;
    assert_eq!(status, 200, "{countries_before}");
    assert_eq!(countries_before["enabled"], true);

    // Two accounts connect for the first time today, one from a computer, one from a phone.
    let desktop = Client::new("desktop");
    let d = desktop.register().await;
    let phone = Client::new("android");
    let p = phone.register().await;
    let (_, countries) = admin_get("/v1/admin/countries?days=1").await;
    assert_eq!(xt(&countries, this_os) - xt(&countries_before, this_os), 1);
    assert_eq!(xt(&countries, "android") - xt(&countries_before, "android"), 1);
    assert_eq!(xt(&countries, "ios") - xt(&countries_before, "ios"), 0);
    let item = countries["items"].as_array().unwrap().iter().find(|i| i["country"] == "XT").unwrap();
    let systems: Vec<&String> = item["systems"].as_object().unwrap().keys().collect();
    assert_eq!(systems.len(), 7, "every system, zeros included: {item}");

    // Call sessions: an app asks for the call servers when it starts or accepts a call, or tells
    // the server when it still has them (engine/ice_servers.rs, next to the call: hence the
    // waits). The computer's account does so three times, the phone's once.
    for _ in 0..3 {
        desktop.core.run(|i| async move { i.get_ice_servers().await }).await.unwrap();
    }
    phone.core.run(|i| async move { i.get_ice_servers().await }).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let (_, stats) = admin_get("/v1/admin/stats?days=1").await;
    assert_eq!(today(&stats, "call_sessions") - today(&stats_before, "call_sessions"), 4);
    assert_eq!(today(&stats, "call_accounts") - today(&stats_before, "call_accounts"), 2, "two distinct accounts");
    assert_eq!(today(&stats, "call_sessions_top"), today(&stats_before, "call_sessions_top").max(3), "the most sessions of one account");
    // One more session of an account already counted: a session, not an account.
    phone.core.run(|i| async move { i.get_ice_servers().await }).await.unwrap();
    // Asked ahead of a call that is not taken: nothing more.
    phone.core.run(|i| async move { i.prepare_ice_servers().await }).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let (_, more) = admin_get("/v1/admin/stats?days=1").await;
    assert_eq!(today(&more, "call_sessions") - today(&stats, "call_sessions"), 1);
    assert_eq!(today(&more, "call_accounts"), today(&stats, "call_accounts"));

    // Totals only: the table of daily statistics has a day, a metric name and a number, and no
    // metric name carries an account; the accounts got no country and no call column.
    assert_eq!(sql("SELECT GROUP_CONCAT(column_name ORDER BY ordinal_position) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = 'daily_stats'"), "day,metric,value");
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM daily_stats WHERE metric LIKE '%{}%' OR metric LIKE '%{}%'", &d[..8], &p[..8])), "0");
    assert_eq!(sql("SELECT COUNT(*) FROM daily_stats WHERE metric LIKE 'sys:%' AND metric NOT REGEXP '^sys:[A-Z]{2}:[a-z]+$'"), "0");
    assert_eq!(
        sql("SELECT COUNT(*) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name IN ('accounts', 'devices') AND (column_name LIKE '%country%' OR column_name LIKE '%call%' OR column_name REGEXP '(^|_)ip(_|$)')"),
        "0"
    );
}

/// Today's value of a daily statistic.
fn stat_today(v: &Value, k: &str) -> i64 {
    v["days"].as_array().unwrap().last().unwrap()[k].as_i64().unwrap_or_else(|| panic!("{k} missing in {v}"))
}

// The counters are bumped when the server accepts a send, which the app does from its outbox.
async fn stats_when(ready: impl Fn(&Value) -> bool) -> Value {
    let mut last = Value::Null;
    for _ in 0..100 {
        let (status, v) = admin_get("/v1/admin/stats?days=1").await;
        assert_eq!(status, 200, "{v}");
        if ready(&v) {
            return v;
        }
        last = v;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the statistics never got there: {last}");
}
async fn send(c: &Client, req: Value) -> Result<chat_core::model::Message, chat_core::CoreError> {
    let req: chat_core::model::SendMessageRequest = serde_json::from_value(req).unwrap();
    c.core.run(move |i| async move { i.send_message(req).await }).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_traffic_and_connection_peak_are_daily_totals() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    use chat_core::model::CreateGroupRequest;
    let today = stat_today;
    let (ana, bob, cris) = (Client::new("desktop"), Client::new("android"), Client::new("ios"));
    let _a = ana.register().await;
    let b = bob.register().await;
    let c = cris.register().await;
    let (_, before) = admin_get("/v1/admin/stats?days=1").await;
    // Three devices are connected right now, so today's peak is at least that.
    assert!(today(&before, "connections_peak") >= 3, "{before}");

    // A 1:1 message is no group traffic.
    let peer = b.clone();
    let direct = ana.core.run(move |i| async move { i.open_direct_conversation(&peer).await }).await.unwrap();
    send(&ana, serde_json::json!({ "conversation_id": direct.id, "text": "just us" })).await.unwrap();
    let sent = today(&before, "envelopes_sent");
    let after_direct = stats_when(|v| today(v, "envelopes_sent") > sent).await;
    assert_eq!(today(&after_direct, "group_sends"), today(&before, "group_sends"));
    assert_eq!(today(&after_direct, "group_envelopes"), today(&before, "group_envelopes"));

    // A group message is one send and an envelope for each of the two other members' devices.
    let req: CreateGroupRequest = serde_json::from_value(serde_json::json!({ "name": "stats", "member_account_ids": [b, c] })).unwrap();
    let group = ana.core.run(move |i| async move { i.create_group(req).await }).await.unwrap();
    send(&ana, serde_json::json!({ "conversation_id": group.id, "text": "to the group" })).await.unwrap();
    let sends = today(&after_direct, "group_sends");
    let after_group = stats_when(|v| today(v, "group_sends") > sends && today(v, "group_envelopes") >= today(&after_direct, "group_envelopes") + 2).await;
    let group_envelopes = today(&after_group, "group_envelopes") - today(&after_direct, "group_envelopes");
    assert!(group_envelopes <= today(&after_group, "envelopes_sent") - today(&after_direct, "envelopes_sent"), "a part of all envelopes: {after_group}");

    // Totals only: the names of the new metrics carry no group and no account.
    assert_eq!(sql("SELECT COUNT(*) FROM daily_stats WHERE metric REGEXP '^(group_|attachment_|connections_)' AND metric NOT IN ('group_sends', 'group_envelopes', 'attachment_bytes', 'connections_peak')"), "0");
    assert_eq!(sql("SELECT COUNT(*) FROM daily_stats WHERE metric = 'connections_peak' AND value < 3 AND day = (SELECT MAX(day) FROM daily_stats)"), "0");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attachment_volume_is_a_daily_total() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    let today = stat_today;
    let (ana, bob) = (Client::new("desktop"), Client::new("android"));
    ana.register().await;
    let peer = bob.register().await;
    let direct = ana.core.run(move |i| async move { i.open_direct_conversation(&peer).await }).await.unwrap();
    let (_, before) = admin_get("/v1/admin/stats?days=1").await;

    // An attachment adds its stored size, which is at least the file's.
    let doc: Vec<u8> = b"some document ".iter().cycle().take(200_000).copied().collect();
    send(
        &ana,
        serde_json::json!({ "conversation_id": direct.id, "text": "file", "attachments": [
            { "data_base64": b64(&doc), "file_name": "d.txt", "mime": "text/plain", "kind": "file" }
        ]}),
    )
    .await
    .unwrap();
    let uploaded = today(&before, "attachments_uploaded");
    let after_file = stats_when(|v| today(v, "attachments_uploaded") > uploaded).await;
    let files = today(&after_file, "attachments_uploaded") - uploaded;
    let bytes = today(&after_file, "attachment_bytes") - today(&before, "attachment_bytes");
    assert!(bytes >= 200_000 && bytes < files * 400_000, "{bytes} bytes in {files} uploads");
    assert_eq!(sql("SELECT COALESCE(SUM(size), 0) FROM attachments WHERE state = 2").parse::<i64>().unwrap() >= bytes, true);
}

/// One Bot API call (the bot's script): (HTTP status, body).
async fn bot_api(token: &str, method: &str, params: Value) -> (u16, Value) {
    let resp = reqwest::Client::new().post(format!("{}/bot/{token}/{method}", server())).json(&params).send().await.unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bot_traffic_is_daily_totals() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    use serde_json::json;
    let today = stat_today;
    const METRICS: [&str; 6] = ["bot_messages", "bot_user_messages", "bot_callbacks", "bot_starts", "bots_sending", "bot_users"];
    let (owner, ana, bob) = (Client::new("desktop"), Client::new("android"), Client::new("ios"));
    let o = owner.register().await;
    let a = ana.register().await;
    let _b = bob.register().await;
    let (_, before) = admin_get("/v1/admin/stats?days=1").await;
    let delta = |v: &Value| METRICS.map(|m| today(v, m) - today(&before, m));

    // Two bots; creating one is no traffic.
    let name = format!("s{}_bot", &o[..8]);
    let weather = owner.core.run(move |i| async move { i.bot_create(&name, "Weather", "").await }).await.unwrap();
    let name = format!("t{}_bot", &o[..8]);
    let quiet = owner.core.run(move |i| async move { i.bot_create(&name, "Quiet", "").await }).await.unwrap();
    let (_, v) = admin_get("/v1/admin/stats?days=1").await;
    assert_eq!(delta(&v), [0; 6]);

    // Two people start the first bot, one of them also the second: three new chats, two people.
    let id = weather.bot.id.clone();
    let ana_chat = ana.core.run(move |i| async move { i.bot_start(&id).await }).await.unwrap();
    let id = weather.bot.id.clone();
    bob.core.run(move |i| async move { i.bot_start(&id).await }).await.unwrap();
    let id = quiet.bot.id.clone();
    ana.core.run(move |i| async move { i.bot_start(&id).await }).await.unwrap();
    let (_, v) = admin_get("/v1/admin/stats?days=1").await;
    assert_eq!(delta(&v), [0, 0, 0, 3, 0, 2]);

    // The bot answers: three messages to two chats are three messages of one bot. A send the
    // server refuses (a chat the bot does not have) is not counted.
    let (status, ups) = bot_api(&weather.token, "getUpdates", json!({"offset": 0, "timeout": 5})).await;
    assert_eq!(status, 200, "{ups}");
    let chats: Vec<String> = ups["result"].as_array().unwrap().iter().map(|u| u["message"]["chat"]["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(chats.len(), 2, "{ups}");
    for (chat, text) in [(&chats[0], "Rain at 5 pm"), (&chats[0], "Sun tomorrow"), (&chats[1], "Rain at 5 pm")] {
        assert_eq!(bot_api(&weather.token, "sendMessage", json!({"chat_id": chat, "text": text})).await.0, 200);
    }
    assert_eq!(bot_api(&weather.token, "sendMessage", json!({"chat_id": a, "text": "spam"})).await.0, 400);
    let (_, v) = admin_get("/v1/admin/stats?days=1").await;
    assert_eq!(delta(&v), [3, 0, 0, 3, 1, 2]);

    // A person writes to the bot.
    send(&ana, json!({ "conversation_id": ana_chat.id, "text": "and on Sunday?" })).await.unwrap();
    let v = stats_when(|v| today(v, "bot_user_messages") > today(&before, "bot_user_messages")).await;
    assert_eq!(delta(&v), [3, 1, 0, 3, 1, 2]);

    // A message with a button, and the button pressed.
    assert_eq!(bot_api(&weather.token, "sendMessage", json!({"chat_id": chats[0], "text": "More?", "buttons": [[{"text": "Yes", "data": "more"}]]})).await.0, 200);
    let mut with_button = None;
    for _ in 0..100 {
        let conv = ana_chat.id.clone();
        let all = ana.core.run(move |i| async move { i.get_messages(&conv, None, Some(50)) }).await.unwrap();
        with_button = all.into_iter().find(|m| m.text.as_deref() == Some("More?"));
        if with_button.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mid = with_button.expect("the bot's message with a button").id;
    ana.core.run(move |i| async move { i.bot_press(&mid, "more").await }).await.unwrap();
    let (_, v) = admin_get("/v1/admin/stats?days=1").await;
    assert_eq!(delta(&v), [4, 1, 1, 3, 1, 2]);

    // The second bot sends too: another distinct bot, the same people.
    let (_, ups) = bot_api(&quiet.token, "getUpdates", json!({"offset": 0, "timeout": 5})).await;
    let chat = ups["result"][0]["message"]["chat"]["id"].as_str().unwrap().to_string();
    assert_eq!(bot_api(&quiet.token, "sendMessage", json!({"chat_id": chat, "text": "psst"})).await.0, 200);
    let (_, v) = admin_get("/v1/admin/stats?days=1").await;
    assert_eq!(delta(&v), [5, 1, 1, 3, 2, 2]);

    // Totals only: six fixed metric names, none carrying a bot or an account.
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM daily_stats WHERE metric LIKE 'bot%' AND metric NOT IN ('{}')", METRICS.join("','"))), "0");
    assert_eq!(sql("SELECT COUNT(*) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name IN ('bots', 'bot_chats') AND (column_name LIKE '%sent%' OR column_name LIKE '%messages%' OR column_name LIKE '%last\\_%')"), "0");
}

/// Aliases in the admin API: how many each account has in the list, the names only in the
/// detail of one account, and the two totals of the overview.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn aliases_are_counted_in_the_list_and_named_only_in_the_detail() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    let with = Client::new("desktop");
    let a = with.register().await;
    let without = Client::new("android");
    let b = without.register().await;

    let (status, before) = admin_get("/v1/admin/overview").await;
    assert_eq!(status, 200, "{before}");
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let (first, second) = (format!("al{}", &tag[..12]), format!("al{}", &tag[12..24]));
    let t = now_ms();
    // The newer one is written first: the detail lists them oldest first.
    sql(&format!(
        "INSERT INTO username_aliases (alias, account_id, created_at, display_name) VALUES \
         ('{second}', '{a}', {}, NULL), ('{first}', '{a}', {}, 'Support desk')",
        t - 1000,
        t - 5000
    ));

    // The list: the count on each account, and no alias name anywhere in the answer.
    let (_, all) = list("").await;
    assert_eq!(find(&all, &a).unwrap()["aliases"], 2);
    assert_eq!(find(&all, &b).unwrap()["aliases"], 0);
    let body = serde_json::to_string(&all).unwrap();
    assert!(!body.contains(&first) && !body.contains(&second) && !body.contains("Support desk"), "the list names an alias");

    // The detail: the names, the display name where there is one, and when each was made.
    let (status, detail) = admin_get(&format!("/v1/admin/accounts/{a}")).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(
        detail["aliases"],
        serde_json::json!([
            {"alias": first, "display_name": "Support desk", "created_at": t - 5000},
            {"alias": second, "display_name": null, "created_at": t - 1000},
        ])
    );
    let (_, detail) = admin_get(&format!("/v1/admin/accounts/{b}")).await;
    assert_eq!(detail["aliases"], serde_json::json!([]));

    // The overview (cached for 10 s): two more aliases, one more account that has any.
    tokio::time::sleep(Duration::from_secs(11)).await;
    let (_, after) = admin_get("/v1/admin/overview").await;
    let n = |v: &Value, k: &str| v["accounts"][k].as_i64().unwrap_or_else(|| panic!("no accounts.{k} in {v}"));
    assert_eq!(n(&after, "aliases") - n(&before, "aliases"), 2);
    assert_eq!(n(&after, "with_aliases") - n(&before, "with_aliases"), 1);
    assert_eq!(n(&after, "aliases").to_string(), sql("SELECT COUNT(*) FROM username_aliases"));
}

/// The verified phone numbers in the admin API: in the list, in the detail, as a filter, as a
/// search and counted in the overview. The numbers are written straight into the table.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn verified_phone_numbers_are_shown_filtered_and_counted() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    let (found, hidden, none) = (Client::new("desktop"), Client::new("desktop"), Client::new("desktop"));
    let (a, b, c) = (found.register().await, hidden.register().await, none.register().await);
    tokio::time::sleep(Duration::from_secs(11)).await;
    let (_, before) = admin_get("/v1/admin/overview").await;
    let n = now_ms() % 10_000_000;
    let (pa, pb) = (format!("+4074{n:07}"), format!("+4075{n:07}"));
    for (id, phone, discoverable) in [(&a, &pa, 1), (&b, &pb, 0)] {
        let hash = hex::encode(Sha256::digest(phone.as_bytes()));
        sql(&format!("UPDATE accounts SET phone = '{phone}', phone_hash = UNHEX('{hash}'), discoverable_by_phone = {discoverable} WHERE id = '{id}'"));
    }

    let (_, all) = list("").await;
    for (id, phone, discoverable) in [(&a, Value::from(pa.as_str()), true), (&b, Value::from(pb.as_str()), false), (&c, Value::Null, false)] {
        let item = find(&all, id).unwrap();
        assert_eq!((&item["phone"], &item["discoverable"]), (&phone, &Value::from(discoverable)));
        let (_, detail) = admin_get(&format!("/v1/admin/accounts/{id}")).await;
        assert_eq!((&detail["phone"], &detail["discoverable"]), (&phone, &Value::from(discoverable)));
    }

    let (total, with) = list("&with_phone=1").await;
    assert_eq!(total.to_string(), sql("SELECT COUNT(*) FROM accounts WHERE phone IS NOT NULL"));
    assert!(find(&with, &a).is_some() && find(&with, &b).is_some() && find(&with, &c).is_none());
    assert!(with.iter().all(|i| i["phone"].is_string()));
    let (_, v) = admin_get("/v1/admin/accounts?with_phone=1&active_hours=24").await;
    assert_eq!(v["filter"], serde_json::json!({"active_hours": 24, "created_since": null, "with_phone": true}));
    assert_eq!(admin_get("/v1/admin/accounts?with_phone=yes").await.0, 400);

    // By the whole number, however it is written; a part of one finds nothing.
    let spaced = format!("%2B40%20{}%20{}-{}", &pb[3..6], &pb[6..9], &pb[9..]);
    for query in [format!("%2B{}", &pb[1..]), spaced] {
        let (_, v) = admin_get(&format!("/v1/admin/accounts?query={query}")).await;
        assert_eq!((v["total"].as_i64(), v["items"][0]["id"].as_str()), (Some(1), Some(b.as_str())), "{query}");
    }
    let (_, v) = admin_get(&format!("/v1/admin/accounts?query=%2B{}", &pb[1..10])).await;
    assert_eq!(v["total"], 0);

    tokio::time::sleep(Duration::from_secs(11)).await;
    let (_, after) = admin_get("/v1/admin/overview").await;
    let n = |v: &Value, k: &str| v["accounts"][k].as_i64().unwrap_or_else(|| panic!("no accounts.{k} in {v}"));
    assert_eq!(n(&after, "with_phone") - n(&before, "with_phone"), 2);
    assert_eq!(n(&after, "with_phone_discoverable") - n(&before, "with_phone_discoverable"), 1);
}

/// The attachments page of the admin API: the summary, the accounts by space and the list of
/// files, from rows written straight into the table (no file is uploaded).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attachments_are_summarised_and_listed_without_their_ids() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    const MB: i64 = 1 << 20;
    let (small, big) = (Client::new("desktop"), Client::new("android"));
    let a = small.register().await;
    let b = big.register().await;
    let (_, before) = admin_get("/v1/admin/attachments/summary?days=2").await;

    // Account a: two message files, an avatar and an upload that never completed; account b:
    // one large file. (id, owner, kind, size, state, minutes ago)
    let now = now_ms();
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let files: [(&str, &str, i64, i64, i64); 5] =
        [(&a, "message", 500_000, 2, 50), (&a, "message", 20 * MB, 2, 40), (&a, "avatar", 100_000, 2, 30), (&a, "message", 3 * MB, 0, 20), (&b, "message", 150 * MB, 2, 10)];
    for (i, (owner, kind, size, state, minutes)) in files.iter().enumerate() {
        let created = now - minutes * 60_000;
        let uploaded = if *state == 2 { (created + 1000).to_string() } else { "NULL".into() };
        sql(&format!(
            "INSERT INTO attachments (id, owner_id, kind, size, state, created_at, uploaded_at) VALUES ('{}{i:02}', '{owner}', '{kind}', {size}, {state}, {created}, {uploaded})",
            &tag[..30]
        ));
    }

    // The summary: totals, kinds, size ranges, unfinished uploads, accounts, today's uploads.
    let (status, after) = admin_get("/v1/admin/attachments/summary?days=2").await;
    assert_eq!(status, 200, "{after}");
    let delta = |path: &[&str]| {
        let at = |v: &Value| path.iter().fold(v.clone(), |v, k| match k.parse::<usize>() { Ok(i) => v[i].clone(), Err(_) => v[*k].clone() }).as_i64().unwrap();
        at(&after) - at(&before)
    };
    assert_eq!((delta(&["stored", "files"]), delta(&["stored", "bytes"])), (4, 600_000 + 170 * MB));
    assert_eq!((delta(&["unfinished", "files"]), delta(&["unfinished", "bytes"])), (1, 3 * MB));
    assert_eq!((delta(&["kinds", "avatar", "files"]), delta(&["kinds", "message", "files"])), (1, 3));
    assert_eq!(delta(&["accounts"]), 2);
    let ranges: Vec<i64> = (0..5).map(|i| delta(&["sizes", &i.to_string(), "files"])).collect();
    assert_eq!(ranges, [2, 0, 1, 0, 1]);
    assert_eq!(after["sizes"][0]["to"], MB);
    assert_eq!(after["sizes"][4], serde_json::json!({"from": 100 * MB, "to": null, "files": after["sizes"][4]["files"], "bytes": after["sizes"][4]["bytes"]}));
    let days = after["days"].as_array().unwrap();
    assert_eq!(days.len(), 2);
    let day_files = |v: &Value| v["days"].as_array().unwrap().iter().map(|d| d["files"].as_i64().unwrap()).sum::<i64>();
    assert_eq!(day_files(&after) - day_files(&before), 4);
    assert_eq!(after["stored"]["files"].to_string(), sql("SELECT COUNT(*) FROM attachments WHERE state = 2"));

    // Accounts by space: b (one large file) before a; a's three uploaded files.
    let mut accounts: Vec<Value> = Vec::new();
    loop {
        let (status, v) = admin_get(&format!("/v1/admin/attachments/accounts?limit=100&offset={}", accounts.len())).await;
        assert_eq!(status, 200, "{v}");
        let page = v["items"].as_array().unwrap().clone();
        let total = v["total"].as_i64().unwrap() as usize;
        accounts.extend(page.iter().cloned());
        if page.is_empty() || accounts.len() >= total {
            assert_eq!(accounts.len(), total);
            break;
        }
    }
    let position = |id: &str| accounts.iter().position(|x| x["account_id"] == id).unwrap();
    assert!(position(&b) < position(&a));
    assert!(accounts.windows(2).all(|w| w[0]["bytes"].as_i64() >= w[1]["bytes"].as_i64()), "not by space");
    let row = &accounts[position(&a)];
    assert_eq!((row["files"].as_i64(), row["bytes"].as_i64(), row["largest"].as_i64()), (Some(3), Some(600_000 + 20 * MB), Some(20 * MB)));
    assert_eq!((row["first_at"].as_i64(), row["last_at"].as_i64()), (Some(now - 50 * 60_000 + 1000), Some(now - 30 * 60_000 + 1000)));
    assert_eq!(row["number"].as_str().unwrap(), sql(&format!("SELECT number FROM accounts WHERE id = '{a}'")));

    // The list of one account: every file, sorted by the server, one page at a time.
    let files_of = |params: String| async move {
        let (status, v) = admin_get(&format!("/v1/admin/attachments?{params}")).await;
        assert_eq!(status, 200, "{v}");
        (v["total"].as_i64().unwrap(), v["items"].as_array().unwrap().clone())
    };
    let sizes = |items: &[Value]| items.iter().map(|x| x["size"].as_i64().unwrap()).collect::<Vec<_>>();
    let (total, items) = files_of(format!("account={a}&sort=size&order=asc")).await;
    assert_eq!(total, 4);
    assert_eq!(sizes(&items), [100_000, 500_000, 3 * MB, 20 * MB]);
    let (_, items) = files_of(format!("account={a}&sort=size")).await;
    assert_eq!(sizes(&items), [20 * MB, 3 * MB, 500_000, 100_000]);
    let (_, newest) = files_of(format!("account={a}")).await;
    assert_eq!(sizes(&newest), [3 * MB, 100_000, 20 * MB, 500_000]);
    let (total, items) = files_of(format!("account={a}&sort=size&limit=2&offset=1")).await;
    assert_eq!((total, sizes(&items)), (4, vec![3 * MB, 500_000]));
    let (total, _) = files_of(String::new()).await;
    assert_eq!(total.to_string(), sql("SELECT COUNT(*) FROM attachments"));

    // Kind and state, and when each file goes away: an unfinished upload after a day, a
    // message file after the retention the summary names, an avatar never.
    let ttl = after["ttl_days"].as_i64().unwrap() * 86_400_000;
    let (total, items) = files_of(format!("account={a}&state=unfinished")).await;
    assert_eq!(total, 1);
    let f = &items[0];
    assert_eq!((f["state"].as_str(), f["uploaded_at"].as_i64(), f["expires_at"].as_i64()), (Some("unfinished"), None, Some(now - 20 * 60_000 + 86_400_000)));
    let (total, items) = files_of(format!("account={a}&kind=avatar")).await;
    assert_eq!((total, &items[0]["expires_at"], items[0]["state"].as_str()), (1, &Value::Null, Some("uploaded")));
    let (total, items) = files_of(format!("account={a}&kind=message&state=uploaded&sort=size")).await;
    assert_eq!(total, 2);
    assert_eq!(items[0]["expires_at"].as_i64(), Some(now - 40 * 60_000 + ttl));
    assert_eq!((items[0]["account_id"].as_str(), items[0]["kind"].as_str()), (Some(a.as_str()), Some("message")));

    // The id under which a file is fetched is never in an answer.
    let body = serde_json::to_string(&(&after, &accounts, &newest)).unwrap();
    assert!(!body.contains(&tag[..30]), "an attachment id in an answer");
    assert!(newest[0].get("id").is_none());

    // What is not understood is refused.
    for bad in ["sort=name", "order=up", "kind=video", "state=gone", "account=x", "limit=0"] {
        let (status, v) = admin_get(&format!("/v1/admin/attachments?{bad}")).await;
        assert_eq!(status, 400, "{bad}: {v}");
    }
    sql(&format!("DELETE FROM attachments WHERE id LIKE '{}%'", &tag[..30]));
}

/// A signed POST without a body to the admin API; returns the status.
async fn admin_post(path: &str) -> u16 {
    let ts = now_ms().to_string();
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let message = format!("dialog-admin-v1\nPOST\n{path}\n{ts}\n{nonce}\n{}", hex::encode(Sha256::digest(b"")));
    let key = SigningKey::from_bytes(&std::array::from_fn(|i| i as u8));
    reqwest::Client::new()
        .post(format!("{}{path}", server()))
        .header("X-Admin-Key", b64(key.verifying_key().to_bytes()))
        .header("X-Admin-Timestamp", &ts)
        .header("X-Admin-Nonce", &nonce)
        .header("X-Admin-Signature", b64(key.sign(message.as_bytes()).to_bytes()))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

/// POST /v1/admin/accounts/{id}/delete removes the account and what it owns, keeps its number
/// retired without anything to restore it with, and leaves other accounts alone.
#[tokio::test(flavor = "multi_thread")]
async fn the_admin_deletes_an_account_for_good() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    let kept = Client::new("desktop");
    let a = kept.register().await;
    let gone = Client::new("android");
    let b = gone.register().await;
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM devices WHERE account_id = '{b}'")), "1");

    assert_eq!(admin_post("/v1/admin/accounts/not-an-id/delete").await, 400);
    // The day's deleted accounts in the statistics, read from the numbers they leave behind.
    let gone = |v: &Value| v["days"].as_array().unwrap().last().unwrap()["accounts_deleted"].as_i64().unwrap();
    let (_, stats_before) = admin_get("/v1/admin/stats?days=2").await;
    assert_eq!(admin_post(&format!("/v1/admin/accounts/{b}/delete")).await, 204);
    let (_, stats_after) = admin_get("/v1/admin/stats?days=2").await;
    assert_eq!(gone(&stats_after), gone(&stats_before) + 1, "one more account deleted today");
    let own = |v: &Value| v["days"].as_array().unwrap().last().unwrap()["accounts_deleted_self"].as_i64().unwrap();
    assert_eq!(own(&stats_after), own(&stats_before), "the operator's deletion is not the owner's");
    assert_eq!(stats_after["days"][1]["accounts_deleted_inactive"], stats_before["days"][1]["accounts_deleted_inactive"]);

    assert_eq!(admin_get(&format!("/v1/admin/accounts/{b}")).await.0, 404);
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM accounts WHERE id = '{b}'")), "0");
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM devices WHERE account_id = '{b}'")), "0");
    // The number stays retired, and nothing is kept that a recovery phrase could restore.
    assert_eq!(
        sql(&format!(
            "SELECT COUNT(*) FROM account_numbers WHERE account_id = '{b}' AND deleted_at IS NOT NULL \
             AND recovery_public_key IS NULL AND identity_key IS NULL"
        )),
        "1"
    );
    // Deleting again: the account is unknown.
    assert_eq!(admin_post(&format!("/v1/admin/accounts/{b}/delete")).await, 404);
    // The other account is untouched.
    assert_eq!(admin_get(&format!("/v1/admin/accounts/{a}")).await.0, 200);
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM devices WHERE account_id = '{a}'")), "1");
    // An account its owner deletes from the app counts in both figures.
    kept.core.run(|i| async move { i.delete_account(PASSWORD).await }).await.unwrap();
    let (_, stats_own) = admin_get("/v1/admin/stats?days=2").await;
    assert_eq!(own(&stats_own), own(&stats_after) + 1, "deleted by its owner");
    assert_eq!(gone(&stats_own), gone(&stats_after) + 1);
}

/// The reason given when an account is deleted from the app reaches the operator without the
/// account; without one, or with one the server does not know, the account is deleted as well.
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_can_say_why() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    const PATH: &str = "/v1/admin/deletion-reasons?days=7";
    let count = |v: &Value, reason: &str| v["reasons"].as_array().unwrap().iter().find(|r| r["reason"] == reason).unwrap()["count"].as_i64().unwrap();
    let n = |v: &Value, field: &str| v[field].as_i64().unwrap();
    let (status, before) = admin_get(PATH).await;
    assert_eq!(status, 200, "{before}");

    let tag = uuid::Uuid::new_v4().simple().to_string();
    let words = format!("no polls {tag}");
    let mut ids = Vec::new();
    // Through the call the apps make, which hands the answer over as it is.
    for answer in [
        serde_json::json!({"password": PASSWORD, "reason": "missing_feature", "comment": format!(" {words}\n")}),
        serde_json::json!({"password": PASSWORD}),
        serde_json::json!({"password": PASSWORD, "reason": "made_up", "comment": "x"}),
    ] {
        let c = Client::new("android");
        let id = c.register().await;
        // The password is checked before anything is kept.
        let wrong = c.core.run(|i| async move { i.delete_account_because("not the password", Some("privacy"), None).await }).await;
        assert!(wrong.is_err());
        chat_core::rpc::dispatch(&c.core, "delete_account", answer).await.unwrap();
        assert_eq!(sql(&format!("SELECT COUNT(*) FROM accounts WHERE id = '{id}'")), "0");
        ids.push(id);
    }

    let (_, after) = admin_get(PATH).await;
    assert_eq!(n(&after, "deleted"), n(&before, "deleted") + 3);
    assert_eq!(n(&after, "no_reason"), n(&before, "no_reason") + 2);
    assert_eq!(count(&after, "missing_feature"), count(&before, "missing_feature") + 1);
    assert_eq!(count(&after, "privacy"), count(&before, "privacy"));
    let items = after["comments"]["items"].as_array().unwrap();
    let item = items.iter().find(|i| i["comment"] == words.as_str()).expect("the comment, on one line");
    assert_eq!((&item["reason"], &item["system"], &item["age_from_days"]), (&"missing_feature".into(), &"android".into(), &0.into()));
    // Nothing kept or answered names the account.
    let kept = sql("SELECT * FROM deletion_reasons") + &after.to_string();
    for id in &ids {
        let number = sql(&format!("SELECT number FROM account_numbers WHERE account_id = '{id}'"));
        assert!(!kept.contains(id.as_str()) && !kept.contains(&number));
    }
    // Pages.
    let (_, page) = admin_get("/v1/admin/deletion-reasons?days=7&limit=1&offset=1000").await;
    assert_eq!((page["comments"]["items"].as_array().unwrap().len(), &page["comments"]["total"]), (0, &after["comments"]["total"]));
    for bad in ["days=0", "days=366", "limit=0", "limit=101"] {
        assert_eq!(admin_get(&format!("/v1/admin/deletion-reasons?{bad}")).await.0, 400, "{bad}");
    }
}

/// `GET /v1/admin/groups/list` and `/v1/admin/groups/{id}`: each classic group with its creator,
/// its members by number and username, its link and its public name; found by public name, by
/// a member and by the start of its id.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn groups_are_listed_with_their_creator_members_and_public_name() {
    if skip() {
        return;
    }
    let _one = ONE_AT_A_TIME.lock().await;
    let (ana, bob) = (Client::new("desktop"), Client::new("android"));
    let (a, b) = (ana.register().await, bob.register().await);
    let tag = &uuid::Uuid::new_v4().simple().to_string()[..10];
    let (ana_name, public_name) = (format!("ana_{tag}"), format!("club_{tag}"));
    sql(&format!("UPDATE accounts SET username = '{ana_name}' WHERE id = '{a}'"));
    let b_number = sql(&format!("SELECT number FROM accounts WHERE id = '{b}'"));
    let now = now_ms();
    let group = |created_at: i64, rules: &str| {
        let id = uuid::Uuid::new_v4().to_string();
        sql(&format!(
            "INSERT INTO chat_groups (id, revision, metadata, created_by, created_at, only_admins_send) VALUES ('{id}', 1, 'x', '{a}', {created_at}, {rules})"
        ));
        id
    };
    let member = |g: &str, account: &str, role: &str, at: i64| {
        sql(&format!("INSERT INTO group_members (group_id, account_id, role, joined_at, added_by) VALUES ('{g}', '{account}', '{role}', {at}, '{a}')"));
    };
    // A public group of two (link without approval, only admins write) and a plain one of one.
    let open = group(now - 5_000, "1");
    member(&open, &a, "admin", now - 5_000);
    member(&open, &b, "member", now - 1_000);
    sql(&format!(
        "INSERT INTO group_invites (group_id, token_hash, approval, preview, created_by, created_at) VALUES ('{open}', UNHEX(SHA2('{open}', 256)), 0, 'p', '{a}', {now})"
    ));
    sql(&format!("INSERT INTO group_names (name, group_id, secret, created_by, created_at) VALUES ('{public_name}', '{open}', UNHEX(LEFT(SHA2('{open}', 256), 32)), '{a}', {now})"));
    let plain = group(now - 9_000, "0");
    member(&plain, &a, "admin", now - 9_000);

    // By a member's username: both groups, the newer first.
    let (status, v) = admin_get_owned(format!("/v1/admin/groups/list?query={ana_name}")).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["total"], 2);
    let items = v["items"].as_array().unwrap();
    assert_eq!([&items[0]["id"], &items[1]["id"]], [&Value::from(open.clone()), &Value::from(plain.clone())]);
    let g = &items[0];
    assert_eq!(g["creator_username"], ana_name.as_str());
    assert_eq!(g["created_by"], a.as_str());
    assert_eq!(g["public_name"], public_name.as_str());
    assert_eq!((g["members"].as_i64(), g["admins"].as_i64()), (Some(2), Some(1)));
    assert_eq!((g["invite_link"].as_bool(), g["invite_approval"].as_bool(), g["only_admins_send"].as_bool()), (Some(true), Some(false), Some(true)));
    assert_eq!(g["last_joined_at"], now - 1_000);
    assert!(g.get("metadata").is_none() && g.get("member_list").is_none(), "the list carries no metadata and no members: {g}");
    assert_eq!((items[1]["public_name"].is_null(), items[1]["invite_link"].as_bool(), items[1]["members"].as_i64()), (true, Some(false), Some(1)));

    // By the other member's number: only the group they are in. By part of the public name,
    // with or without the @; by the start of the id. The filters keep the public one.
    for query in [b_number.clone(), public_name[2..].to_string(), format!("%40{public_name}"), open[..8].to_string()] {
        let (status, v) = admin_get_owned(format!("/v1/admin/groups/list?query={query}")).await;
        assert_eq!(status, 200, "{query}: {v}");
        let ids: Vec<&str> = v["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
        assert!(ids.contains(&open.as_str()) && !ids.contains(&plain.as_str()), "{query}: {ids:?}");
    }
    for filter in ["public", "link"] {
        let (status, v) = admin_get_owned(format!("/v1/admin/groups/list?query={ana_name}&filter={filter}")).await;
        assert_eq!((status, v["total"].as_i64()), (200, Some(1)), "{filter}: {v}");
        assert_eq!(v["items"][0]["id"], open.as_str());
    }
    assert_eq!(admin_get("/v1/admin/groups/list?filter=secret").await.0, 400);
    // Without a query: every group, a page at a time, with the total of them all.
    let (status, page) = admin_get("/v1/admin/groups/list?limit=1").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert!(page["total"].as_i64().unwrap() >= 2);

    // The detail: the same row plus the members, oldest first.
    let (status, d) = admin_get_owned(format!("/v1/admin/groups/{open}")).await;
    assert_eq!(status, 200, "{d}");
    assert_eq!(d["public_name"], public_name.as_str());
    let members = d["member_list"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    assert_eq!((members[0]["account_id"].as_str(), members[0]["role"].as_str(), members[0]["username"].as_str()), (Some(a.as_str()), Some("admin"), Some(ana_name.as_str())));
    assert_eq!((members[1]["number"].as_str(), members[1]["role"].as_str(), members[1]["username"].is_null()), (Some(b_number.as_str()), Some("member"), true));
    assert_eq!(admin_get_owned(format!("/v1/admin/groups/{}", uuid::Uuid::new_v4())).await.0, 404);
    assert_eq!(admin_get("/v1/admin/groups/nope").await.0, 400);

    // The statistics still answer on their own path.
    assert_eq!(admin_get("/v1/admin/groups?days=7").await.0, 200);
    // A group whose creator is gone stays listed, without a creator.
    sql(&format!("UPDATE chat_groups SET created_by = '{}' WHERE id = '{plain}'", uuid::Uuid::new_v4()));
    let (_, d) = admin_get_owned(format!("/v1/admin/groups/{plain}")).await;
    assert!(d["creator_number"].is_null() && d["creator_username"].is_null(), "{d}");
}

/// An abuse report in the admin API: the list has its reason, comment and message count, and
/// the report itself has the messages the reporter chose to send.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn report_details() {
    if skip() {
        return;
    }
    let reporter = Client::new("desktop");
    let r = reporter.register().await;
    let reported = Client::new("android");
    let a = reported.register().await;
    let target = a.clone();
    reporter
        .core
        .run(move |i| async move { i.report_spam(&target, false, Some("harassment"), Some("  keeps writing  "), true).await })
        .await
        .unwrap();

    let find = |v: &Value| v["items"].as_array().unwrap().iter().find(|x| x["reporter_account_id"] == r.as_str()).cloned();
    let (status, v) = admin_get("/v1/admin/reports?status=open&limit=500").await;
    assert_eq!(status, 200, "{v}");
    let item = find(&v).expect("the report is listed");
    assert_eq!(item["reported_account_id"], a.as_str());
    assert_eq!(item["reason"], "harassment");
    assert_eq!(item["comment"], "keeps writing");
    // The two never wrote to each other: nothing to send.
    assert_eq!(item["message_count"], 0);
    let id = item["id"].as_i64().unwrap();

    // Messages as the server stores them after checking a report that had some.
    sql(&format!(
        "UPDATE spam_reports SET messages = '[{{\"from_reporter\":false,\"sent_at\":1790000000000,\"kind\":\"text\",\"text\":\"hi\"}},{{\"from_reporter\":true,\"sent_at\":1790000001000,\"kind\":\"image\",\"text\":\"\"}}]' WHERE id = {id}"
    ));
    let (_, v) = admin_get("/v1/admin/reports?status=open&limit=500").await;
    assert_eq!(find(&v).unwrap()["message_count"], 2);
    let (status, detail) = admin_get(&format!("/v1/admin/reports/{id}")).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["comment"], "keeps writing");
    assert_eq!(detail["details_expired"], false);
    let messages = detail["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0], serde_json::json!({"from_reporter": false, "sent_at": 1_790_000_000_000i64, "kind": "text", "text": "hi"}));
    assert_eq!(messages[1]["kind"], "image");

    assert_eq!(admin_get("/v1/admin/reports/999999999").await.0, 404);
}
