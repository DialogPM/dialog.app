//! Direct file transfers (engine/file_transfers.rs) against a real server: the offer, the
//! answers and the connection signals travel end-to-end encrypted between the two accounts,
//! and each side keeps one entry in the conversation. The bytes themselves never touch the
//! core or the server (the apps move them over their own connection), so they are not here.
//!
//! `scripts/test-e2e.sh --test e2e_file_transfers`
//!
//! * Ana offers Bob (phone and laptop) two files: one entry on each device, with names made
//!   safe to save under. Offers are for accepted one-to-one chats only.
//! * The laptop accepts: from then on only the laptop speaks for the transfer; the phone's
//!   answer is ignored. Connection signals are delivered only when they describe a lone data
//!   channel, and relay candidates are dropped on the way out and on the way in.
//! * While "calls only through the relay" is on, nothing direct is offered, accepted or set up.
//! * The offer carries the transfer's key: both sides hold the same one, it never shows in the
//!   conversation's entry, and it is gone when the transfer is over. What the app asks to be kept
//!   for a restart comes back with the open transfers, and only those.
//! * After a connection dropped the receiver asks for a new one (`file_resume`), which is only
//!   delivered to a sender that is connected.
//! * Done, declined and cancelled are final; an accept of an offer that was taken back is
//!   answered with a cancel.
//! * Nothing about a transfer is stored on the server once it is delivered.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::crypto::b64;
use chat_core::rpc::dispatch;
use chat_core::{Core, CoreConfig, EventSink};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Default)]
struct Events(Mutex<Vec<Value>>);

impl EventSink for Events {
    fn emit(&self, event: &str, payload: Value) {
        if event == "file_transfer_signal" {
            self.0.lock().unwrap().push(payload);
        }
    }
}

