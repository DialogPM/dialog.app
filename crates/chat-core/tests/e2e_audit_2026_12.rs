//! What the external audit of the server (security-audit/2026-12-06-server-rs-audit-extern.md)
//! found and the server now refuses, against a real server:
//!
//! - a disabled bot cannot be made to write by its owner, and the bots of a banned account stop
//!   answering on their token (H1, H2);
//! - a username released by an account stays reserved for it even when someone else asks for it
//!   in the same moment, and an account keeps only a few reservations (M4).
//!
//! `scripts/test-e2e.sh --test e2e_audit_2026_12`

use std::sync::Arc;

use chat_core::{Core, CoreConfig, ErrorCode, EventSink};
use serde_json::{json, Value};

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _event: &str, _payload: Value) {}
}

const PASSWORD: &str = "Audit-test-password-1";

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

struct Client {
    core: Core,
    account: String,
    _dir: tempfile::TempDir,
}

async fn client(name: &'static str) -> Client {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::start(CoreConfig {
        data_dir: dir.path().to_path_buf(),
        db_key: [7u8; 32],
        default_server_url: server(),
        platform: "cli".into(),
        events: Arc::new(NoEvents),
    })
    .unwrap();
    let u = server();
    let account = core.run(move |i| async move { i.register(&u, PASSWORD, name).await }).await.unwrap().account.account_id;
    Client { core, account, _dir: dir }
}

