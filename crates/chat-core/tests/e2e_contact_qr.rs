//! The identity key in the contact code (engine/trust.rs): a code scanned with the camera whose
//! key matches makes the contact verified, also on the scanner's other device; a code whose
//! key does not match adds nobody; a pasted link and a link from an older version add the
//! contact unverified, as before; a contact card carries the key and records who introduced
//! the person.
//!
//! `scripts/test-e2e.sh --test e2e_contact_qr`

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};

#[derive(Default)]
struct Recorded(std::sync::Mutex<Vec<(String, Value)>>);

impl EventSink for Recorded {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

struct Dev {
    core: Core,
    events: Arc<Recorded>,
}

impl Dev {
    fn new(dir: &Path) -> Self {
        std::fs::create_dir_all(dir).unwrap();
        let events = Arc::new(Recorded::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.to_path_buf(),
            db_key: [7u8; 32],
            default_server_url: server(),
            platform: "cli".into(),
            events: events.clone(),
        })
        .unwrap();
        Self { core, events }
    }

    async fn rpc(&self, cmd: &str, req: Value) -> Result<Value, chat_core::CoreError> {
        chat_core::rpc::dispatch(&self.core, cmd, req).await
    }

    async fn contact(&self, number: &str) -> Option<Value> {
        let list = self.rpc("list_contacts", json!({})).await.unwrap();
        list.as_array().unwrap().iter().find(|c| c["number"] == number).cloned()
    }
}

const PASSWORD: &str = "Contact-qr-test-1";

fn without_key(link: &str) -> String {
    let (base, _) = link.split_once("&k=").expect("the link carries a key");
    base.to_string()
}

