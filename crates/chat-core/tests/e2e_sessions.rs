//! Sessions in direct conversations (engine/sessions.rs) against a real server: the owner
//! turns them on with a phone and a laptop, the peer is an ordinary app without sessions.
//! Earlier messages become the legacy session, a new session gets its title from its first
//! message, the peer's replies land in the right session through the echo, the list can be
//! searched, pinned and renamed, the laptop follows every change, turning sessions off shows
//! one chat again and turning them on brings the sessions back; groups and bots have none.
//!
//! `scripts/test-e2e.sh --test e2e_sessions`

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chat_core::rpc::dispatch;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _event: &str, _payload: Value) {}
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

const PASSWORD: &str = "Sessions-test-password-1";

fn device(dir: &Path) -> Core {
    std::fs::create_dir_all(dir).unwrap();
    Core::start(CoreConfig { data_dir: dir.to_path_buf(), db_key: [7u8; 32], default_server_url: server(), platform: "cli".into(), events: Arc::new(NoEvents) }).unwrap()
}

/// A new account; returns (device, account id, number).
async fn account(dir: &Path, name: &str) -> (Core, String, String) {
    let core = device(dir);
    let r = dispatch(&core, "register", json!({"server_url": server(), "password": PASSWORD, "device_name": "first"})).await.unwrap();
    dispatch(&core, "confirm_mnemonic_saved", Value::Null).await.unwrap();
    dispatch(&core, "set_profile", json!({"name": name})).await.unwrap();
    (core, r["account"]["account_id"].as_str().unwrap().to_string(), r["account"]["number"].as_str().unwrap().to_string())
}

async fn direct(core: &Core, account_id: &str) -> String {
    dispatch(core, "open_direct_conversation", json!({"account_id": account_id})).await.unwrap()["id"].as_str().unwrap().to_string()
}

async fn call(core: &Core, command: &str, params: Value) -> Value {
    dispatch(core, command, params.clone()).await.unwrap_or_else(|e| panic!("{command} {params}: {e:?}"))
}