/// One Bot API call: (HTTP status, body).
async fn bot_api(token: &str, method: &str, params: Value) -> (u16, Value) {
    let url = format!("{}/bot/{token}/{method}", server());
    let resp = reqwest::Client::new().post(url).json(&params).send().await.unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(Value::Null))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disabled_bot_and_the_bots_of_a_banned_account_are_silent() {
    if skip() {
        return;
    }
    let owner = client("owner").await;
    let user = client("user").await;

    let username = format!("a{}_bot", &owner.account[..8]);
    let name = username.clone();
    let created = owner.core.run(move |i| async move { i.bot_create(&name, "Audit", "").await }).await.unwrap();
    let (bot, token) = (created.bot.id.clone(), created.token.clone());
    let name = username.clone();
    let found = user.core.run(move |i| async move { i.bot_find(&name).await }).await.unwrap();
    let id = found.id.clone();
    user.core.run(move |i| async move { i.bot_start(&id).await }).await.unwrap();
    let id = bot.clone();
    let subs = owner.core.run(move |i| async move { i.bot_subscribers(&id).await }).await.unwrap();
    let chat = subs.iter().find(|s| !s.mine).expect("the user's chat").chat_id.clone();

    // Enabled: the owner's test message and the token both work.
    let (id, to) = (bot.clone(), chat.clone());
    owner.core.run(move |i| async move { i.bot_send_test(&id, &to, "before").await }).await.unwrap();
    assert_eq!(bot_api(&token, "getMe", json!({})).await.0, 200);

    // Disabled (by the operator): the owner cannot make it write either. Before the fix the
    // owner's own send skipped the check the token goes through.
    sql(&format!("UPDATE bots SET disabled_at = 1 WHERE id = '{bot}'"));
    let (id, to) = (bot.clone(), chat.clone());
    let err = owner.core.run(move |i| async move { i.bot_send_test(&id, &to, "while disabled").await }).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden, "{err:?}");
    let (status, body) = bot_api(&token, "sendMessage", json!({"chat_id": chat, "text": "while disabled"})).await;
    assert_eq!(status, 403, "{body}");
    sql(&format!("UPDATE bots SET disabled_at = NULL WHERE id = '{bot}'"));
    assert_eq!(bot_api(&token, "getMe", json!({})).await.0, 200);

    // The owner is banned: its bots stop with it, and come back with it.
    // A getUpdates that waits when the ban comes ends at the next wake-up, refused.
    let waiting = {
        let token = token.clone();
        tokio::spawn(async move { bot_api(&token, "getUpdates", json!({"offset": i64::MAX, "timeout": 20})).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    sql(&format!("UPDATE accounts SET banned_at = 1 WHERE id = '{}'", owner.account));
    let id = bot.clone();
    let _ = user.core.run(move |i| async move { i.bot_stop(&id).await }).await;
    let (status, body) = tokio::time::timeout(std::time::Duration::from_secs(10), waiting).await.expect("the poll ended").unwrap();
    assert_eq!(status, 403, "{body}");
    let (status, body) = bot_api(&token, "getMe", json!({})).await;
    assert_eq!(status, 403, "{body}");
    let (status, body) = bot_api(&token, "sendMessage", json!({"chat_id": chat, "text": "while banned"})).await;
    assert_eq!(status, 403, "{body}");
    // Nor can anyone write to them meanwhile: nothing piles up for a script that cannot collect.
    let before = sql(&format!("SELECT COUNT(*) FROM bot_updates WHERE bot_id = '{bot}'"));
    let id = bot.clone();
    let err = user.core.run(move |i| async move { i.bot_start(&id).await }).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden, "{err:?}");
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM bot_updates WHERE bot_id = '{bot}'")), before);
    sql(&format!("UPDATE accounts SET banned_at = NULL WHERE id = '{}'", owner.account));
    assert_eq!(bot_api(&token, "getMe", json!({})).await.0, 200);
    let id = bot.clone();
    user.core.run(move |i| async move { i.bot_start(&id).await }).await.unwrap();
    let (status, body) = bot_api(&token, "sendMessage", json!({"chat_id": chat, "text": "after"})).await;
    assert_eq!(status, 200, "{body}");
}

async fn set_username(c: &Client, name: &str) -> Result<Option<String>, chat_core::CoreError> {
    let name = name.to_string();
    c.core.run(move |i| async move { i.set_username(Some(name)).await }).await
}

fn reservations(account: &str) -> i64 {
    sql(&format!("SELECT COUNT(*) FROM username_reservations WHERE account_id = '{account}'")).parse().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_released_username_stays_with_the_account_that_had_it() {
    if skip() {
        return;
    }
    let a = client("first").await;
    let b = client("second").await;
    let tag = a.account[..8].to_string();
    let tag = tag.as_str();
    let first = format!("aud{tag}a");

    set_username(&a, &first).await.unwrap();
    set_username(&a, &format!("aud{tag}b")).await.unwrap();
    // Someone else asks for the name just released: refused, and the reservation is intact.
    let err = set_username(&b, &first).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
    assert_eq!(sql(&format!("SELECT account_id FROM username_reservations WHERE username = '{first}'")), a.account);

    // Many accounts asking at once (the race the audit describes: a reservation committed after
    // the other transaction began was not seen, and was then deleted by it).
    let c = Arc::new(a);
    let d = Arc::new(b);
    let second = format!("aud{tag}b");
    let (ca, cd, wanted) = (c.clone(), d.clone(), second.clone());
    let release = tokio::spawn(async move { set_username(&ca, &format!("aud{}c", &ca.account[..8])).await });
    let grab = tokio::spawn(async move { set_username(&cd, &wanted).await });
    release.await.unwrap().unwrap();
    // Whether it ran before the release (the name was still held) or after (reserved): refused.
    let err = grab.await.unwrap().unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
    assert_eq!(sql(&format!("SELECT account_id FROM username_reservations WHERE username = '{second}'")), c.account);

    // The account that released a name can take it back.
    set_username(&c, &first).await.unwrap();
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM username_reservations WHERE username = '{first}'")), "0");

    // An account changing its name over and over does not keep every name it touched.
    for n in 0..8 {
        set_username(&c, &format!("aud{tag}n{n}")).await.unwrap();
    }
    assert_eq!(reservations(&c.account), 5);
    // The latest ones are the ones kept.
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM username_reservations WHERE username = 'aud{tag}n6'")), "1");
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM username_reservations WHERE username = '{first}'")), "0");
}