fn key_of(link: &str) -> String {
    link.split_once("&k=").unwrap().1.to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scanned_codes_verify_the_key() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let url = server();

    let mut numbers = Vec::new();
    let mut devs = Vec::new();
    for name in ["alice", "bob", "carol", "dave", "erin"] {
        let d = Dev::new(&base.path().join(name));
        let u = url.clone();
        let r = d.core.run(move |i| async move { i.register_with_passphrase(&u, PASSWORD, name, "").await }).await.unwrap();
        numbers.push(r.account.number);
        devs.push(d);
    }
    let [alice, bob, carol, dave, erin]: [Dev; 5] = devs.try_into().ok().unwrap();
    let [a_num, b_num, c_num, _d_num, e_num]: [String; 5] = numbers.try_into().unwrap();

    // Alice's second device, logged in before anything happens.
    let alice2 = Dev::new(&base.path().join("alice2"));
    let (u, n) = (url.clone(), a_num.clone());
    alice2.core.run(move |i| async move { i.login(&u, &n, PASSWORD, "desktop", None).await }).await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;

    let link = |d: &Dev| {
        let c = d.core.clone();
        async move { chat_core::rpc::dispatch(&c, "get_my_contact_link", json!({})).await.unwrap().as_str().unwrap().to_string() }
    };
    let bob_link = link(&bob).await;
    assert!(bob_link.starts_with(&format!("chatapp://add?n={b_num}&s=")), "{bob_link}");
    assert_eq!(key_of(&bob_link).len(), 22);

    // --- scanned with the camera, key matches: verified at once, on both of Alice's devices.
    let c = alice.rpc("add_contact_from_link", json!({ "link": bob_link, "source": "camera" })).await.unwrap();
    assert_eq!(c["verified"], true, "{c}");
    assert_eq!(c["trust_origin"]["kind"], "scanned", "{c}");
    // The key is pinned: the safety number is of that key, and says verified.
    let id = c["account_id"].as_str().unwrap().to_string();
    let sn = alice.rpc("get_safety_number", json!({ "account_id": id })).await.unwrap();
    assert_eq!(sn["verified"], true);
    let start = Instant::now();
    loop {
        let got = alice2.contact(&b_num).await;
        if got.as_ref().is_some_and(|c| c["verified"] == true && c["trust_origin"]["kind"] == "scanned") {
            eprintln!("alice2: Bob verified (scanned) after {:.1}s", start.elapsed().as_secs_f32());
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "alice2: Bob not verified by scan after 60 s ({got:?})");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    // The second device has the key too (a later session must use it).
    let sn2 = alice2.rpc("get_safety_number", json!({ "account_id": id })).await.unwrap();
    assert_eq!(sn2["digits"], sn["digits"]);

    // --- a code whose key is not the account's (Carol's number with Bob's key): refused,
    // scanned or pasted, and nothing is saved.
    let carol_link = link(&carol).await;
    let forged = format!("{}&k={}", without_key(&carol_link), key_of(&bob_link));
    for source in ["camera", "other"] {
        let err = alice.rpc("add_contact_from_link", json!({ "link": forged, "source": source })).await.unwrap_err();
        assert_eq!(err.code.as_str(), "key_mismatch", "{source}: {err}");
    }
    assert!(alice.contact(&c_num).await.is_none(), "Carol was added despite the wrong key");

    // --- a pasted link (no source given, as older interfaces send it): added, key checked
    // and pinned, but not verified.
    let dave_link = link(&dave).await;
    let c = alice.rpc("add_contact_from_link", json!({ "link": dave_link })).await.unwrap();
    assert_eq!(c["verified"], false, "{c}");
    assert!(c["trust_origin"].is_null(), "{c}");
    // Something in the link cannot make it a scan.
    let c = alice.rpc("add_contact_from_link", json!({ "link": format!("{dave_link}&source=camera&verified=1") })).await.unwrap();
    assert_eq!(c["verified"], false, "{c}");

    // --- a link from an older version (no key), even scanned: added as before, unverified.
    let erin_old = without_key(&link(&erin).await);
    let c = alice.rpc("add_contact_from_link", json!({ "link": erin_old, "source": "camera" })).await.unwrap();
    assert_eq!(c["verified"], false, "{c}");
    assert!(c["trust_origin"].is_null(), "{c}");
    assert_eq!(c["number"], e_num.as_str());

    // --- Bob introduces Carol to Alice with a contact card. Bob has Carol's key pinned (he
    // scanned her code), so the card carries it; Alice adds her as introduced by Bob.
    let c = bob.rpc("add_contact_from_link", json!({ "link": carol_link, "source": "camera" })).await.unwrap();
    let carol_id = c["account_id"].as_str().unwrap().to_string();
    let a = bob.rpc("add_contact_by_number", json!({ "number": a_num })).await.unwrap();
    let conv = bob.rpc("open_direct_conversation", json!({ "account_id": a["account_id"] })).await.unwrap();
    let sent = bob.rpc("send_message", json!({ "conversation_id": conv["id"], "contact_ids": [carol_id] })).await.unwrap();
    assert_eq!(sent["contacts"][0]["key_fp"].as_str(), Some(key_of(&link(&carol).await).as_str()));
    let sid = sent["id"].as_str().unwrap().to_string();
    let start = Instant::now();
    let card = loop {
        let got = alice.events.0.lock().unwrap().iter().rev().find(|(n, v)| n == "message" && v["message"]["id"] == sid.as_str()).cloned();
        if let Some((_, v)) = got {
            break v["message"]["contacts"][0].clone();
        }
        assert!(start.elapsed() < Duration::from_secs(60), "alice: the contact card did not arrive");
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    assert_eq!(card["key_fp"], sent["contacts"][0]["key_fp"]);
    let c = alice.rpc("add_shared_contact", json!({ "message_id": sid, "account_id": carol_id })).await.unwrap();
    assert_eq!(c["verified"], false, "{c}");
    assert_eq!(c["trust_origin"]["kind"], "introduced", "{c}");
    assert_eq!(c["trust_origin"]["by_account_id"], id.as_str(), "{c}");
    assert!(c["trust_origin"]["by_name"].as_str().is_some_and(|n| !n.is_empty()), "{c}");
    let start = Instant::now();
    loop {
        let got = alice2.contact(&c_num).await;
        if got.as_ref().is_some_and(|c| c["trust_origin"]["kind"] == "introduced") {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "alice2: Carol not introduced after 60 s ({got:?})");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    // Comparing safety numbers later turns the introduction into a verification.
    let c = alice.rpc("set_verified", json!({ "account_id": carol_id, "verified": true })).await.unwrap();
    assert_eq!(c["trust_origin"]["kind"], "compared", "{c}");
    // Taking a verification back leaves only the server's word.
    let c = alice.rpc("set_verified", json!({ "account_id": id, "verified": false })).await.unwrap();
    assert!(c["trust_origin"].is_null(), "{c}");
}
