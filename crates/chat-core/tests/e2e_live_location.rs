//! Live locations (engine/live_location.rs) and map tiles through the server (engine/maps.rs)
//! against a real server.
//!
//! `scripts/test-e2e.sh --test e2e_live_location`
//!
//! * Ana (two devices) shares her position live in a group with Bob and Cris (two devices):
//!   every device sees it move; an older position delivered late, and a "position" from Bob,
//!   change nothing; Ana's other device shows it, cannot send positions for it, and stops it;
//!   the position is gone everywhere and positions sent after the stop are ignored. A device
//!   Cris links while it runs gets the live location without any position.
//! * Map tiles come through the server (a local stand-in for the tile upstream).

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

const PASSWORD: &str = "Live-location-test-password-1";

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

async fn link(dir: &Path, number: &str, name: &str) -> Core {
    let core = device(dir);
    dispatch(&core, "login", json!({"server_url": server(), "number": number, "password": PASSWORD, "device_name": name})).await.unwrap();
    core
}

/// The conversation of group `gid` on this device, once it is there (accepted).
async fn group_conv(core: &Core, gid: &str) -> String {
    for _ in 0..200 {
        let all = dispatch(core, "list_conversations", Value::Null).await.unwrap();
        if let Some(c) = all.as_array().unwrap().iter().find(|c| c["group_id"] == json!(gid)) {
            let id = c["id"].as_str().unwrap().to_string();
            if c["accepted"] != json!(true) {
                dispatch(core, "accept_conversation", json!({"conversation_id": id})).await.unwrap();
            }
            return id;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("group {gid} never arrived");
}

async fn messages(core: &Core, conv: &str) -> Vec<Value> {
    dispatch(core, "get_messages", json!({"conversation_id": conv, "limit": 200})).await.unwrap().as_array().unwrap().clone()
}

/// Waits until a message of the conversation satisfies `check`; returns it.
async fn wait_message(core: &Core, conv: &str, what: &str, check: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..200 {
        if let Some(m) = messages(core, conv).await.into_iter().find(|m| check(m)) {
            return m;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let all = messages(core, conv).await;
    panic!("timed out waiting for {what}: {}", serde_json::to_string_pretty(&all).unwrap());
}

async fn send_text(core: &Core, conv: &str, text: &str) -> Value {
    dispatch(core, "send_message", json!({"conversation_id": conv, "text": text})).await.unwrap()
}

/// As if 20 s had passed since the last position sent: past the throttle's interval
/// (`MIN_INTERVAL_MS`), well before its keepalive.
async fn unthrottle(core: &Core) {
    core.run(|i| async move { Ok(i.db.borrow().conn.execute("UPDATE live_locations SET sent_local_at = sent_local_at - 20000", []).unwrap()) })
        .await
        .unwrap();
}

fn lat_of(m: &Value) -> Option<f64> {
    m["location"]["lat"].as_f64()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_location_in_a_group() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let (ana, _ana_id, ana_number) = account(&base.path().join("ana"), "Ana").await;
    let ana2 = link(&base.path().join("ana2"), &ana_number, "ana tablet").await;
    let (bob, bob_id, _) = account(&base.path().join("bob"), "Bob").await;
    let (cris, cris_id, cris_number) = account(&base.path().join("cris"), "Cris").await;
    let laptop = link(&base.path().join("laptop"), &cris_number, "laptop").await;

    let g = dispatch(&ana, "create_group", json!({"name": "Hike", "description": null, "member_account_ids": [bob_id, cris_id], "avatar_path": null}))
        .await
        .unwrap();
    let gid = g["group_id"].as_str().unwrap().to_string();
    let a_conv = g["id"].as_str().unwrap().to_string();
    let a2_conv = group_conv(&ana2, &gid).await;
    let b_conv = group_conv(&bob, &gid).await;
    let c_conv = group_conv(&cris, &gid).await;
    let l_conv = group_conv(&laptop, &gid).await;
    for (core, conv, text) in [(&bob, &b_conv, "bob here"), (&cris, &c_conv, "cris here")] {
        send_text(core, conv, text).await;
    }
    for (core, conv) in [(&ana, &a_conv), (&ana2, &a2_conv), (&laptop, &l_conv), (&cris, &c_conv)] {
        wait_message(core, conv, "hello", |m| m["text"] == "bob here").await;
    }
    wait_message(&bob, &b_conv, "hello", |m| m["text"] == "cris here").await;

    // --- Ana starts sharing for an hour -------------------------------------------------------
    let bad = dispatch(&ana, "live_location_start", json!({"conversation_id": a_conv, "lat": 44.43, "lng": 26.10, "duration_secs": 7200})).await;
    assert!(bad.is_err(), "15 min, 1 h or 8 h only");
    let started = dispatch(&ana, "live_location_start", json!({"conversation_id": a_conv, "lat": 44.43, "lng": 26.10, "accuracy": 12.0, "duration_secs": 3600}))
        .await
        .unwrap();
    let lid = started["id"].as_str().unwrap().to_string();
    assert_eq!(started["kind"], "location");
    assert_eq!(started["text"], Value::Null, "the note is for older apps only");
    assert_eq!(started["live_location"]["active"], true);
    assert_eq!(started["live_location"]["this_device"], true);
    let is_live = |m: &Value| m["id"] == json!(lid) && m["live_location"]["active"] == true;
    for (core, conv) in [(&ana2, &a2_conv), (&bob, &b_conv), (&cris, &c_conv), (&laptop, &l_conv)] {
        let m = wait_message(core, conv, "the live location", |m| is_live(m) && lat_of(m) == Some(44.43)).await;
        assert_eq!(m["live_location"]["this_device"], false);
        assert_eq!(m["text"], Value::Null);
    }
    let mine = dispatch(&ana, "live_locations_active", Value::Null).await.unwrap();
    assert_eq!((mine.as_array().unwrap().len(), mine[0]["this_device"].clone()), (1, json!(true)));
    let other = dispatch(&ana2, "live_locations_active", Value::Null).await.unwrap();
    assert_eq!((other.as_array().unwrap().len(), other[0]["this_device"].clone()), (1, json!(false)), "shown on Ana's other device, sent from the first");
    assert!(dispatch(&bob, "live_locations_active", Value::Null).await.unwrap().as_array().unwrap().is_empty());

    // --- positions: throttled, then sent; everyone sees it move --------------------------------
    let throttled = dispatch(&ana, "live_location_update", json!({"message_id": lid, "lat": 44.44, "lng": 26.11})).await.unwrap();
    assert_eq!(throttled, json!(false), "too soon after the start");
    unthrottle(&ana).await;
    let sent = dispatch(&ana, "live_location_update", json!({"message_id": lid, "lat": 44.44, "lng": 26.11, "accuracy": 8.0})).await.unwrap();
    assert_eq!(sent, json!(true));
    unthrottle(&ana).await;
    let near = dispatch(&ana, "live_location_update", json!({"message_id": lid, "lat": 44.44001, "lng": 26.11})).await.unwrap();
    assert_eq!(near, json!(false), "a metre away: not worth a message");
    for (core, conv) in [(&ana2, &a2_conv), (&bob, &b_conv), (&cris, &c_conv), (&laptop, &l_conv)] {
        let m = wait_message(core, conv, "the new position", |m| is_live(m) && lat_of(m) == Some(44.44)).await;
        assert_eq!(m["live_location"]["accuracy"], 8.0);
    }
    let from_other_device = dispatch(&ana2, "live_location_update", json!({"message_id": lid, "lat": 1.0, "lng": 1.0})).await;
    assert!(from_other_device.is_err(), "only the device that started it sends positions");
    // Updates are not messages.
    let count = messages(&bob, &b_conv).await.into_iter().filter(|m| m["system"].is_null()).count();
    assert_eq!(count, 3, "two greetings and the live location");

    // --- an older position delivered late, and a position from Bob: ignored -------------------
    let started_at = started["sent_at"].as_i64().unwrap();
    let late = json!({"id": uuid::Uuid::new_v4().to_string(), "sent_at": started_at + 1,
        "live_update": {"target_id": lid, "lat": 10.0, "lng": 10.0}});
    let g2 = gid.clone();
    ana.run(move |i| async move { i.insecure_send_group_raw(&g2, late).await }).await.unwrap();
    let forged = json!({"id": uuid::Uuid::new_v4().to_string(), "sent_at": chat_core::util::now_ms(),
        "live_update": {"target_id": lid, "lat": 20.0, "lng": 20.0}});
    let g2 = gid.clone();
    bob.run(move |i| async move { i.insecure_send_group_raw(&g2, forged).await }).await.unwrap();
    // A marker after both: by then they were handled.
    send_text(&ana, &a_conv, "marker 1").await;
    for (core, conv) in [(&cris, &c_conv), (&laptop, &l_conv), (&ana2, &a2_conv)] {
        wait_message(core, conv, "marker 1", |m| m["text"] == "marker 1").await;
        let m = wait_message(core, conv, "the live location", |m| m["id"] == json!(lid)).await;
        assert_eq!(lat_of(&m), Some(44.44), "neither the late nor the forged position");
    }

    // --- a device Cris links now: the live location, without its position ----------------------
    send_text(&cris, &c_conv, "before the tablet").await;
    let tablet = link(&base.path().join("tablet"), &cris_number, "tablet").await;
    let t_conv = group_conv(&tablet, &gid).await;
    wait_message(&tablet, &t_conv, "the history", |m| m["text"] == "before the tablet").await;
    let on_tablet = messages(&tablet, &t_conv).await.into_iter().find(|m| m["id"] == json!(lid));
    if let Some(m) = &on_tablet {
        assert_eq!(m["location"], Value::Null, "no position from the backup: {m}");
        assert!(m["live_location"].is_object());
    }
    let stored: i64 = tablet
        .run(|i| async move { Ok(i.db.borrow().conn.query_row("SELECT COUNT(*) FROM messages WHERE location_json LIKE '%44.4%'", [], |r| r.get(0)).unwrap()) })
        .await
        .unwrap();
    assert_eq!(stored, 0, "no position of Ana's on the new device");

    // --- stopped from Ana's other device: the position goes everywhere -------------------------
    let not_hers = dispatch(&bob, "live_location_stop", json!({"message_id": lid})).await;
    assert!(not_hers.is_err(), "only the sharer stops it");
    let stopped = dispatch(&ana2, "live_location_stop", json!({"message_id": lid, "keep_last": false})).await.unwrap();
    assert_eq!((stopped["live_location"]["active"].clone(), stopped["location"].clone()), (json!(false), Value::Null));
    let ended = |m: &Value| m["id"] == json!(lid) && m["live_location"]["active"] == false && m["location"].is_null();
    for (core, conv) in [(&ana, &a_conv), (&bob, &b_conv), (&cris, &c_conv), (&laptop, &l_conv)] {
        wait_message(core, conv, "the end", ended).await;
    }
    assert!(dispatch(&ana, "live_locations_active", Value::Null).await.unwrap().as_array().unwrap().is_empty(), "the phone stops sending");
    unthrottle(&ana).await;
    let after = dispatch(&ana, "live_location_update", json!({"message_id": lid, "lat": 44.5, "lng": 26.2})).await;
    assert!(after.is_err(), "no position after the end");
    // A position sent after the stop anyway (a modified or late app): ignored everywhere.
    let late = json!({"id": uuid::Uuid::new_v4().to_string(), "sent_at": chat_core::util::now_ms(),
        "live_update": {"target_id": lid, "lat": 30.0, "lng": 30.0}});
    let g2 = gid.clone();
    ana.run(move |i| async move { i.insecure_send_group_raw(&g2, late).await }).await.unwrap();
    send_text(&ana, &a_conv, "marker 2").await;
    for (core, conv) in [(&bob, &b_conv), (&cris, &c_conv), (&laptop, &l_conv), (&ana2, &a2_conv)] {
        wait_message(core, conv, "marker 2", |m| m["text"] == "marker 2").await;
        let m = wait_message(core, conv, "the live location", |m| m["id"] == json!(lid)).await;
        assert!(ended(&m), "still ended, without a position: {m}");
    }

    // --- a second one, stopped leaving the last position --------------------------------------
    let second = dispatch(&ana, "live_location_start", json!({"conversation_id": a_conv, "lat": 45.0, "lng": 25.0, "duration_secs": 900})).await.unwrap();
    let sid = second["id"].as_str().unwrap().to_string();
    wait_message(&bob, &b_conv, "the second one", |m| m["id"] == json!(sid) && m["live_location"]["active"] == true).await;
    dispatch(&ana, "live_location_stop", json!({"message_id": sid, "keep_last": true})).await.unwrap();
    let kept = wait_message(&bob, &b_conv, "the kept position", |m| m["id"] == json!(sid) && m["live_location"]["active"] == false).await;
    assert_eq!((lat_of(&kept), kept["live_location"]["kept"].clone()), (Some(45.0), json!(true)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn map_tiles_through_the_server() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (ana, _, _) = account(&base.path().join("ana"), "Ana").await;
    let info = dispatch(&ana, "map_info", Value::Null).await.unwrap();
    assert_eq!(info["available"], true, "scripts/test-e2e.sh gives the server a tile upstream: {info}");
    assert!(info["attribution"].as_str().unwrap().contains("OpenStreetMap"));
    let tile = dispatch(&ana, "map_tile", json!({"z": 0, "x": 0, "y": 0})).await.unwrap();
    let bytes = chat_core::crypto::unb64(tile.as_str().unwrap()).unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "a PNG");
    assert!(dispatch(&ana, "map_tile", json!({"z": 1, "x": 2, "y": 0})).await.is_err(), "no such tile");
    assert!(dispatch(&ana, "map_tile", json!({"z": 1, "x": 1, "y": 1})).await.is_err(), "the upstream has none");
}
