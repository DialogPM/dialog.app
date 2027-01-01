//! Large group calls (through the media server) end to end against a real server with
//! `CHATAPP_SFU_URL` set (see engine/group_calls.rs and engine/sfu_keys.rs): what must hold
//! about media keys, tags and the call's room whatever a member with a modified client sends.
//! No media server runs: the core's part is signaling and keys.
//!
//! `scripts/test-e2e.sh --test e2e_large_calls_keys`

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use chat_core::content::{CallSignal, Content};
use chat_core::engine::sfu_keys;
use chat_core::engine::{GroupCallJoinRequest, GroupCallKeyRequest, GroupCallSignalRequest, GroupCallStartRequest};
use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};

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
    account: AccountInfo,
    /// The group's conversation on this device (empty until it is in the group).
    conv: String,
    _dir: tempfile::TempDir,
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn unb64(s: &str) -> [u8; 32] {
    base64::engine::general_purpose::STANDARD.decode(s).unwrap().try_into().unwrap()
}

impl Client {
    async fn new(name: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [7u8; 32],
            default_server_url: server(),
            platform: "cli".into(),
            events: events.clone(),
        })
        .unwrap();
        let u = server();
        let r = core.run(move |i| async move { i.register(&u, "correct horse battery", "test device").await }).await.unwrap();
        let c = Self { name, core, events, account: r.account, conv: String::new(), _dir: dir };
        c.wait_event("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
        c
    }

    fn id(&self) -> &str {
        &self.account.account_id
    }

    fn key(&self) -> (String, u32) {
        (self.account.account_id.clone(), self.account.device_id)
    }

    async fn wait_event(&self, what: &str, pred: impl Fn(&str, &Value) -> bool) -> Value {
        for _ in 0..300 {
            if let Some((_, v)) = self.events.0.lock().unwrap().iter().rev().find(|(n, v)| pred(n, v)) {
                return v.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}", self.name);
    }

    fn saw(&self, pred: impl Fn(&str, &Value) -> bool) -> bool {
        self.events.0.lock().unwrap().iter().any(|(n, v)| pred(n, v))
    }

    fn count(&self, pred: impl Fn(&str, &Value) -> bool) -> usize {
        self.events.0.lock().unwrap().iter().filter(|(n, v)| pred(n, v)).count()
    }

    /// Key events from `from` (another participant), oldest first.
    fn keys_from(&self, from: &Client) -> Vec<Value> {
        let id = from.id().to_string();
        self.events.0.lock().unwrap().iter().filter(|(n, v)| n == "group_call_key" && v["account_id"] == id.as_str() && v["me"] == false).map(|(_, v)| v.clone()).collect()
    }

    fn own_keys(&self) -> Vec<Value> {
        self.events.0.lock().unwrap().iter().filter(|(n, v)| n == "group_call_key" && v["me"] == true).map(|(_, v)| v.clone()).collect()
    }

    /// The newest state of the call this device was told.
    fn call(&self, call_id: &str) -> Value {
        self.events.0.lock().unwrap().iter().rev().find(|(n, v)| is_call(n, v, call_id)).map(|(_, v)| v.clone()).unwrap_or(Value::Null)
    }

    async fn start(&self, sfu: bool, sfu_capable: bool) -> chat_core::error::Result<chat_core::engine::GroupCallInfo> {
        let conv = self.conv.clone();
        self.core.run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: conv, video: false, sfu, sfu_capable, ..Default::default() }).await }).await
    }

    async fn join(&self, call_id: &str) -> chat_core::error::Result<chat_core::engine::GroupCallInfo> {
        let (conv, cid) = (self.conv.clone(), call_id.to_string());
        self.core
            .run(move |i| async move { i.group_call_join(GroupCallJoinRequest { conversation_id: conv, call_id: cid, video: false, sfu_capable: true, ..Default::default() }).await })
            .await
    }

    async fn leave(&self) {
        let conv = self.conv.clone();
        self.core.run(move |i| async move { i.group_call_leave(&conv) }).await.unwrap();
    }

    async fn signal(&self, call_id: &str, to: &Client, kind: &str, data: Value) -> chat_core::error::Result<()> {
        let req = GroupCallSignalRequest {
            conversation_id: self.conv.clone(),
            call_id: call_id.to_string(),
            account_id: to.account.account_id.clone(),
            device_id: to.account.device_id,
            kind: kind.into(),
            data,
        };
        self.core.run(move |i| async move { i.group_call_signal(req).await }).await
    }

    /// Sends a call signal straight to `to`, pairwise, as a modified client would.
    async fn forge(&self, gid: &str, call_id: &str, to: &Client, kind: &str, data: Value, targeted: bool) {
        let content = Content::Call(CallSignal {
            call_id: call_id.to_string(),
            kind: kind.into(),
            data,
            target_device: targeted.then_some(to.account.device_id),
            group_id: Some(gid.to_string()),
        });
        let account = to.account.account_id.clone();
        self.core.run(move |i| async move { i.send_to_account(&account, &content, false).await }).await.unwrap();
    }

    async fn room(&self) -> Option<String> {
        let conv = self.conv.clone();
        self.core.run(move |i| async move { Ok::<_, chat_core::error::CoreError>(i.insecure_call_room(&conv)) }).await.unwrap()
    }

    async fn secret(&self) -> [u8; 32] {
        let conv = self.conv.clone();
        self.core.run(move |i| async move { Ok::<_, chat_core::error::CoreError>(i.insecure_call_secret(&conv)) }).await.unwrap().expect("a large call")
    }

    /// Key and room messages this device tried to send so far.
    async fn sends(&self) -> u32 {
        self.core.run(move |i| async move { Ok::<_, chat_core::error::CoreError>(i.insecure_call_sends()) }).await.unwrap()
    }
}