struct Device {
    core: Core,
    events: Arc<Events>,
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

const PASSWORD: &str = "Transfer-test-password-1";
/// What a browser offers for one data channel.
const DATA_SDP: &str = "v=0\r\no=- 7127882444413948398 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\na=group:BUNDLE 0\r\na=extmap-allow-mixed\r\na=msid-semantic: WMS\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\nc=IN IP4 0.0.0.0\r\na=ice-ufrag:Za2X\r\na=ice-pwd:9muF3cIhtTMZpCTYVJqxU/z1\r\na=ice-options:trickle\r\na=fingerprint:sha-256 2C:7B:72:8D:93:16:F1:C1:85:E5:D1:3F:C6:74:A6:DC:C6:C5:69:DF:0A:A2:E5:8D:4A:80:50:07:A1:B5:1F:A9\r\na=setup:actpass\r\na=mid:0\r\na=sctp-port:5000\r\na=max-message-size:262144\r\n";
const HOST: &str = "candidate:1 1 udp 2122260223 192.168.1.20 50000 typ host generation 0";
const RELAY: &str = "candidate:3 1 udp 41885439 198.51.100.9 3478 typ relay raddr 203.0.113.7 rport 51234";

fn device(dir: &Path) -> Device {
    std::fs::create_dir_all(dir).unwrap();
    let events = Arc::new(Events::default());
    let core = Core::start(CoreConfig { data_dir: dir.to_path_buf(), db_key: [7u8; 32], default_server_url: server(), platform: "cli".into(), events: events.clone() }).unwrap();
    Device { core, events }
}

/// A new account; returns (device, account id, number, device id).
async fn account(dir: &Path, name: &str) -> (Device, String, String, u64) {
    let d = device(dir);
    let r = dispatch(&d.core, "register", json!({"server_url": server(), "password": PASSWORD, "device_name": "first"})).await.unwrap();
    dispatch(&d.core, "confirm_mnemonic_saved", Value::Null).await.unwrap();
    dispatch(&d.core, "set_profile", json!({"name": name})).await.unwrap();
    let a = &r["account"];
    (d, a["account_id"].as_str().unwrap().to_string(), a["number"].as_str().unwrap().to_string(), a["device_id"].as_u64().unwrap())
}

async fn direct(core: &Core, peer: &str) -> String {
    let c = dispatch(core, "open_direct_conversation", json!({"account_id": peer})).await.unwrap();
    let id = c["id"].as_str().unwrap().to_string();
    if c["accepted"] != json!(true) {
        dispatch(core, "accept_conversation", json!({"conversation_id": id})).await.unwrap();
    }
    id
}

async fn messages(core: &Core, conv: &str) -> Vec<Value> {
    dispatch(core, "get_messages", json!({"conversation_id": conv, "limit": 200})).await.unwrap().as_array().unwrap().clone()
}

async fn wait_message(core: &Core, conv: &str, what: &str, check: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..200 {
        if let Some(m) = messages(core, conv).await.into_iter().find(|m| check(m)) {
            return m;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}: {}", serde_json::to_string_pretty(&messages(core, conv).await).unwrap());
}

/// The transfer's entry in a conversation, if it is there.
async fn entry(core: &Core, conv: &str, transfer: &str) -> Option<Value> {
    let id = format!("sys-ft-{transfer}");
    let m = messages(core, conv).await.into_iter().find(|m| m["id"] == json!(id))?;
    assert_eq!(m["kind"], "system");
    assert_eq!(m["system"]["type"], "file_transfer");
    Some(serde_json::from_str(m["system"]["value"].as_str().unwrap()).unwrap())
}

async fn wait_status(core: &Core, conv: &str, transfer: &str, status: &str) -> Value {
    for _ in 0..200 {
        if let Some(e) = entry(core, conv, transfer).await.filter(|e| e["status"] == status) {
            return e;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {status}: {:?}", entry(core, conv, transfer).await);
}

/// Waits for a signal of `kind` about `transfer` and takes it out of the device's list.
async fn wait_signal(d: &Device, transfer: &str, kind: &str) -> Value {
    for _ in 0..200 {
        let mut all = d.events.0.lock().unwrap();
        if let Some(at) = all.iter().position(|e| e["transfer_id"] == transfer && e["kind"] == kind) {
            return all.remove(at);
        }
        drop(all);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {kind}: {:?}", d.events.0.lock().unwrap());
}

/// Lets what is on its way arrive, then says whether a signal of `kind` came.
async fn no_signal(d: &Device, transfer: &str, kind: &str) {
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let all = d.events.0.lock().unwrap();
    assert!(!all.iter().any(|e| e["transfer_id"] == transfer && e["kind"] == kind), "{kind} was delivered: {all:?}");
}

/// The totals of direct transfers as the admin sees them (a signed request, docs/ADMIN-API.md).
async fn totals() -> Value {
    let path = "/v1/admin/transfers?days=2";
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis().to_string();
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
    assert_eq!(r.status().as_u16(), 200);
    serde_json::from_str(&r.text().await.unwrap()).unwrap()
}

/// (offered, accepted, done, declined, cancelled, failed) of the totals.
fn counts(v: &Value) -> [i64; 6] {
    ["offered", "accepted", "done", "declined", "cancelled", "failed"].map(|k| v[k].as_i64().unwrap())
}

/// Waits until the totals moved by `by` from `before` (reports are sent in the background).
async fn wait_totals(before: &Value, by: [i64; 6], what: &str) -> Value {
    let want: Vec<i64> = counts(before).iter().zip(by).map(|(a, b)| a + b).collect();
    let mut last = Value::Null;
    for _ in 0..100 {
        last = totals().await;
        if counts(&last).to_vec() == want {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{what}: wanted {want:?}, the totals are {:?}", counts(&last));
}

async fn offer(core: &Core, conv: &str, files: Value) -> Result<String, String> {
    dispatch(core, "file_transfer_offer", json!({"conversation_id": conv, "files": files}))
        .await
        .map(|r| r["transfer_id"].as_str().unwrap().to_string())
        .map_err(|e| e.message)
}

async fn signal(core: &Core, to: &str, transfer: &str, kind: &str, data: Value, device: u64) -> Result<(), String> {
    dispatch(core, "file_transfer_signal", json!({"account_id": to, "transfer_id": transfer, "kind": kind, "data": data, "target_device": device}))
        .await
        .map(|_| ())
        .map_err(|e| e.message)
}

async fn status(core: &Core, transfer: &str, status: &str, device: Option<u64>) {
    dispatch(core, "file_transfer_status", json!({"transfer_id": transfer, "status": status, "device": device})).await.unwrap();
}

/// The transfer's key on this device, if it has one.
async fn key(core: &Core, transfer: &str) -> Option<String> {
    dispatch(core, "file_transfer_key", json!({"transfer_id": transfer})).await.ok().map(|r| r["key"].as_str().unwrap().to_string())
}

async fn keep(core: &Core, transfer: &str, local: Option<&str>) -> Result<(), String> {
    dispatch(core, "file_transfer_local_set", json!({"transfer_id": transfer, "local": local})).await.map(|_| ()).map_err(|e| e.message)
}

async fn resumable(core: &Core) -> Vec<Value> {
    dispatch(core, "file_transfers_resumable", Value::Null).await.unwrap().as_array().unwrap().clone()
}

async fn relay_only(core: &Core, on: bool) {
    dispatch(core, "set_call_settings", json!({"relay_only": on})).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_file_transfers() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let (ana, ana_id, _, ana_dev) = account(&base.path().join("ana"), "Ana").await;
    let (phone, bob_id, bob_number, phone_dev) = account(&base.path().join("phone"), "Bob").await;
    let laptop = device(&base.path().join("laptop"));
    let l = dispatch(&laptop.core, "login", json!({"server_url": server(), "number": bob_number, "password": PASSWORD, "device_name": "laptop"})).await.unwrap();
    let laptop_dev = l["device_id"].as_u64().unwrap();
    assert_ne!(laptop_dev, phone_dev);
    let (eve, eve_id, _, _) = account(&base.path().join("eve"), "Eve").await;

    let a_conv = direct(&ana.core, &bob_id).await;
    dispatch(&ana.core, "send_message", json!({"conversation_id": a_conv, "text": "hello bob"})).await.unwrap();
    let p_conv = direct(&phone.core, &ana_id).await;
    let l_conv = direct(&laptop.core, &ana_id).await;
    for (d, conv) in [(&phone, &p_conv), (&laptop, &l_conv)] {
        wait_message(&d.core, conv, "hello", |m| m["text"] == "hello bob").await;
    }

    // --- the offer -------------------------------------------------------------------------------
    assert!(offer(&ana.core, &a_conv, json!([])).await.is_err(), "an offer has files");
    assert!(offer(&ana.core, &a_conv, json!([{"name": "a", "size": -1}])).await.is_err(), "sizes are whole");
    let many: Vec<Value> = (0..201).map(|k| json!({"name": format!("f{k}"), "size": 1})).collect();
    assert!(offer(&ana.core, &a_conv, json!(many)).await.is_err(), "at most 200 files");
    let group = dispatch(&ana.core, "create_group", json!({"name": "Trio", "description": null, "member_account_ids": [bob_id, eve_id], "avatar_path": null})).await.unwrap();
    assert!(offer(&ana.core, group["id"].as_str().unwrap(), json!([{"name": "a", "size": 1}])).await.is_err(), "not in a group");

    let hundred_gb: u64 = 100 * 1024 * 1024 * 1024;
    let t1 = offer(&ana.core, &a_conv, json!([{"name": "../../etc/film.mkv", "size": hundred_gb}, {"name": "notes.txt", "size": 0}])).await.unwrap();
    let mine = entry(&ana.core, &a_conv, &t1).await.expect("the sender's entry");
    assert_eq!(mine["status"], "offered");
    assert_eq!(mine["from_me"], true);
    assert!(mine["device"].is_null());
    assert_eq!(mine["files"], json!([{"name": "film.mkv", "size": hundred_gb}, {"name": "notes.txt", "size": 0}]), "names are made safe");
    // The key: 32 random bytes, the same on both sides, and nowhere in the conversation.
    let k1 = key(&ana.core, &t1).await.expect("the sender has the key");
    assert_eq!(chat_core::transfer_crypto::parse_key(&k1).map(|k| k.len()), Some(32));
    assert!(!serde_json::to_string(&messages(&ana.core, &a_conv).await).unwrap().contains(&k1));
    assert!(key(&ana.core, "0b0e7a52-3c41-4a37-9c55-1d2f3a4b5c6d").await.is_none());
    // Nothing to pick up until the app says how.
    assert!(resumable(&ana.core).await.is_empty());
    keep(&ana.core, &t1, Some(r#"{"sources":["/home/ana/film.mkv"]}"#)).await.unwrap();
    let open = resumable(&ana.core).await;
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0]["conversation_id"], json!(a_conv));
    assert_eq!(open[0]["account_id"], json!(bob_id));
    assert_eq!(open[0]["entry"]["id"], json!(t1));
    assert_eq!(open[0]["entry"]["status"], "offered");
    assert_eq!(open[0]["local"], r#"{"sources":["/home/ana/film.mkv"]}"#);
    assert!(keep(&ana.core, "0b0e7a52-3c41-4a37-9c55-1d2f3a4b5c6d", Some("x")).await.is_err(), "only for a transfer of this device");
    for (d, conv) in [(&phone, &p_conv), (&laptop, &l_conv)] {
        let ev = wait_signal(d, &t1, "file_offer").await;
        assert!(ev["data"].is_null(), "the key is not handed to the app with the event: {ev}");
        assert_eq!(key(&d.core, &t1).await.as_deref(), Some(k1.as_str()));
        assert!(!serde_json::to_string(&messages(&d.core, conv).await).unwrap().contains(&k1));
        assert_eq!(ev["account_id"], json!(ana_id));
        assert_eq!(ev["device_id"], json!(ana_dev));
        assert_eq!(ev["conversation_id"], json!(conv));
        let theirs = entry(&d.core, conv, &t1).await.expect("the receiver's entry");
        assert_eq!(theirs["status"], "offered");
        assert_eq!(theirs["from_me"], false);
        assert_eq!(theirs["device"], json!(ana_dev));
        assert_eq!(theirs["files"], mine["files"]);
    }
    // The chat list shows the entry like any other.
    let c = dispatch(&phone.core, "get_conversation", json!({"conversation_id": p_conv})).await.unwrap();
    assert_eq!(c["last_message"]["system"]["type"], "file_transfer", "{c}");

    // --- only an accepted conversation takes offers ----------------------------------------------
    let e_conv = direct(&eve.core, &ana_id).await;
    let stranger = offer(&eve.core, &e_conv, json!([{"name": "surprise.exe", "size": 5}])).await.unwrap();
    // Ana has not accepted Eve: no entry and no signal for her app. (The request itself shows.)
    dispatch(&eve.core, "send_message", json!({"conversation_id": e_conv, "text": "hi, it's eve"})).await.unwrap();
    let mut ana_eve = None;
    for _ in 0..200 {
        let list = dispatch(&ana.core, "list_conversations", Value::Null).await.unwrap();
        ana_eve = list.as_array().unwrap().iter().find(|c| c["peer_account_id"] == json!(eve_id)).map(|c| c["id"].as_str().unwrap().to_string());
        if ana_eve.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ana_eve = ana_eve.expect("eve's request reaches ana");
    wait_message(&ana.core, &ana_eve, "eve's text", |m| m["text"] == "hi, it's eve").await;
    assert!(entry(&ana.core, &ana_eve, &stranger).await.is_none(), "a stranger's offer is not shown");
    assert!(!ana.events.0.lock().unwrap().iter().any(|e| e["transfer_id"] == json!(stranger)));

    // --- the answer: one device of the receiver takes the transfer -------------------------------
    assert!(signal(&laptop.core, &ana_id, &t1, "file_offer", Value::Null, ana_dev).await.is_err(), "offers are not sent as signals");
    assert!(signal(&laptop.core, &ana_id, &t1, "call_offer", Value::Null, ana_dev).await.is_err(), "only transfer signals");
    signal(&laptop.core, &ana_id, &t1, "file_accept", Value::Null, ana_dev).await.unwrap();
    status(&laptop.core, &t1, "active", Some(ana_dev)).await;
    let ev = wait_signal(&ana, &t1, "file_accept").await;
    assert_eq!(ev["account_id"], json!(bob_id));
    assert_eq!(ev["device_id"], json!(laptop_dev));
    status(&ana.core, &t1, "active", Some(laptop_dev)).await;
    assert_eq!(wait_status(&ana.core, &a_conv, &t1, "active").await["device"], json!(laptop_dev));
    // The phone is no longer part of it: its answer changes nothing for Ana.
    signal(&phone.core, &ana_id, &t1, "file_decline", Value::Null, ana_dev).await.unwrap();
    no_signal(&ana, &t1, "file_decline").await;
    assert_eq!(entry(&ana.core, &a_conv, &t1).await.unwrap()["status"], "active");

    // --- asking again for a connection -----------------------------------------------------------
    keep(&laptop.core, &t1, Some(r#"{"folder":"/home/bob/Downloads"}"#)).await.unwrap();
    assert_eq!(resumable(&laptop.core).await.len(), 1);
    assert!(resumable(&phone.core).await.is_empty(), "the phone kept nothing");
    signal(&laptop.core, &ana_id, &t1, "file_resume", Value::Null, ana_dev).await.unwrap();
    assert_eq!(wait_signal(&ana, &t1, "file_resume").await["device_id"], json!(laptop_dev));
    // Not from the device that did not take the transfer, and not from the sender.
    signal(&phone.core, &ana_id, &t1, "file_resume", Value::Null, ana_dev).await.unwrap();
    signal(&ana.core, &bob_id, &t1, "file_resume", Value::Null, laptop_dev).await.unwrap();
    no_signal(&ana, &t1, "file_resume").await;
    assert!(!laptop.events.0.lock().unwrap().iter().any(|e| e["kind"] == "file_resume"));

    // --- connection signals ----------------------------------------------------------------------
    let audio = DATA_SDP.replace("m=application 9 UDP/DTLS/SCTP webrtc-datachannel", "m=audio 9 UDP/TLS/RTP/SAVPF 111");
    assert!(signal(&ana.core, &bob_id, &t1, "file_sdp", json!({"type": "offer", "sdp": audio}), laptop_dev).await.is_err(), "only a data channel");
    assert!(signal(&ana.core, &bob_id, &t1, "file_sdp", json!({"type": "pranswer", "sdp": DATA_SDP}), laptop_dev).await.is_err());
    signal(&ana.core, &bob_id, &t1, "file_sdp", json!({"type": "offer", "sdp": DATA_SDP}), laptop_dev).await.unwrap();
    let ev = wait_signal(&laptop, &t1, "file_sdp").await;
    assert_eq!(ev["data"], json!({"type": "offer", "sdp": DATA_SDP}));
    assert_eq!(ev["device_id"], json!(ana_dev));
    // It was for the laptop alone.
    assert!(!phone.events.0.lock().unwrap().iter().any(|e| e["kind"] == "file_sdp"));
    signal(&laptop.core, &ana_id, &t1, "file_sdp", json!({"type": "answer", "sdp": DATA_SDP.replace("actpass", "active")}), ana_dev).await.unwrap();
    wait_signal(&ana, &t1, "file_sdp").await;
    // Relay candidates never leave; a signal with nothing else is not sent at all.
    let cand = |line: &str| json!({"candidate": line, "sdpMid": "0", "sdpMLineIndex": 0});
    signal(&ana.core, &bob_id, &t1, "file_ice", json!({"candidates": [cand(RELAY)]}), laptop_dev).await.unwrap();
    signal(&ana.core, &bob_id, &t1, "file_ice", json!({"candidates": [cand(HOST), cand(RELAY)]}), laptop_dev).await.unwrap();
    let ev = wait_signal(&laptop, &t1, "file_ice").await;
    let got = ev["data"]["candidates"].as_array().unwrap();
    assert_eq!(got.len(), 1, "{ev}");
    assert_eq!(got[0]["candidate"], HOST);
    no_signal(&laptop, &t1, "file_ice").await;

    // --- calls only through the relay: nothing direct --------------------------------------------
    relay_only(&laptop.core, true).await;
    let refused = signal(&laptop.core, &ana_id, &t1, "file_sdp", json!({"type": "answer", "sdp": DATA_SDP}), ana_dev).await.unwrap_err();
    assert!(refused.starts_with("relay_only"), "{refused}");
    assert!(signal(&laptop.core, &ana_id, &t1, "file_accept", Value::Null, ana_dev).await.unwrap_err().starts_with("relay_only"));
    assert!(offer(&laptop.core, &l_conv, json!([{"name": "a", "size": 1}])).await.unwrap_err().starts_with("relay_only"));
    // What arrives is not handed to the app either.
    signal(&ana.core, &bob_id, &t1, "file_sdp", json!({"type": "offer", "sdp": DATA_SDP}), laptop_dev).await.unwrap();
    signal(&ana.core, &bob_id, &t1, "file_ice", json!({"candidates": [cand(HOST)]}), laptop_dev).await.unwrap();
    no_signal(&laptop, &t1, "file_sdp").await;
    assert!(!laptop.events.0.lock().unwrap().iter().any(|e| e["kind"] == "file_ice"));
    // With the user's yes for this transfer it goes direct; the setting stays on.
    dispatch(&laptop.core, "file_transfer_signal", json!({"account_id": ana_id, "transfer_id": t1, "kind": "file_accept", "target_device": ana_dev, "direct_ok": true}))
        .await
        .unwrap();
    signal(&laptop.core, &ana_id, &t1, "file_sdp", json!({"type": "answer", "sdp": DATA_SDP.replace("actpass", "active")}), ana_dev).await.unwrap();
    signal(&laptop.core, &ana_id, &t1, "file_resume", Value::Null, ana_dev).await.unwrap();
    signal(&ana.core, &bob_id, &t1, "file_sdp", json!({"type": "offer", "sdp": DATA_SDP}), laptop_dev).await.unwrap();
    wait_signal(&laptop, &t1, "file_sdp").await;
    // The yes was for that transfer: another one still asks, and can be sent with a yes of its own.
    assert!(offer(&laptop.core, &l_conv, json!([{"name": "a", "size": 1}])).await.unwrap_err().starts_with("relay_only"));
    dispatch(&laptop.core, "file_transfer_offer", json!({"conversation_id": l_conv, "files": [{"name": "a", "size": 1}], "direct_ok": true})).await.unwrap();
    relay_only(&laptop.core, false).await;

    // --- the end ---------------------------------------------------------------------------------
    signal(&laptop.core, &ana_id, &t1, "file_done", Value::Null, ana_dev).await.unwrap();
    status(&laptop.core, &t1, "done", Some(ana_dev)).await;
    wait_signal(&ana, &t1, "file_done").await;
    assert_eq!(wait_status(&ana.core, &a_conv, &t1, "done").await["device"], json!(laptop_dev));
    assert_eq!(entry(&laptop.core, &l_conv, &t1).await.unwrap()["status"], "done");
    // Over: the key and what was kept for a restart are gone from the two that took part.
    for d in [&ana, &laptop] {
        assert!(key(&d.core, &t1).await.is_none());
        assert!(resumable(&d.core).await.is_empty());
    }
    // Done is final, whatever comes or is asked afterwards.
    signal(&laptop.core, &ana_id, &t1, "file_cancel", Value::Null, ana_dev).await.unwrap();
    status(&ana.core, &t1, "failed", None).await;
    status(&laptop.core, &t1, "offered", None).await;
    no_signal(&ana, &t1, "file_cancel").await;
    assert_eq!(entry(&ana.core, &a_conv, &t1).await.unwrap()["status"], "done");
    assert_eq!(entry(&laptop.core, &l_conv, &t1).await.unwrap()["status"], "done");
    // The phone never took part: its entry is still the offer.
    assert_eq!(entry(&phone.core, &p_conv, &t1).await.unwrap()["status"], "offered");

    // --- declined --------------------------------------------------------------------------------
    let t2 = offer(&ana.core, &a_conv, json!([{"name": "big.iso", "size": 7}])).await.unwrap();
    wait_signal(&phone, &t2, "file_offer").await;
    signal(&phone.core, &ana_id, &t2, "file_decline", Value::Null, ana_dev).await.unwrap();
    status(&phone.core, &t2, "declined", None).await;
    assert_eq!(wait_signal(&ana, &t2, "file_decline").await["device_id"], json!(phone_dev));
    wait_status(&ana.core, &a_conv, &t2, "declined").await;
    // The laptop's late accept of the declined offer is answered with a cancel.
    wait_signal(&laptop, &t2, "file_offer").await;
    signal(&laptop.core, &ana_id, &t2, "file_accept", Value::Null, ana_dev).await.unwrap();
    status(&laptop.core, &t2, "active", Some(ana_dev)).await;
    wait_signal(&laptop, &t2, "file_cancel").await;
    wait_status(&laptop.core, &l_conv, &t2, "cancelled").await;
    assert!(!ana.events.0.lock().unwrap().iter().any(|e| e["transfer_id"] == json!(t2) && e["kind"] == "file_accept"));

    // --- taken back before anyone answered -------------------------------------------------------
    let t3 = offer(&ana.core, &a_conv, json!([{"name": "draft.pdf", "size": 9}])).await.unwrap();
    wait_signal(&phone, &t3, "file_offer").await;
    status(&ana.core, &t3, "cancelled", None).await;
    assert_eq!(entry(&phone.core, &p_conv, &t3).await.unwrap()["status"], "offered");
    signal(&phone.core, &ana_id, &t3, "file_accept", Value::Null, ana_dev).await.unwrap();
    status(&phone.core, &t3, "active", Some(ana_dev)).await;
    wait_signal(&phone, &t3, "file_cancel").await;
    wait_status(&phone.core, &p_conv, &t3, "cancelled").await;
    // The same for a receiver that comes back to a transfer that is over, asking to go on.
    wait_signal(&laptop, &t3, "file_offer").await;
    signal(&laptop.core, &ana_id, &t3, "file_resume", Value::Null, ana_dev).await.unwrap();
    wait_signal(&laptop, &t3, "file_cancel").await;
    wait_status(&laptop.core, &l_conv, &t3, "cancelled").await;
    assert!(key(&laptop.core, &t3).await.is_none());

    // --- an offer without a key is not a transfer -----------------------------------------------
    let bare = "5c1d9a40-7f2e-4b6a-8d31-90ab12cd34ef";
    let req: chat_core::engine::CallSignalRequest = serde_json::from_value(json!({
        "account_id": bob_id, "call_id": bare, "kind": "file_offer", "data": {"files": [{"name": "x.bin", "size": 1}]},
    }))
    .unwrap();
    // (Sent as a raw call signal, the way an app that is not ours could.)
    let _ = ana.core.run(move |i| async move { i.call_signal(req).await }).await;
    no_signal(&laptop, bare, "file_offer").await;
    assert!(entry(&laptop.core, &l_conv, bare).await.is_none());

    // --- a transfer the receiver does not know, or with someone else ----------------------------
    let unknown = "0b0e7a52-3c41-4a37-9c55-1d2f3a4b5c6d";
    signal(&ana.core, &bob_id, unknown, "file_sdp", json!({"type": "offer", "sdp": DATA_SDP}), laptop_dev).await.unwrap();
    no_signal(&laptop, unknown, "file_sdp").await;
    // Eve knows a transfer id of Ana and Bob: her signals about it are not theirs.
    dispatch(&ana.core, "accept_conversation", json!({"conversation_id": ana_eve})).await.unwrap();
    let t4 = offer(&ana.core, &a_conv, json!([{"name": "last.bin", "size": 3}])).await.unwrap();
    wait_signal(&laptop, &t4, "file_offer").await;
    signal(&eve.core, &ana_id, &t4, "file_accept", Value::Null, ana_dev).await.unwrap();
    signal(&eve.core, &ana_id, &t4, "file_decline", Value::Null, ana_dev).await.unwrap();
    no_signal(&ana, &t4, "file_accept").await;
    assert_eq!(entry(&ana.core, &a_conv, &t4).await.unwrap()["status"], "offered");

    // --- taking an offer back reaches every device of the peer, before any of them answered -------
    wait_signal(&phone, &t4, "file_offer").await;
    dispatch(&ana.core, "file_transfer_signal", json!({"account_id": bob_id, "transfer_id": t4, "kind": "file_cancel"})).await.unwrap();
    status(&ana.core, &t4, "cancelled", None).await;
    wait_status(&laptop.core, &l_conv, &t4, "cancelled").await;
    wait_status(&phone.core, &p_conv, &t4, "cancelled").await;
    // Only the one who offered may do that: a receiver names the device it answers.
    let t5 = offer(&ana.core, &a_conv, json!([{"name": "five.bin", "size": 5}])).await.unwrap();
    wait_signal(&laptop, &t5, "file_offer").await;
    assert!(dispatch(&laptop.core, "file_transfer_signal", json!({"account_id": ana_id, "transfer_id": t5, "kind": "file_cancel"})).await.is_err());
    assert!(dispatch(&ana.core, "file_transfer_signal", json!({"account_id": bob_id, "transfer_id": t5, "kind": "file_sdp", "data": {"type": "offer", "sdp": DATA_SDP}})).await.is_err());

    // --- the admin sees totals, counted once and from the sender only ----------------------------
    let before = totals().await;
    let size = |v: &Value, z: &str, k: &str| v["sizes"].as_array().unwrap().iter().find(|s| s["size"] == z).unwrap()[k].as_i64().unwrap();
    let day = |v: &Value, k: &str| v["series"].as_array().unwrap().last().unwrap()[k].as_i64().unwrap();
    let t6 = offer(&ana.core, &a_conv, json!([{"name": "six.bin", "size": 20 * 1024 * 1024}])).await.unwrap();
    let v = wait_totals(&before, [1, 0, 0, 0, 0, 0], "an offer").await;
    assert_eq!(size(&v, "100mb", "offered"), size(&before, "100mb", "offered") + 1, "by size range");
    assert_eq!(size(&v, "10mb", "offered"), size(&before, "10mb", "offered"));
    assert_eq!(day(&v, "accounts"), day(&before, "accounts"), "ana offered before today: no new account");
    // The receiver accepts and both sides mark it: one "accepted", from the sender.
    wait_signal(&laptop, &t6, "file_offer").await;
    signal(&laptop.core, &ana_id, &t6, "file_accept", Value::Null, ana_dev).await.unwrap();
    wait_signal(&ana, &t6, "file_accept").await;
    status(&laptop.core, &t6, "active", Some(ana_dev)).await;
    status(&ana.core, &t6, "active", Some(laptop_dev)).await;
    status(&ana.core, &t6, "active", Some(laptop_dev)).await;
    wait_totals(&before, [1, 1, 0, 0, 0, 0], "accepted").await;
    // Done: the receiver says so, the sender reports it.
    signal(&laptop.core, &ana_id, &t6, "file_done", Value::Null, ana_dev).await.unwrap();
    status(&laptop.core, &t6, "done", Some(ana_dev)).await;
    wait_status(&ana.core, &a_conv, &t6, "done").await;
    let v = wait_totals(&before, [1, 1, 1, 0, 0, 0], "done").await;
    assert_eq!(size(&v, "100mb", "done"), size(&before, "100mb", "done") + 1);
    assert_eq!(day(&v, "done"), day(&before, "done") + 1);
    // Nothing in the totals names anyone.
    let text = v.to_string();
    assert!(!text.contains(&ana_id) && !text.contains(&bob_id) && !text.contains("six.bin"), "{text}");

    // --- nothing stays on the server -------------------------------------------------------------
    if let Ok(args) = std::env::var("CHATAPP_E2E_MYSQL") {
        // Everything was delivered to devices that are connected: the queue holds none of it.
        for _ in 0..100 {
            let out = std::process::Command::new("mysql").args(args.split_whitespace()).args(["-N", "-B", "-e"]).arg(format!("SELECT COUNT(*) FROM envelopes WHERE account_id IN ('{ana_id}', '{bob_id}')")).output().expect("run mysql");
            assert!(out.status.success(), "mysql: {}", String::from_utf8_lossy(&out.stderr));
            if String::from_utf8_lossy(&out.stdout).trim() == "0" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("envelopes of the transfer stay queued on the server");
    }
}