/// Polls `f` until it gives a value.
async fn until<F, Fut>(what: &str, f: F) -> Value
where
    F: Fn() -> Fut,
    Fut: Future<Output = Option<Value>>,
{
    for _ in 0..150 {
        if let Some(v) = f().await {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

async fn messages(core: &Core, conv: &str, session: Option<&str>) -> Vec<Value> {
    let mut p = json!({"conversation_id": conv, "limit": 200});
    if let Some(s) = session {
        p["session_id"] = json!(s);
    }
    call(core, "get_messages", p).await.as_array().cloned().unwrap()
}

fn texts(list: &[Value]) -> Vec<String> {
    let mut t: Vec<String> = list.iter().filter_map(|m| m["text"].as_str().map(String::from)).collect();
    t.sort();
    t
}

/// The message with this text in the conversation with `peer` (waits for it).
async fn message_with(core: &Core, peer: &str, text: &str) -> Value {
    until(&format!("\"{text}\""), || async {
        let conv = direct(core, peer).await;
        messages(core, &conv, None).await.into_iter().find(|m| m["text"] == text)
    })
    .await
}

async fn conversation(core: &Core, conv: &str) -> Value {
    call(core, "get_conversation", json!({"conversation_id": conv})).await
}

/// Waits until the conversation (with `peer`) on `core` satisfies `check`.
async fn conversation_until(core: &Core, peer: &str, what: &str, check: impl Fn(&Value) -> bool) -> Value {
    until(what, || async {
        let conv = direct(core, peer).await;
        Some(conversation(core, &conv).await).filter(|c| check(c))
    })
    .await
}

async fn list(core: &Core, conv: &str, query: Option<&str>) -> Vec<Value> {
    call(core, "sessions_list", json!({"conversation_id": conv, "query": query})).await.as_array().cloned().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sessions_across_devices() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let (phone, owner_id, owner_number) = account(&base.path().join("phone"), "Owner").await;
    let (peer, peer_id, _) = account(&base.path().join("peer"), "Ana").await;
    let laptop = device(&base.path().join("laptop"));
    call(&laptop, "login", json!({"server_url": server(), "number": owner_number, "password": PASSWORD, "device_name": "laptop"})).await;

    // A conversation from before sessions.
    let conv = direct(&phone, &peer_id).await;
    call(&phone, "send_message", json!({"conversation_id": conv, "text": "hello Ana"})).await;
    message_with(&peer, &owner_id, "hello Ana").await;
    let peer_conv = direct(&peer, &owner_id).await;
    call(&peer, "send_message", json!({"conversation_id": peer_conv, "text": "hi there"})).await;
    message_with(&phone, &peer_id, "hi there").await;
    message_with(&laptop, &peer_id, "hi there").await;
    message_with(&laptop, &peer_id, "hello Ana").await;
    let laptop_conv = direct(&laptop, &peer_id).await;

    // --- on: the earlier messages are the legacy session --------------------------------------
    let on = call(&phone, "sessions_set_enabled", json!({"conversation_id": conv, "enabled": true})).await;
    assert_eq!(on["sessions_enabled"], true);
    let legacy = on["session"].clone();
    assert_eq!((legacy["legacy"].clone(), legacy["current"].clone(), legacy["title"].clone()), (json!(true), json!(true), json!("")));
    assert_eq!(legacy["message_count"], 2);
    let legacy_id = legacy["id"].as_str().unwrap().to_string();
    assert_eq!(texts(&messages(&phone, &conv, Some(&legacy_id)).await), ["hello Ana", "hi there"]);
    conversation_until(&laptop, &peer_id, "sessions on, on the laptop", |c| c["sessions_enabled"] == true && c["session"]["id"] == json!(legacy_id)).await;
    assert_eq!(texts(&messages(&laptop, &laptop_conv, Some(&legacy_id)).await), ["hello Ana", "hi there"]);

    // --- a new session: an empty screen, then a title from the first message ------------------
    let new = call(&phone, "session_new", json!({"conversation_id": conv})).await;
    let s1 = new["session"]["id"].as_str().unwrap().to_string();
    assert!(s1 != legacy_id && new["session"]["message_count"] == 0 && new["session"]["title"] == "");
    assert!(messages(&phone, &conv, Some(&s1)).await.is_empty());
    assert_eq!(call(&phone, "session_new", json!({"conversation_id": conv})).await["session"]["id"], json!(s1), "still empty: no other");
    let text = "Plan the quarterly budget review for the marketing team please";
    let sent = call(&phone, "send_message", json!({"conversation_id": conv, "text": text})).await;
    assert_eq!(sent["session_id"], json!(s1));
    let titled = conversation(&phone, &conv).await;
    assert_eq!(titled["session"]["title"], "Plan the quarterly budget review for…");
    assert_eq!(titled["session"]["title_source"], "auto");
    assert_eq!(texts(&messages(&phone, &conv, Some(&s1)).await), [text]);

    // The peer, without sessions, stores the id and shows one ordinary chat.
    let at_peer = message_with(&peer, &owner_id, text).await;
    assert_eq!(at_peer["session_id"], json!(s1));
    let peer_view = conversation(&peer, &peer_conv).await;
    assert_eq!((peer_view["sessions_enabled"].clone(), peer_view["session"].clone()), (json!(false), Value::Null));
    // The first message of a new session was preceded by the announcement meant for apps
    // from before sessions (they clear the chat up to it); this app keeps everything.
    assert_eq!(texts(&messages(&peer, &peer_conv, None).await), ["Plan the quarterly budget review for the marketing team please", "hello Ana", "hi there"]);

    // The laptop follows: the session, its title, and our message in it.
    conversation_until(&laptop, &peer_id, "the new session on the laptop", |c| {
        c["session"]["id"] == json!(s1) && c["session"]["title"] == "Plan the quarterly budget review for…"
    })
    .await;
    let mine = message_with(&laptop, &peer_id, text).await;
    assert_eq!(mine["session_id"], json!(s1));

    // --- the peer's replies land in the session they answer ----------------------------------
    let reply = call(&peer, "send_message", json!({"conversation_id": peer_conv, "text": "Sure, first draft tomorrow"})).await;
    assert_eq!(reply["session_id"], json!(s1), "the echo of the latest session");
    for (core, c) in [(&phone, &conv), (&laptop, &laptop_conv)] {
        let m = message_with(core, &peer_id, "Sure, first draft tomorrow").await;
        assert_eq!(m["session_id"], json!(s1));
        assert_eq!(texts(&messages(core, c, Some(&s1)).await), ["Plan the quarterly budget review for the marketing team please", "Sure, first draft tomorrow"]);
    }
    // Even while the owner looks at another session.
    call(&phone, "session_open", json!({"conversation_id": conv, "session_id": legacy_id})).await;
    assert_eq!(conversation(&phone, &conv).await["session"]["id"], json!(legacy_id));
    call(&phone, "mark_read", json!({"conversation_id": conv})).await;
    call(&peer, "send_message", json!({"conversation_id": peer_conv, "text": "and the numbers too"})).await;
    let m = message_with(&phone, &peer_id, "and the numbers too").await;
    assert_eq!(m["session_id"], json!(s1));
    assert_eq!(texts(&messages(&phone, &conv, Some(&legacy_id)).await), ["hello Ana", "hi there"], "the open session is untouched");
    // Reading the open session leaves the other one unread.
    call(&phone, "mark_read", json!({"conversation_id": conv})).await;
    let l = list(&phone, &conv, None).await;
    let of = |l: &[Value], id: &str| l.iter().find(|s| s["id"] == json!(id)).cloned().unwrap();
    assert!(of(&l, &s1)["unread_count"].as_i64().unwrap() >= 1, "{l:?}");
    assert_eq!(of(&l, &legacy_id)["unread_count"], 0);
    assert!(conversation(&phone, &conv).await["unread_count"].as_i64().unwrap() >= 1);
    // No read receipt for it either: the peer still sees it delivered, not read.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let numbers = message_with(&peer, &owner_id, "and the numbers too").await;
    assert_ne!(numbers["status"], "read", "{numbers}");
    // Newest first; the snippet is the latest message.
    assert_eq!(l[0]["id"], json!(s1));
    assert_eq!(of(&l, &s1)["snippet"], "and the numbers too");
    // Opening it and reading it clears it.
    let opened = call(&phone, "session_open", json!({"conversation_id": conv, "session_id": s1})).await;
    assert_eq!(opened["session"]["id"], json!(s1));
    call(&phone, "mark_read", json!({"conversation_id": conv})).await;
    assert_eq!(of(&list(&phone, &conv, None).await, &s1)["unread_count"], 0);
    assert_eq!(conversation(&phone, &conv).await["unread_count"], 0);
    until("the read receipt once the session is read", || async {
        let m = message_with(&peer, &owner_id, "and the numbers too").await;
        (m["status"] == "read").then_some(m)
    })
    .await;

    // --- search, pin, rename (and the laptop follows) ---------------------------------------------
    let found = list(&phone, &conv, Some("NUMBERS")).await;
    assert_eq!(found.len(), 1);
    assert_eq!((found[0]["id"].clone(), found[0]["snippet"].clone()), (json!(s1), json!("and the numbers too")));
    let found = list(&phone, &conv, Some("quarterly")).await;
    assert_eq!((found.len(), found[0]["snippet"].clone()), (1, Value::Null), "the title matched");
    let found = list(&phone, &conv, Some("hello")).await;
    assert_eq!(found[0]["id"], json!(legacy_id));
    assert!(list(&phone, &conv, Some("nothing like this")).await.is_empty());
    let pinned = call(&phone, "session_pin", json!({"session_id": legacy_id, "pinned": true})).await;
    assert_eq!(pinned["pinned"], true);
    assert_eq!(list(&phone, &conv, None).await[0]["id"], json!(legacy_id), "pinned first");
    let renamed = call(&phone, "session_rename", json!({"session_id": s1, "title": "  Budget Q3 "})).await;
    assert_eq!((renamed["title"].clone(), renamed["title_source"].clone()), (json!("Budget Q3"), json!("user")));
    assert!(dispatch(&phone, "session_rename", json!({"session_id": s1, "title": "   "})).await.is_err());
    until("the rename and the pin on the laptop", || async {
        let l = list(&laptop, &laptop_conv, None).await;
        let ok = l.iter().any(|s| s["id"] == json!(s1) && s["title"] == "Budget Q3" && s["title_source"] == "user")
            && l.first().is_some_and(|s| s["id"] == json!(legacy_id) && s["pinned"] == true);
        ok.then_some(Value::Null)
    })
    .await;
    // The next message carries the new title.
    call(&phone, "send_message", json!({"conversation_id": conv, "text": "renamed it"})).await;
    let at_peer = message_with(&peer, &owner_id, "renamed it").await;
    assert_eq!(at_peer["session_id"], json!(s1));

    // An empty session that stops being current goes away (here and on the laptop).
    let s2 = call(&phone, "session_new", json!({"conversation_id": conv})).await["session"]["id"].as_str().unwrap().to_string();
    conversation_until(&laptop, &peer_id, "the empty session on the laptop", |c| c["session"]["id"] == json!(s2)).await;
    call(&phone, "session_open", json!({"conversation_id": conv, "session_id": s1})).await;
    assert!(list(&phone, &conv, None).await.iter().all(|s| s["id"] != json!(s2)));
    conversation_until(&laptop, &peer_id, "back to the first session on the laptop", |c| c["session"]["id"] == json!(s1)).await;
    assert!(list(&laptop, &laptop_conv, None).await.iter().all(|s| s["id"] != json!(s2)));

    // --- off: one chat again; on: the sessions are back ------------------------------------------
    let off = call(&phone, "sessions_set_enabled", json!({"conversation_id": conv, "enabled": false})).await;
    assert_eq!((off["sessions_enabled"].clone(), off["session"].clone()), (json!(false), Value::Null));
    assert_eq!(messages(&phone, &conv, None).await.len(), 6, "everything, in one list");
    conversation_until(&laptop, &peer_id, "sessions off on the laptop", |c| c["sessions_enabled"] == false).await;
    // Written while off: no session (the peer's last message named ours, nothing to echo).
    let plain = call(&phone, "send_message", json!({"conversation_id": conv, "text": "sessions are off now"})).await;
    assert_eq!(plain["session_id"], Value::Null);
    let at_peer = message_with(&peer, &owner_id, "sessions are off now").await;
    assert_eq!(at_peer["session_id"], Value::Null);
    let on = call(&phone, "sessions_set_enabled", json!({"conversation_id": conv, "enabled": true})).await;
    assert_eq!(on["session"]["id"], json!(s1));
    assert_eq!(on["session"]["title"], "Budget Q3");
    let ids: Vec<Value> = list(&phone, &conv, None).await.iter().map(|s| s["id"].clone()).collect();
    assert_eq!(ids, [json!(legacy_id), json!(s1)]);
    assert_eq!(texts(&messages(&phone, &conv, Some(&legacy_id)).await), ["hello Ana", "hi there"]);
    assert!(texts(&messages(&phone, &conv, Some(&s1)).await).contains(&"sessions are off now".to_string()), "the chat went on in the current session");
    conversation_until(&laptop, &peer_id, "sessions on again on the laptop", |c| c["sessions_enabled"] == true && c["session"]["id"] == json!(s1)).await;

    // Nothing was ever deleted: not at the peer (a current app), not on the owner's devices.
    call(&peer, "send_message", json!({"conversation_id": peer_conv, "text": "still here"})).await;
    message_with(&phone, &peer_id, "still here").await;
    let at_peer = texts(&messages(&peer, &peer_conv, None).await);
    for t in ["hello Ana", "hi there", text, "Sure, first draft tomorrow", "and the numbers too", "renamed it", "sessions are off now"] {
        assert!(at_peer.contains(&t.to_string()), "{t} at the peer: {at_peer:?}");
    }
    message_with(&laptop, &peer_id, "still here").await;
    assert_eq!(messages(&laptop, &laptop_conv, None).await.len(), 8, "every message on the owner's laptop");
    assert_eq!(texts(&messages(&laptop, &laptop_conv, Some(&legacy_id)).await), ["hello Ana", "hi there"]);

    // --- deleting sessions: on the owner's devices only ------------------------------------------------
    let s3 = call(&phone, "session_new", json!({"conversation_id": conv})).await["session"]["id"].as_str().unwrap().to_string();
    call(&phone, "send_message", json!({"conversation_id": conv, "text": "a passing topic"})).await;
    message_with(&peer, &owner_id, "a passing topic").await;
    message_with(&laptop, &peer_id, "a passing topic").await;
    call(&phone, "session_open", json!({"conversation_id": conv, "session_id": s1})).await;
    let after = call(&phone, "session_delete", json!({"session_id": s3})).await;
    assert_eq!(after["session"]["id"], json!(s1), "not the current one: the current one stays");
    assert!(list(&phone, &conv, None).await.iter().all(|s| s["id"] != json!(s3)));
    assert!(messages(&phone, &conv, None).await.iter().all(|m| m["text"] != "a passing topic"));
    until("the deletion on the laptop", || async {
        let gone = messages(&laptop, &laptop_conv, None).await.iter().all(|m| m["text"] != "a passing topic")
            && list(&laptop, &laptop_conv, None).await.iter().all(|s| s["id"] != json!(s3));
        gone.then_some(Value::Null)
    })
    .await;
    assert!(texts(&messages(&peer, &peer_conv, None).await).contains(&"a passing topic".to_string()), "the peer keeps its copy");
    // A late reply naming the deleted session lands in the current one; it does not come back.
    let late = call(&peer, "send_message", json!({"conversation_id": peer_conv, "text": "late reply"})).await;
    assert_eq!(late["session_id"], json!(s3));
    for (core, c) in [(&phone, &conv), (&laptop, &laptop_conv)] {
        let m = message_with(core, &peer_id, "late reply").await;
        assert_eq!(m["session_id"], json!(s1));
        assert!(list(core, c, None).await.iter().all(|s| s["id"] != json!(s3)));
    }
    // The current one: the most recently updated one with messages takes its place.
    let after = call(&phone, "session_delete", json!({"session_id": s1})).await;
    assert_eq!(after["session"]["id"], json!(legacy_id));
    assert_eq!(after["sessions_enabled"], true);
    // The last one: a new empty session.
    let after = call(&phone, "session_delete", json!({"session_id": legacy_id})).await;
    let fresh = after["session"].clone();
    assert!(fresh["id"] != json!(legacy_id) && fresh["message_count"] == 0 && fresh["legacy"] == false && fresh["title"] == "");
    assert_eq!(list(&phone, &conv, None).await.len(), 1);
    assert!(messages(&phone, &conv, None).await.iter().all(|m| m["kind"] == "system"), "every message of the owner's went");
    until("everything deleted on the laptop", || async {
        let c = conversation(&laptop, &laptop_conv).await;
        let done = c["session"]["id"] == fresh["id"] && messages(&laptop, &laptop_conv, None).await.iter().all(|m| m["kind"] == "system");
        done.then_some(Value::Null)
    })
    .await;
    // And they stay gone, once the devices have exchanged their backups (which hold the messages
    // until the deletion is uploaded).
    tokio::time::sleep(Duration::from_secs(4)).await;
    for (core, c) in [(&phone, &conv), (&laptop, &laptop_conv)] {
        let left = messages(core, c, None).await;
        assert!(left.iter().all(|m| m["kind"] == "system"), "deleted messages came back: {:?}", texts(&left));
        assert_eq!(list(core, c, None).await.len(), 1);
    }
    let at_peer = texts(&messages(&peer, &peer_conv, None).await);
    for t in ["hello Ana", "hi there", "a passing topic", "late reply", "still here"] {
        assert!(at_peer.contains(&t.to_string()), "{t} at the peer: {at_peer:?}");
    }

    // --- only direct conversations with ordinary accounts -------------------------------------------
    let group = call(&phone, "create_group", json!({"name": "Team", "description": null, "member_account_ids": [peer_id], "avatar_path": null})).await;
    assert!(dispatch(&phone, "sessions_set_enabled", json!({"conversation_id": group["id"], "enabled": true})).await.is_err(), "no sessions in groups");
    assert!(dispatch(&phone, "sessions_list", json!({"conversation_id": group["id"]})).await.is_err());
    let username = format!("s{}_bot", &owner_id[..8]);
    let bot = call(&phone, "bot_create", json!({"username": username, "name": "Helper"})).await;
    let bot_conv = call(&phone, "bot_open", json!({"bot_id": bot["bot"]["id"]})).await;
    assert!(bot_conv["bot"].is_object());
    assert!(dispatch(&phone, "sessions_set_enabled", json!({"conversation_id": bot_conv["id"], "enabled": true})).await.is_err(), "no sessions with bots");

    for core in [phone, laptop, peer] {
        core.shutdown().await;
    }
}
