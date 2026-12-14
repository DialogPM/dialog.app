//! The server's maintenance job and a device that was not seen for a long time, against a
//! real server: a device another device of the account outlived is unlinked, unless a push
//! provider accepted a wake-up for it in the meantime (a phone that only shows notifications
//! does not talk to the server, and its owner may use another device for weeks).
//!
//! The time is simulated by moving the device's dates back in the server's database, and the
//! server must run its jobs often (`CHATAPP_JOB_INTERVAL_SECONDS`, set by
//! `scripts/test-e2e.sh`).
//!
//! `scripts/test-e2e.sh --test e2e_inactive_device`

use std::sync::Arc;
use std::time::Duration;

use chat_core::{Core, CoreConfig, EventSink};
use serde_json::Value;

const PASSWORD: &str = "correct horse battery";
const DAY_MS: i64 = 86_400_000;

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _: &str, _: Value) {}
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn device(dir: &std::path::Path, platform: &str) -> Core {
    Core::start(CoreConfig {
        data_dir: dir.to_path_buf(),
        db_key: [7u8; 32],
        default_server_url: server(),
        platform: platform.into(),
        events: Arc::new(NoEvents),
    })
    .unwrap()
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

fn linked(account: &str, device: u32) -> bool {
    sql(&format!("SELECT COUNT(*) FROM devices WHERE account_id = '{account}' AND device_id = {device}")) == "1"
}

/// Waits for the job to unlink the device; false when it is still there after `secs`.
async fn unlinked_within(account: &str, device: u32, secs: u64) -> bool {
    for _ in 0..secs * 4 {
        if !linked(account, device) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phone_that_gets_its_notifications_stays_linked() {
    if server().is_empty() || std::env::var("CHATAPP_E2E_MYSQL").is_err() {
        eprintln!("CHATAPP_E2E_SERVER / CHATAPP_E2E_MYSQL not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();

    // An account on a phone, then the same account on a computer.
    let phone_dir = tempfile::tempdir().unwrap();
    let phone = device(phone_dir.path(), "ios");
    let url = server();
    let reg = phone.run(move |i| async move { i.register(&url, PASSWORD, "Phone").await }).await.unwrap();
    let (account, phone_id) = (reg.account.account_id.clone(), reg.account.device_id);
    let pc_dir = tempfile::tempdir().unwrap();
    let pc = device(pc_dir.path(), "cli");
    let (url, number) = (server(), reg.account.number.clone());
    let on_pc = pc.run(move |i| async move { i.login(&url, &number, PASSWORD, "Computer", None).await }).await.unwrap();
    assert!(linked(&account, phone_id) && linked(&account, on_pc.device_id));

    // The phone's app is closed for good; the computer goes on being used.
    phone.shutdown().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let now: i64 = sql("SELECT CAST(UNIX_TIMESTAMP(NOW(3)) * 1000 AS SIGNED)").parse().unwrap();
    let days_ago = |d: i64| now - d * DAY_MS;
    let set = |seen: i64, push_ok: Option<i64>| {
        sql(&format!(
            "UPDATE devices SET last_seen_at = {seen}, push_ok_at = {} WHERE account_id = '{account}' AND device_id = {phone_id}",
            push_ok.map_or("NULL".to_string(), |v| v.to_string())
        ));
    };

    // Not opened for 40 days, but a wake-up was accepted for it yesterday: it stays.
    set(days_ago(40), Some(days_ago(1)));
    assert!(!unlinked_within(&account, phone_id, 8).await, "a phone that gets its notifications was unlinked");

    // The last accepted wake-up is as old as that: the app is taken for abandoned.
    set(days_ago(40), Some(days_ago(40)));
    assert!(unlinked_within(&account, phone_id, 20).await, "an abandoned device was kept");
    assert!(linked(&account, on_pc.device_id), "the device in use is kept");
    pc.shutdown().await;

    // A device that never had a wake-up accepted (a computer, a phone without notifications)
    // is unlinked as before, and the last device of an account is never unlinked.
    let (a_dir, b_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let a = device(a_dir.path(), "cli");
    let url = server();
    let reg = a.run(move |i| async move { i.register(&url, PASSWORD, "First").await }).await.unwrap();
    let (account, first) = (reg.account.account_id.clone(), reg.account.device_id);
    a.shutdown().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    sql(&format!("UPDATE devices SET last_seen_at = {} WHERE account_id = '{account}'", days_ago(40)));
    assert!(!unlinked_within(&account, first, 8).await, "the only device of an account was unlinked");
    let b = device(b_dir.path(), "cli");
    let (url, number) = (server(), reg.account.number.clone());
    b.run(move |i| async move { i.login(&url, &number, PASSWORD, "Second", None).await }).await.unwrap();
    assert!(unlinked_within(&account, first, 20).await, "a device nobody used for 40 days was kept");
    b.shutdown().await;
}