fn is_call(n: &str, v: &Value, call_id: &str) -> bool {
    n == "group_call" && v["call_id"].as_str() == Some(call_id)
}

fn lists(v: &Value, who: &Client) -> bool {
    v["participants"].as_array().is_some_and(|p| p.iter().any(|x| x["account_id"] == who.id()))
}

fn tag_of(v: &Value, who: &Client) -> Option<String> {
    v["participants"].as_array()?.iter().find(|x| x["account_id"] == who.id())?["tag"].as_str().map(str::to_string)
}

/// The first client's group with all the others (it is the group's only admin); everyone
/// accepted it and said something, so that sender keys and pairwise sessions are there.
async fn group_of(names: &[&'static str], title: &str) -> (Vec<Client>, String) {
    let mut clients = Vec::new();
    for name in names {
        clients.push(Client::new(name).await);
    }
    let members: Vec<String> = clients[1..].iter().map(|c| c.id().to_string()).collect();
    for c in &clients[1..] {
        let number = c.account.number.clone();
        clients[0].core.run(move |i| async move { i.add_contact_by_number(&number, None).await }).await.unwrap();
    }
    let req: CreateGroupRequest = serde_json::from_value(json!({ "name": title, "member_account_ids": members })).unwrap();
    let group = clients[0].core.run(move |i| async move { i.create_group(req).await }).await.unwrap();
    let gid = group.group_id.clone().unwrap();
    clients[0].conv = group.id.clone();
    let title = title.to_string();
    for i in 1..clients.len() {
        let t = title.clone();
        let conv = clients[i].wait_event("group conv", move |n, v| n == "conversation_updated" && v["title"] == t.as_str()).await;
        let id = conv["id"].as_str().unwrap().to_string();
        let id2 = id.clone();
        clients[i].core.run(move |i| async move { i.accept_conversation(&id2).await }).await.unwrap();
        clients[i].conv = id;
    }
    for i in 1..clients.len() {
        let text = format!("hi from {}", clients[i].name);
        let m: SendMessageRequest = serde_json::from_value(json!({ "conversation_id": clients[i].conv, "text": text })).unwrap();
        clients[i].core.run(move |i| async move { i.send_message(m).await }).await.unwrap();
        for other in &clients {
            if other.name != clients[i].name {
                let t = text.clone();
                other.wait_event("message", move |n, v| n == "message" && v["message"]["text"] == t.as_str()).await;
            }
        }
    }
    (clients, gid)
}

/// Starts a large call as the first client; None when the server has no media server.
async fn large_call(starter: &Client) -> Option<String> {
    let info = starter.start(true, true).await.unwrap();
    if !info.sfu {
        eprintln!("the server has no media server (CHATAPP_SFU_URL), skipping");
        return None;
    }
    assert_eq!(info.ratchet_window, sfu_keys::RATCHET_WINDOW, "the apps read the window from the call's state");
    assert!(info.sfu_ready && info.sfu_epoch == 0);
    starter.wait_event("own key", |n, v| n == "group_call_key" && v["me"] == true).await;
    Some(info.call_id)
}

/// `who` joins and has exchanged keys with everyone in `with`.
async fn join_and_exchange(who: &Client, call_id: &str, with: &[&Client]) {
    let cid = call_id.to_string();
    who.wait_event("the call", move |n, v| is_call(n, v, &cid) && v["sfu"] == true).await;
    who.join(call_id).await.unwrap();
    for other in with {
        let id = other.id().to_string();
        who.wait_event("their key", move |n, v| n == "group_call_key" && v["account_id"] == id.as_str() && v["me"] == false).await;
        let id = who.id().to_string();
        other.wait_event("the newcomer's key", move |n, v| n == "group_call_key" && v["account_id"] == id.as_str() && v["me"] == false).await;
    }
}

/// How many ratchet steps lead from `from` to `to` (None: more than `max`).
fn steps_between(from: &str, to: &str, max: u32) -> Option<u32> {
    let (mut m, to) = (unb64(from), unb64(to));
    for n in 0..=max {
        if m == to {
            return Some(n);
        }
        m = sfu_keys::ratchet(&m);
    }
    None
}

/// A burst of joins: the sender's chain moves less often than people join, everyone gets a key
/// of the chain (never one from before it joined), and who was there first can still follow
/// within the ratchet window. Then: a participant that fell behind asks for the key again and
/// gets it, a member that is not in the call does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn burst_of_joins_and_key_requests() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let (cl, gid) = group_of(&["ana", "bob", "cris", "dan", "eva", "fil", "gus"], "Burst").await;
    let (ana, bob, gus) = (&cl[0], &cl[1], &cl[6]);
    let Some(call_id) = large_call(ana).await else { return };
    join_and_exchange(bob, &call_id, &[ana]).await;
    let first = ana.own_keys().last().cloned().unwrap();
    assert_eq!(bob.keys_from(ana).last().unwrap()["key"], first["key"]);

    // Four more join at once.
    let late = &cl[2..6];
    for c in late {
        let cid = call_id.clone();
        c.wait_event("the call", move |n, v| is_call(n, v, &cid) && v["sfu"] == true).await;
    }
    for c in late {
        c.join(&call_id).await.unwrap();
    }
    for c in late {
        let id = ana.id().to_string();
        c.wait_event("ana's key", move |n, v| n == "group_call_key" && v["account_id"] == id.as_str() && v["me"] == false).await;
    }
    let own = ana.own_keys();
    let last = own.last().cloned().unwrap();
    assert_eq!(last["index"], first["index"], "joins ratchet, they do not rotate");
    let steps = steps_between(first["key"].as_str().unwrap(), last["key"].as_str().unwrap(), 16).expect("one chain");
    // One step per join would be 4.
    assert!((1..=3).contains(&steps), "{steps} ratchet steps for 4 joins in a burst");
    assert!(steps <= sfu_keys::RATCHET_WINDOW);
    // Bob was sent nothing more and follows by himself; nobody who came later can go back.
    assert_eq!(bob.keys_from(ana).len(), 1, "who has the key ratchets on their own");
    for c in late {
        let got = c.keys_from(ana).last().cloned().unwrap();
        let ahead = steps_between(first["key"].as_str().unwrap(), got["key"].as_str().unwrap(), 16).expect("a key of the chain");
        assert!(ahead >= 1, "{}: a newcomer never gets the key from before it joined", c.name);
        assert!(steps_between(got["key"].as_str().unwrap(), last["key"].as_str().unwrap(), sfu_keys::RATCHET_WINDOW).is_some());
    }
    // `seq` orders what the core says about keys.
    let seqs: Vec<u64> = own.iter().map(|k| k["seq"].as_u64().unwrap()).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");

    // --- "send me your key again" ---------------------------------------------------------
    let before = (bob.keys_from(ana).len(), ana.sends().await);
    let req = GroupCallKeyRequest { conversation_id: bob.conv.clone(), account_id: ana.id().to_string(), device_id: ana.account.device_id };
    bob.core.run(move |i| async move { i.group_call_key_request(req) }).await.unwrap();
    for _ in 0..100 {
        if bob.keys_from(ana).len() > before.0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let again = bob.keys_from(ana);
    assert_eq!(again.len(), before.0 + 1, "a participant gets the key again");
    assert_eq!(again.last().unwrap()["key"], last["key"], "the key as it is now");
    assert_eq!(ana.sends().await, before.1 + 1);
    // Asking again at once does nothing (one request per sender in a few seconds).
    let req = GroupCallKeyRequest { conversation_id: bob.conv.clone(), account_id: ana.id().to_string(), device_id: ana.account.device_id };
    bob.core.run(move |i| async move { i.group_call_key_request(req) }).await.unwrap();
    // Gus is a member but not in the call: his request is not answered, and he cannot ask
    // through the command either.
    gus.forge(&gid, &call_id, ana, "group_key_request", json!({}), true).await;
    let req = GroupCallKeyRequest { conversation_id: gus.conv.clone(), account_id: ana.id().to_string(), device_id: ana.account.device_id };
    assert!(gus.core.run(move |i| async move { i.group_call_key_request(req) }).await.is_err());
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(ana.sends().await, before.1 + 1, "nothing goes to a member that is not in the call");
    // A flood of requests from a participant: a few answers, not one each.
    for _ in 0..8 {
        bob.forge(&gid, &call_id, ana, "group_key_request", json!({}), true).await;
    }
    tokio::time::sleep(Duration::from_secs(3)).await;
    let sent = ana.sends().await - before.1 - 1;
    assert!(sent <= 3, "{sent} more answers: requests are limited per requester, and none goes to someone outside the call");
    for c in &cl[..6] {
        c.leave().await;
    }
}

/// An admin removes someone from a large call: everyone left gets new keys and moves to another
/// room; the removed account gets neither and still knows only the old room; its requests are
/// ignored. Someone added to the group afterwards, who never heard of the removal, learns the
/// room and who was removed from a participant that is not an admin (the admin has left), and
/// gives the removed account nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removal_moves_the_call_to_another_room() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let (mut cl, gid) = group_of(&["ana", "bob", "cris"], "Removal").await;
    let mut dan = Client::new("dan").await;
    let (ana, bob, cris) = (&cl[0], &cl[1], &cl[2]);
    let Some(call_id) = large_call(ana).await else { return };
    join_and_exchange(bob, &call_id, &[ana]).await;
    join_and_exchange(cris, &call_id, &[ana, bob]).await;
    let old_room = ana.room().await.expect("a room");
    assert_eq!(bob.room().await.as_deref(), Some(old_room.as_str()));
    assert_eq!(cris.room().await.as_deref(), Some(old_room.as_str()));
    // The media server's token is for our tag in that room, a new one every time.
    let conv = ana.conv.clone();
    let access = ana.core.run(move |i| async move { i.group_call_sfu(&conv).await }).await.unwrap();
    assert_eq!(Some(access.tag.clone()), tag_of(&ana.call(&call_id), ana));
    assert_eq!(access.epoch, 0);
    let conv = ana.conv.clone();
    let second = ana.core.run(move |i| async move { i.group_call_sfu(&conv).await }).await.unwrap();
    assert_ne!(access.token, second.token, "a fresh token for every connection");
    // The media server says the tag is taken: a new tag and a new key, which the others follow.
    let conv = ana.conv.clone();
    let retagged = ana.core.run(move |i| async move { i.group_call_sfu_retag(&conv).await }).await.unwrap();
    assert_ne!(retagged.tag, access.tag);
    for c in [bob, cris] {
        let (id, tag) = (ana.id().to_string(), retagged.tag.clone());
        c.wait_event("ana's key under her new tag", move |n, v| n == "group_call_key" && v["account_id"] == id.as_str() && v["tag"] == tag.as_str()).await;
        let (cid, tag) = (call_id.clone(), retagged.tag.clone());
        c.wait_event("ana's new tag", move |n, v| is_call(n, v, &cid) && tag_of(v, ana) == Some(tag.clone())).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let index_before = ana.own_keys().last().unwrap()["index"].as_u64().unwrap();
    let cris_index = ana.keys_from(cris).last().unwrap()["index"].as_u64().unwrap();
    let bob_events_before = bob.keys_from(ana).len() + bob.keys_from(cris).len();

    // Only an admin: Cris cannot, and a room of her making is not taken.
    assert!(cris.signal(&call_id, bob, "remove", Value::Null).await.is_err());
    let fake = json!({ "n": 7, "e": b64(&[5u8; 32]), "removed": [bob.id()], "by": cris.id(), "sig": b64(&[1u8; 64]) });
    cris.forge(&gid, &call_id, ana, "group_room", fake.clone(), true).await;
    let mut as_ana = fake.clone();
    as_ana["by"] = json!(ana.id());
    cris.forge(&gid, &call_id, bob, "group_room", as_ana, true).await;

    // --- Ana removes Bob -------------------------------------------------------------------
    ana.signal(&call_id, bob, "remove", Value::Null).await.unwrap();
    let cid = call_id.clone();
    bob.wait_event("out of the call", move |n, v| is_call(n, v, &cid) && v["joined"] == false && v["removed"] == true).await;
    for c in [ana, cris] {
        let cid = call_id.clone();
        let moved = c.wait_event("the room moved", move |n, v| n == "group_call_room" && v["call_id"] == cid.as_str()).await;
        assert_eq!(moved["epoch"], 1, "{}", c.name);
        let cid = call_id.clone();
        c.wait_event("the call's state", move |n, v| is_call(n, v, &cid) && v["sfu_epoch"] == 1 && v["sfu_ready"] == true).await;
    }
    let new_room = ana.room().await.expect("a room");
    assert_ne!(new_room, old_room, "everyone left moves");
    assert_eq!(cris.room().await.as_deref(), Some(new_room.as_str()), "to the same room");
    let conv = cris.conv.clone();
    let access = cris.core.run(move |i| async move { i.group_call_sfu(&conv).await }).await.unwrap();
    assert_eq!(access.epoch, 1);
    // New keys, under the next index, between those left.
    let next = (index_before + 1) % 16;
    let id = ana.id().to_string();
    let rotated = cris.wait_event("ana's new key", move |n, v| n == "group_call_key" && v["account_id"] == id.as_str() && v["index"] == next).await;
    let own = ana.wait_event("own new key", move |n, v| n == "group_call_key" && v["me"] == true && v["index"] == next).await;
    assert_eq!(own["key"], rotated["key"]);
    let id = cris.id().to_string();
    ana.wait_event("cris's new key", move |n, v| n == "group_call_key" && v["account_id"] == id.as_str() && v["index"] == (cris_index + 1) % 16).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    // Bob: no room, no key, and what he still asks for is not answered.
    assert!(!bob.saw(|n, _| n == "group_call_room"), "the removed account is not told the new room");
    assert_eq!(bob.room().await.as_deref(), Some(old_room.as_str()), "it knows the old room only");
    assert_eq!(bob.keys_from(ana).len() + bob.keys_from(cris).len(), bob_events_before, "no key after the removal");
    assert!(bob.join(&call_id).await.is_err());
    let secret = bob.secret().await;
    let presence = |who: &Client| {
        let nonce = [9u8; 16];
        let tag = sfu_keys::tag_for(&secret, who.id(), who.account.device_id, &nonce);
        json!({ "video": false, "sfu": { "v": 1, "s": b64(&secret), "n": 0 }, "tag": tag, "tn": hex::encode(nonce) })
    };
    let sends = (ana.sends().await, cris.sends().await);
    for to in [ana, cris] {
        bob.forge(&gid, &call_id, to, "group_join", presence(bob), false).await;
        bob.forge(&gid, &call_id, to, "group_key_request", json!({}), true).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!((ana.sends().await, cris.sends().await), sends, "nothing goes to a removed account");
    for c in [ana, cris] {
        assert!(!lists(&c.call(&call_id), bob), "{}: a removed account is not back in", c.name);
        assert_eq!(c.room().await.as_deref(), Some(new_room.as_str()), "{}: Cris's made-up room was not taken", c.name);
    }

    // --- someone who comes later ---------------------------------------------------------
    // The admin leaves the call; Dan is added to the group only now: he never saw the removal.
    ana.leave().await;
    let number = dan.account.number.clone();
    ana.core.run(move |i| async move { i.add_contact_by_number(&number, None).await }).await.unwrap();
    let (conv, id) = (ana.conv.clone(), dan.id().to_string());
    ana.core.run(move |i| async move { i.add_group_members(&conv, vec![id]).await }).await.unwrap();
    let conv = dan.wait_event("group conv", |n, v| n == "conversation_updated" && v["title"] == "Removal").await;
    dan.conv = conv["id"].as_str().unwrap().to_string();
    let id = dan.conv.clone();
    dan.core.run(move |i| async move { i.accept_conversation(&id).await }).await.unwrap();
    // Bob gets to Dan first, with a presence only for him: it is all Dan knows of the call.
    bob.forge(&gid, &call_id, &dan, "group_join", presence(bob), true).await;
    let cid = call_id.clone();
    let seen = dan.wait_event("the call", move |n, v| is_call(n, v, &cid) && v["sfu"] == true).await;
    assert!(lists(&seen, bob), "nobody told Dan yet");
    dan.join(&call_id).await.unwrap();
    let cid = call_id.clone();
    dan.wait_event("the room", move |n, v| is_call(n, v, &cid) && v["joined"] == true && v["sfu_epoch"] == 1 && v["sfu_ready"] == true).await;
    assert_eq!(dan.room().await.as_deref(), Some(new_room.as_str()), "the newcomer is in the room of those left, by Cris's word and Ana's signature");
    let id = cris.id().to_string();
    dan.wait_event("cris's key", move |n, v| n == "group_call_key" && v["account_id"] == id.as_str() && v["me"] == false).await;
    let id = dan.id().to_string();
    cris.wait_event("dan's key", move |n, v| n == "group_call_key" && v["account_id"] == id.as_str() && v["me"] == false).await;
    assert_eq!(dan.sends().await, 1, "one key, to Cris; none to the removed account that was there first");
    let removal = dan.wait_event("told who was removed", |n, v| n == "group_call_signal" && v["kind"] == "remove").await;
    assert_eq!(removal["data"]["account_id"], bob.id());
    assert_eq!(removal["account_id"], ana.id(), "by the admin who signed");
    // Bob tries again, now that Dan is in: no key, no room, not in the list.
    let sends = dan.sends().await;
    bob.forge(&gid, &call_id, &dan, "group_join", presence(bob), false).await;
    bob.forge(&gid, &call_id, &dan, "group_join", presence(bob), true).await;
    bob.forge(&gid, &call_id, &dan, "group_key_request", json!({}), true).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!lists(&dan.call(&call_id), bob), "the newcomer knows who was removed");
    assert_eq!(dan.sends().await, sends, "and gives the removed account neither key nor room");
    assert!(!bob.saw(|n, _| n == "group_call_room"));
    assert_eq!(bob.room().await.as_deref(), Some(old_room.as_str()));
    for c in [cris, &dan] {
        c.leave().await;
    }
    cl.clear();
}

/// What a member with a modified client sends and must not count: someone else's tag (or
/// ours), a key in a group envelope, a key from outside the call, a request to mute from
/// someone who is no admin. And: a call first seen without its mark of a large call becomes
/// one with the next presence; starting a call over a large one joins it; a key message that
/// could not be sent is sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forged_signals_and_failed_sends() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let (cl, gid) = group_of(&["ana", "bob", "cris"], "Forgeries").await;
    let (ana, bob, cris) = (&cl[0], &cl[1], &cl[2]);

    // --- the first presence of a call says nothing of a media server, the next one does ------
    let ghost = chat_core::util::new_id();
    bob.forge(&gid, &ghost, cris, "group_join", json!({ "video": false }), false).await;
    let cid = ghost.clone();
    let seen = cris.wait_event("a call", move |n, v| is_call(n, v, &cid)).await;
    assert_eq!(seen["sfu"], false);
    let secret = [4u8; 32];
    let nonce = [1u8; 16];
    let tag = sfu_keys::tag_for(&secret, bob.id(), bob.account.device_id, &nonce);
    bob.forge(&gid, &ghost, cris, "group_join", json!({ "video": false, "sfu": { "v": 1, "s": b64(&secret) }, "tag": tag, "tn": hex::encode(nonce) }), false).await;
    let cid = ghost.clone();
    let seen = cris.wait_event("a large call", move |n, v| is_call(n, v, &cid) && v["sfu"] == true).await;
    assert_eq!(tag_of(&seen, bob), Some(tag), "the kind of the call follows the presences while we are not in it");
    bob.forge(&gid, &ghost, cris, "group_leave", Value::Null, false).await;
    let cid = ghost.clone();
    cris.wait_event("over", move |n, v| is_call(n, v, &cid) && v["ended"] == true).await;

    // --- a real large call: Ana and Bob in it, Cris outside ------------------------------------
    let Some(call_id) = large_call(ana).await else { return };
    join_and_exchange(bob, &call_id, &[ana]).await;
    let secret = cris.secret().await;
    let ana_tag = tag_of(&bob.call(&call_id), ana).expect("ana's tag");
    let bob_tag = tag_of(&ana.call(&call_id), bob).expect("bob's tag");
    let ana_key = bob.keys_from(ana).last().cloned().unwrap();

    // Cris announces Ana's tag as her own (to Bob), and Bob's own tag (to Bob).
    for stolen in [&ana_tag, &bob_tag] {
        bob.events.0.lock().unwrap().retain(|(n, _)| n != "group_call");
        cris.forge(&gid, &call_id, bob, "group_join", json!({ "video": false, "sfu": { "v": 1, "s": b64(&secret) }, "tag": stolen, "tn": hex::encode([2u8; 16]) }), false).await;
        // ...and with it a key under that tag's index.
        cris.forge(&gid, &call_id, bob, "group_key", json!({ "k": b64(&[6u8; 32]), "i": ana_key["index"], "t": stolen }), true).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(
            !bob.saw(|n, v| n == "group_call" && tag_of(v, cris).is_some()),
            "a tag that is not the announcing device's own is nobody's"
        );
    }
    assert!(!bob.saw(|n, v| n == "group_call_key" && v["key"] == b64(&[6u8; 32]).as_str()), "no key under a stolen tag");
    assert_eq!(bob.keys_from(cris).len(), 0, "a key from outside the call does not count");

    // --- a key must come pairwise ----------------------------------------------------------------
    let in_group = Content::Call(CallSignal {
        call_id: call_id.clone(),
        kind: "group_key".into(),
        data: json!({ "k": b64(&[7u8; 32]), "i": ana_key["index"], "t": ana_tag }),
        target_device: Some(bob.account.device_id),
        group_id: Some(gid.clone()),
    });
    let g = gid.clone();
    ana.core.run(move |i| async move { i.insecure_send_group_content(&g, &in_group).await }).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!bob.saw(|n, v| n == "group_call_key" && v["key"] == b64(&[7u8; 32]).as_str()), "a key in a group envelope is dropped");
    // The same key sent pairwise by Ana counts (the check is the envelope, nothing else).
    ana.forge(&gid, &call_id, bob, "group_key", json!({ "k": b64(&[8u8; 32]), "i": ana_key["index"], "t": ana_tag }), true).await;
    bob.wait_event("a pairwise key", |n, v| n == "group_call_key" && v["key"] == b64(&[8u8; 32]).as_str()).await;
    // Without the tag it names, or under another's tag, it does not.
    ana.forge(&gid, &call_id, bob, "group_key", json!({ "k": b64(&[9u8; 32]), "i": ana_key["index"] }), true).await;
    ana.forge(&gid, &call_id, bob, "group_key", json!({ "k": b64(&[9u8; 32]), "i": ana_key["index"], "t": bob_tag }), true).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!bob.saw(|n, v| n == "group_call_key" && v["key"] == b64(&[9u8; 32]).as_str()), "a key counts for the tag it names, and only its sender's");

    // --- muting others: admins only, in a large call ----------------------------------------------
    assert!(bob.signal(&call_id, ana, "mute", json!({})).await.is_err(), "Bob is no admin");
    bob.forge(&gid, &call_id, ana, "group_mute", json!({}), true).await;
    ana.signal(&call_id, bob, "mute", json!({})).await.unwrap();
    let id = ana.id().to_string();
    bob.wait_event("asked to mute by the admin", move |n, v| n == "group_call_signal" && v["kind"] == "mute" && v["account_id"] == id.as_str()).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!ana.saw(|n, v| n == "group_call_signal" && v["kind"] == "mute"), "a request to mute from someone who is no admin is dropped");

    // --- starting a call over a large one joins it ---------------------------------------------
    // Cris's app asks for an ordinary call (a small group), but can take part in a large one.
    let info = cris.start(false, true).await.expect("starting over a large call joins it");
    assert!(info.sfu && info.joined);
    assert_eq!(info.call_id, call_id);
    let first_tag = tag_of(&serde_json::to_value(&info).unwrap(), cris).expect("a tag");
    let id = ana.id().to_string();
    cris.wait_event("ana's key", move |n, v| n == "group_call_key" && v["account_id"] == id.as_str() && v["me"] == false).await;
    cris.leave().await;
    // Without frame encryption the same is refused.
    assert!(cris.start(false, false).await.is_err(), "no clear media to the media server");
    // Ana's and Bob's keys changed when Cris left; wait until that is done.
    let index = ana_key["index"].as_u64().unwrap();
    let id = ana.id().to_string();
    bob.wait_event("ana's key after cris left", move |n, v| n == "group_call_key" && v["account_id"] == id.as_str() && v["index"] == (index + 1) % 16).await;
    ana.wait_event("own key after cris left", move |n, v| n == "group_call_key" && v["me"] == true && v["index"] == (index + 1) % 16).await;
    tokio::time::sleep(Duration::from_secs(1)).await;

    // --- a key message that fails is sent again ---------------------------------------------------
    cris.events.0.lock().unwrap().retain(|(n, _)| n != "group_call_key");
    ana.core
        .run(move |i| async move {
            i.insecure_fail_call_sends(2);
            Ok::<_, chat_core::error::CoreError>(())
        })
        .await
        .unwrap();
    let before = ana.sends().await;
    let info = cris.start(false, true).await.unwrap();
    assert_ne!(tag_of(&serde_json::to_value(&info).unwrap(), cris), Some(first_tag), "a new tag every time a device enters");
    let id = ana.id().to_string();
    let got = cris.wait_event("ana's key, in the end", move |n, v| n == "group_call_key" && v["account_id"] == id.as_str() && v["me"] == false).await;
    assert!(got["key"].is_string());
    assert_eq!(ana.sends().await, before + 3, "two tries failed, the third went out");
    for c in [ana, bob, cris] {
        c.leave().await;
    }
}
