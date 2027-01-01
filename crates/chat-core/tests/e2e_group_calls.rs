//! Group calls end to end against a real server (see engine/group_calls.rs):
//! the ring reaches group members only (and not a muted member), signals from non-members are
//! dropped, the pair offer rule (smaller (account, device) offers) holds on both ends, and the
//! call ends with a history entry.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8080 cargo test -p chat-core --test e2e_group_calls -- --nocapture`

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::content::{CallSignal, Content};
use chat_core::engine::{GroupCallJoinRequest, GroupCallSignalRequest, GroupCallStartRequest};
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
    _dir: tempfile::TempDir,
}

impl Client {
    fn new(name: &'static str) -> Self {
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
        Self { name, core, events, _dir: dir }
    }

    async fn wait_event(&self, what: &str, pred: impl Fn(&str, &Value) -> bool) -> Value {
        for _ in 0..300 {
            if let Some((_, v)) = self.events.0.lock().unwrap().iter().find(|(n, v)| pred(n, v)) {
                return v.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}", self.name);
    }

    fn saw(&self, pred: impl Fn(&str, &Value) -> bool) -> bool {
        self.events.0.lock().unwrap().iter().any(|(n, v)| pred(n, v))
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

/// A WebRTC offer as our clients produce it (passes call_checks).
fn offer_sdp() -> String {
    let fp = "sha-256 4A:AD:B9:B1:3F:82:18:3B:54:02:12:DF:3E:5D:49:6B:19:E5:7C:AB:3D:B4:0A:3E:4E:A9:66:9F:12:E5:8A:01";
    [
        "v=0",
        "o=- 4611731400430051336 2 IN IP4 127.0.0.1",
        "s=-",
        "t=0 0",
        "a=group:BUNDLE 0",
        "a=msid-semantic: WMS 5c3b1a",
        "m=audio 9 UDP/TLS/RTP/SAVPF 111",
        "c=IN IP4 0.0.0.0",
        "a=rtcp:9 IN IP4 0.0.0.0",
        "a=ice-ufrag:Kq3N",
        "a=ice-pwd:1kJ1iCZ0Wmm0bVjgnvGgZXdr",
        "a=ice-options:trickle",
        &format!("a=fingerprint:{fp}"),
        "a=setup:actpass",
        "a=mid:0",
        "a=sendrecv",
        "a=rtcp-mux",
        "a=rtpmap:111 opus/48000/2",
        "",
    ]
    .join("\r\n")
}

fn is_call(n: &str, v: &Value, call_id: &str) -> bool {
    n == "group_call" && v["call_id"].as_str() == Some(call_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn group_calls() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let url = server();
    let (ana, bob, cris, dan) = (Client::new("ana"), Client::new("bob"), Client::new("cris"), Client::new("dan"));
    let mut acc: Vec<AccountInfo> = Vec::new();
    for c in [&ana, &bob, &cris, &dan] {
        let u = url.clone();
        let r = c.core.run(move |i| async move { i.register(&u, "correct horse battery", "test device").await }).await.unwrap();
        acc.push(r.account);
        c.wait_event("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
    }
    let (a, b, c, d) = (acc[0].clone(), acc[1].clone(), acc[2].clone(), acc[3].clone());

    // Ana's group with Bob and Cris; Dan is not in it.
    for number in [b.number.clone(), c.number.clone()] {
        ana.core.run(move |i| async move { i.add_contact_by_number(&number, None).await }).await.unwrap();
    }
    let members = vec![b.account_id.clone(), c.account_id.clone()];
    let req: CreateGroupRequest = serde_json::from_value(json!({ "name": "Call team", "member_account_ids": members })).unwrap();
    let group = ana.core.run(move |i| async move { i.create_group(req).await }).await.unwrap();
    let gid = group.group_id.clone().unwrap();
    let mut convs = Vec::new();
    for cl in [&bob, &cris] {
        let conv = cl.wait_event("group conv", |n, v| n == "conversation_updated" && v["title"] == "Call team").await;
        let id = conv["id"].as_str().unwrap().to_string();
        let id2 = id.clone();
        cl.core.run(move |i| async move { i.accept_conversation(&id2).await }).await.unwrap();
        convs.push(id);
    }
    let (bob_conv, cris_conv) = (convs[0].clone(), convs[1].clone());
    // The members' sender keys reach everyone (group calls are announced with them).
    let bid = bob_conv.clone();
    let m: SendMessageRequest = serde_json::from_value(json!({ "conversation_id": bid, "text": "hi from bob" })).unwrap();
    bob.core.run(move |i| async move { i.send_message(m).await }).await.unwrap();
    ana.wait_event("bob's message", |n, v| n == "message" && v["message"]["text"] == "hi from bob").await;
    // --- the group of a call that a person is added to -----------------------------------
    // The same people as "Call team": that group is used again, whatever the order, and no
    // other group appears. With Dan instead of Cris there is none yet: one is created.
    let ids = vec![c.account_id.clone(), b.account_id.clone()];
    let req: CallGroupRequest = serde_json::from_value(json!({ "account_ids": ids, "name": "ignored" })).unwrap();
    let same = ana.core.run(move |i| async move { i.group_for_call(req).await }).await.unwrap();
    assert_eq!(same.id, group.id, "a group with exactly these members is used again");
    assert_eq!(same.title, "Call team");
    let number = d.number.clone();
    ana.core.run(move |i| async move { i.add_contact_by_number(&number, None).await }).await.unwrap();
    let ids = vec![b.account_id.clone(), d.account_id.clone()];
    let req: CallGroupRequest = serde_json::from_value(json!({ "account_ids": ids, "name": "Bob, Dan" })).unwrap();
    let other = ana.core.run(move |i| async move { i.group_for_call(req).await }).await.unwrap();
    assert_ne!(other.id, group.id, "other people: another group");
    assert_eq!(other.title, "Bob, Dan");
    let ids = vec![d.account_id.clone(), b.account_id.clone()];
    let req: CallGroupRequest = serde_json::from_value(json!({ "account_ids": ids, "name": "again" })).unwrap();
    let again = ana.core.run(move |i| async move { i.group_for_call(req).await }).await.unwrap();
    assert_eq!(again.id, other.id, "asked twice: one group");
    // One other person is a one-to-one call, not a group.
    let req: CallGroupRequest = serde_json::from_value(json!({ "account_ids": [b.account_id.clone()], "name": "x" })).unwrap();
    assert!(ana.core.run(move |i| async move { i.group_for_call(req).await }).await.is_err());
    // Ana leaves that second group again: Dan stays outside every call below.
    let oid = other.id.clone();
    ana.core.run(move |i| async move { i.leave_group(&oid).await }).await.unwrap();

    // Cris muted the group: the call does not ring there, it only shows as in progress.
    let patch: ConversationSettingsPatch = serde_json::from_value(json!({ "conversation_id": cris_conv, "muted_until": -1 })).unwrap();
    cris.core.run(move |i| async move { i.set_conversation_settings(patch).await }).await.unwrap();

    // --- ring: members only --------------------------------------------------------------
    let conv = group.id.clone();
    let info = ana
        .core
        .run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: conv, video: false, sfu: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    let call_id = info.call_id.clone();
    assert!(info.joined);
    assert_eq!(info.participants.len(), 1);
    let cid = call_id.clone();
    let rung = bob.wait_event("ring", move |n, v| is_call(n, v, &cid) && v["ringing"] == true).await;
    assert_eq!(rung["started_by"], a.account_id.as_str());
    assert_eq!(rung["participants"].as_array().unwrap().len(), 1);
    let cid = call_id.clone();
    let muted = cris.wait_event("call in progress", move |n, v| is_call(n, v, &cid)).await;
    assert_eq!(muted["ringing"], false, "a muted group must not ring");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!dan.saw(|n, _| n == "group_call"), "a non-member must not hear of the call");
    // The state can be asked for (banner when the conversation is opened).
    let bc = bob_conv.clone();
    let st = bob.core.run(move |i| async move { i.group_call_state(&bc) }).await.unwrap().expect("call in progress");
    assert_eq!(st.call_id, call_id);

    // --- non-members are dropped ---------------------------------------------------------
    // Dan forges a join (and a pairwise offer) for the group straight to Ana.
    let forged = |kind: &str, data: Value, target: Option<u32>| {
        Content::Call(CallSignal { call_id: call_id.clone(), kind: kind.into(), data, target_device: target, group_id: Some(gid.clone()) })
    };
    let (join, offer) = (
        forged("group_join", json!({ "ring": true }), None),
        forged("group_offer", json!({ "sdp": offer_sdp() }), Some(a.device_id)),
    );
    let to = a.account_id.clone();
    dan.core
        .run(move |i| async move {
            i.send_to_account(&to, &join, false).await?;
            i.send_to_account(&to, &offer, false).await
        })
        .await
        .unwrap();
    // A non-member cannot use the group call commands either.
    let dan_conv = dan
        .core
        .run({
            let n = a.number.clone();
            move |i| async move {
                let ct = i.add_contact_by_number(&n, None).await?;
                i.open_direct_conversation(&ct.account_id).await
            }
        })
        .await
        .unwrap();
    let dc = dan_conv.id.clone();
    let err = dan
        .core
        .run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: dc, video: false, sfu: false, sfu_capable: false, ..Default::default() }).await })
        .await;
    assert!(err.is_err(), "a direct conversation has no group call");

    // --- Bob joins; the pair offer rule ---------------------------------------------------
    let (bc, cid) = (bob_conv.clone(), call_id.clone());
    let joined = bob
        .core
        .run(move |i| async move { i.group_call_join(GroupCallJoinRequest { conversation_id: bc, call_id: cid, video: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    assert_eq!(joined.participants.len(), 2);
    let cid = call_id.clone();
    let bob_acc = b.account_id.clone();
    ana.wait_event("bob in the call", move |n, v| {
        is_call(n, v, &cid) && v["participants"].as_array().unwrap().iter().any(|p| p["account_id"] == bob_acc.as_str())
    })
    .await;
    // Dan's forged signals left no trace at Ana.
    let dan_acc = d.account_id.clone();
    assert!(
        !ana.saw(|n, v| (n == "group_call" && v["participants"].to_string().contains(&dan_acc))
            || (n == "group_call_signal" && v["account_id"] == dan_acc.as_str())),
        "signals from a non-member must be dropped"
    );

    // Who offers: the smaller (account, device).
    let ana_key = (a.account_id.clone(), a.device_id);
    let bob_key = (b.account_id.clone(), b.device_id);
    let ((small, small_conv, small_key), (large, large_conv, large_key)) = if ana_key < bob_key {
        ((&ana, group.id.clone(), ana_key), (&bob, bob_conv.clone(), bob_key))
    } else {
        ((&bob, bob_conv.clone(), bob_key), (&ana, group.id.clone(), ana_key))
    };
    let signal_req = |conv: &str, to: &(String, u32), kind: &str| GroupCallSignalRequest {
        conversation_id: conv.to_string(),
        call_id: call_id.clone(),
        account_id: to.0.clone(),
        device_id: to.1,
        kind: kind.into(),
        data: json!({ "sdp": offer_sdp() }),
    };
    // The larger side may not offer (refused locally)...
    let req = signal_req(&large_conv, &small_key, "offer");
    assert!(large.core.run(move |i| async move { i.group_call_signal(req).await }).await.is_err());
    // ...and an offer it sends anyway is dropped by the receiver.
    let rogue = Content::Call(CallSignal {
        call_id: call_id.clone(),
        kind: "group_offer".into(),
        data: json!({ "sdp": offer_sdp() }),
        target_device: Some(small_key.1),
        group_id: Some(gid.clone()),
    });
    let to = small_key.0.clone();
    large.core.run(move |i| async move { i.send_to_account(&to, &rogue, false).await }).await.unwrap();
    // The smaller side offers; the larger one gets it.
    let req = signal_req(&small_conv, &large_key, "offer");
    small.core.run(move |i| async move { i.group_call_signal(req).await }).await.unwrap();
    let small_acc = small_key.0.clone();
    let got = large
        .wait_event("pair offer", move |n, v| n == "group_call_signal" && v["kind"] == "offer" && v["account_id"] == small_acc.as_str())
        .await;
    assert_eq!(got["call_id"], call_id.as_str());
    tokio::time::sleep(Duration::from_secs(2)).await;
    let large_acc = large_key.0.clone();
    assert!(
        !small.saw(|n, v| n == "group_call_signal" && v["kind"] == "offer" && v["account_id"] == large_acc.as_str()),
        "an offer from the larger device must be dropped"
    );
    // A muted member that did not join never got a pairwise signal either.
    assert!(!cris.saw(|n, _| n == "group_call_signal"));

    // --- in the call: hands, reactions, a request to mute ------------------------------------
    let (ana_key, bob_key) = ((a.account_id.clone(), a.device_id), (b.account_id.clone(), b.device_id));
    let action = |conv: &str, to: &(String, u32), kind: &str, data: Value| GroupCallSignalRequest {
        conversation_id: conv.to_string(),
        call_id: call_id.clone(),
        account_id: to.0.clone(),
        device_id: to.1,
        kind: kind.into(),
        data,
    };
    let req = action(&bob_conv, &bob_key, "hand", json!({ "up": true }));
    bob.core.run(move |i| async move { i.group_call_signal(req).await }).await.unwrap();
    let (cid, bob_acc) = (call_id.clone(), b.account_id.clone());
    ana.wait_event("bob's hand", move |n, v| {
        is_call(n, v, &cid) && v["participants"].as_array().unwrap().iter().any(|p| p["account_id"] == bob_acc.as_str() && p["hand"].is_i64())
    })
    .await;
    let req = action(&bob_conv, &bob_key, "react", json!({ "emoji": "👏" }));
    bob.core.run(move |i| async move { i.group_call_signal(req).await }).await.unwrap();
    let bob_acc = b.account_id.clone();
    ana.wait_event("bob's reaction", move |n, v| n == "group_call_signal" && v["kind"] == "react" && v["account_id"] == bob_acc.as_str() && v["data"]["emoji"] == "👏")
        .await;
    let req = action(&bob_conv, &bob_key, "react", json!({ "emoji": "not one" }));
    assert!(bob.core.run(move |i| async move { i.group_call_signal(req).await }).await.is_err(), "a reaction is one emoji");
    let req = action(&bob_conv, &ana_key, "mute", json!({ "anything": "dropped" }));
    bob.core.run(move |i| async move { i.group_call_signal(req).await }).await.unwrap();
    let bob_acc = b.account_id.clone();
    let mute = ana.wait_event("asked to mute", move |n, v| n == "group_call_signal" && v["kind"] == "mute" && v["account_id"] == bob_acc.as_str()).await;
    assert_eq!(mute["data"], json!({}));

    // --- removing someone from the call: group admins only ------------------------------------
    // Bob is no admin: refused here, and a removal he sends anyway is dropped by Ana.
    let req = action(&bob_conv, &ana_key, "remove", Value::Null);
    assert!(bob.core.run(move |i| async move { i.group_call_signal(req).await }).await.is_err());
    let rogue = Content::Call(CallSignal {
        call_id: call_id.clone(),
        kind: "group_remove".into(),
        data: json!({ "account_id": a.account_id }),
        target_device: None,
        group_id: Some(gid.clone()),
    });
    let to = a.account_id.clone();
    bob.core.run(move |i| async move { i.send_to_account(&to, &rogue, false).await }).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let ac = group.id.clone();
    let st = ana.core.run(move |i| async move { i.group_call_state(&ac) }).await.unwrap().expect("call in progress");
    assert!(st.joined && !st.removed, "a removal from someone who is not an admin is ignored");
    assert!(st.can_remove, "Ana made the group");
    // Ana, the group's admin, takes Bob out: his device leaves and may not come back.
    let req = action(&group.id, &bob_key, "remove", Value::Null);
    ana.core.run(move |i| async move { i.group_call_signal(req).await }).await.unwrap();
    let ana_acc = a.account_id.clone();
    let removal = bob
        .wait_event("removed", move |n, v| n == "group_call_signal" && v["kind"] == "remove" && v["account_id"] == ana_acc.as_str())
        .await;
    assert_eq!(removal["data"]["account_id"], b.account_id.as_str());
    let cid = call_id.clone();
    bob.wait_event("out of the call", move |n, v| is_call(n, v, &cid) && v["joined"] == false && v["removed"] == true).await;
    // An app from before removals does not know `group_remove`. What it does know reached
    // Bob's device too, and first: a hangup of its connection to Ana's device, which such an
    // app closes (it is given to the interface as from any participant of the call).
    let (ana_acc, cid) = (a.account_id.clone(), call_id.clone());
    let pos = move |kind: &'static str| {
        let (ana_acc, cid) = (ana_acc.clone(), cid.clone());
        move |n: &str, v: &Value| n == "group_call_signal" && v["kind"] == kind && v["account_id"] == ana_acc.as_str() && v["call_id"] == cid.as_str()
    };
    let hangup = bob.wait_event("hangup for an older app", pos("hangup")).await;
    assert_eq!((hangup["device_id"].as_u64(), hangup["data"].clone()), (Some(a.device_id as u64), json!({ "reason": "removed" })));
    {
        let events = bob.events.0.lock().unwrap();
        let at = |kind: &'static str| events.iter().position(|(n, v)| pos(kind)(n, v)).unwrap();
        assert!(at("hangup") < at("remove"), "the hangup comes before the removal");
    }
    let (bc, cid) = (bob_conv.clone(), call_id.clone());
    let again = bob
        .core
        .run(move |i| async move { i.group_call_join(GroupCallJoinRequest { conversation_id: bc, call_id: cid, video: false, sfu_capable: false, ..Default::default() }).await })
        .await;
    assert!(again.is_err(), "a removed participant does not join the same call again");

    // --- leaving ends the call, with a history entry -----------------------------------------
    let bc = bob_conv.clone();
    bob.core.run(move |i| async move { i.group_call_leave(&bc) }).await.unwrap();
    let ac = group.id.clone();
    ana.core.run(move |i| async move { i.group_call_leave(&ac) }).await.unwrap();
    for cl in [&ana, &bob, &cris] {
        let cid = call_id.clone();
        cl.wait_event("call over", move |n, v| is_call(n, v, &cid) && v["ended"] == true).await;
        cl.wait_event("history entry", |n, v| n == "message" && v["message"]["system"]["type"] == "group_call").await;
    }
    let entry = bob.wait_event("history entry", |n, v| n == "message" && v["message"]["system"]["type"] == "group_call").await;
    let value: Value = serde_json::from_str(entry["message"]["system"]["value"].as_str().unwrap()).unwrap();
    assert_eq!(value["joined"], true);
    let entry = cris.wait_event("history entry", |n, v| n == "message" && v["message"]["system"]["type"] == "group_call").await;
    let value: Value = serde_json::from_str(entry["message"]["system"]["value"].as_str().unwrap()).unwrap();
    assert_eq!(value["joined"], false);
}

fn own_keys(c: &Client) -> Vec<Value> {
    c.events.0.lock().unwrap().iter().filter(|(n, v)| n == "group_call_key" && v["me"] == true).map(|(_, v)| v.clone()).collect()
}

fn keys_from(c: &Client, account: &str) -> Vec<Value> {
    c.events.0.lock().unwrap().iter().filter(|(n, v)| n == "group_call_key" && v["account_id"] == account && v["me"] == false).map(|(_, v)| v.clone()).collect()
}

/// Large calls through the media server (needs a server with CHATAPP_SFU_URL; skipped
/// otherwise): the call is marked as such everywhere, an app that cannot encrypt frames does
/// not get in, every participant's key reaches the others pairwise, a newcomer gets a ratcheted
/// key that nobody else is sent, and a departure gives everyone left a new key under the next
/// index (the one who left gets nothing).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn large_call_keys() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let url = server();
    let (ana, bob, cris) = (Client::new("ana"), Client::new("bob"), Client::new("cris"));
    let mut acc: Vec<AccountInfo> = Vec::new();
    for c in [&ana, &bob, &cris] {
        let u = url.clone();
        let r = c.core.run(move |i| async move { i.register(&u, "correct horse battery", "test device").await }).await.unwrap();
        acc.push(r.account);
        c.wait_event("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
    }
    let (a, b, c) = (acc[0].clone(), acc[1].clone(), acc[2].clone());
    for number in [b.number.clone(), c.number.clone()] {
        ana.core.run(move |i| async move { i.add_contact_by_number(&number, None).await }).await.unwrap();
    }
    let members = vec![b.account_id.clone(), c.account_id.clone()];
    let req: CreateGroupRequest = serde_json::from_value(json!({ "name": "Big room", "member_account_ids": members })).unwrap();
    let group = ana.core.run(move |i| async move { i.create_group(req).await }).await.unwrap();
    let mut convs = Vec::new();
    for cl in [&bob, &cris] {
        let conv = cl.wait_event("group conv", |n, v| n == "conversation_updated" && v["title"] == "Big room").await;
        let id = conv["id"].as_str().unwrap().to_string();
        let id2 = id.clone();
        cl.core.run(move |i| async move { i.accept_conversation(&id2).await }).await.unwrap();
        convs.push(id);
    }
    let (bob_conv, cris_conv) = (convs[0].clone(), convs[1].clone());
    for (cl, conv, text) in [(&bob, bob_conv.clone(), "hi from bob"), (&cris, cris_conv.clone(), "hi from cris")] {
        let m: SendMessageRequest = serde_json::from_value(json!({ "conversation_id": conv, "text": text })).unwrap();
        cl.core.run(move |i| async move { i.send_message(m).await }).await.unwrap();
        ana.wait_event("message", move |n, v| n == "message" && v["message"]["text"] == text).await;
    }

    let conv = group.id.clone();
    let info = ana
        .core
        .run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: conv, video: true, sfu: true, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    if !info.sfu {
        eprintln!("the server has no media server (CHATAPP_SFU_URL), skipping");
        return;
    }
    let call_id = info.call_id.clone();
    assert_eq!(info.max_participants, chat_core::engine::SFU_MAX_PARTICIPANTS);
    // Ana's own key, and the way to the media server.
    let first = ana.wait_event("own key", |n, v| n == "group_call_key" && v["me"] == true).await;
    let conv = group.id.clone();
    let access = ana.core.run(move |i| async move { i.group_call_sfu(&conv).await }).await.unwrap();
    assert!(!access.token.is_empty());
    assert_eq!(first["tag"], access.tag.as_str());

    // Bob sees a large call; without frame encryption he cannot join it.
    let cid = call_id.clone();
    let seen = bob.wait_event("large call", move |n, v| is_call(n, v, &cid) && v["sfu"] == true).await;
    assert!(seen["participants"][0]["tag"].is_string());
    let (bc, cid) = (bob_conv.clone(), call_id.clone());
    let refused = bob
        .core
        .run(move |i| async move { i.group_call_join(GroupCallJoinRequest { conversation_id: bc, call_id: cid, video: false, sfu_capable: false, ..Default::default() }).await })
        .await;
    assert!(refused.is_err(), "no clear media to the media server");
    let (bc, cid) = (bob_conv.clone(), call_id.clone());
    bob.core
        .run(move |i| async move { i.group_call_join(GroupCallJoinRequest { conversation_id: bc, call_id: cid, video: false, sfu_capable: true, ..Default::default() }).await })
        .await
        .unwrap();
    // Keys both ways, pairwise.
    let a_id = a.account_id.clone();
    let got = bob.wait_event("ana's key", move |n, v| n == "group_call_key" && v["account_id"] == a_id.as_str() && v["me"] == false).await;
    assert_eq!(got["key"], first["key"], "the first participant's key as it was (nobody had it before)");
    assert_eq!(got["tag"], first["tag"]);
    let b_id = b.account_id.clone();
    ana.wait_event("bob's key", move |n, v| n == "group_call_key" && v["account_id"] == b_id.as_str()).await;

    // Cris joins: Ana ratchets (same index, new material) and only Cris is sent it.
    let (cc, cid) = (cris_conv.clone(), call_id.clone());
    cris.core
        .run(move |i| async move { i.group_call_join(GroupCallJoinRequest { conversation_id: cc, call_id: cid, video: false, sfu_capable: true, ..Default::default() }).await })
        .await
        .unwrap();
    let a_id = a.account_id.clone();
    let to_cris = cris.wait_event("ana's key", move |n, v| n == "group_call_key" && v["account_id"] == a_id.as_str()).await;
    let ratcheted = own_keys(&ana).last().cloned().unwrap();
    assert_eq!(ratcheted["index"], first["index"]);
    assert_ne!(ratcheted["key"], first["key"]);
    assert_eq!(to_cris["key"], ratcheted["key"]);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(keys_from(&bob, &a.account_id).len(), 1, "Bob ratchets on his own");

    // Cris leaves: a new key under the next index for Bob, nothing for Cris.
    let cc = cris_conv.clone();
    cris.core.run(move |i| async move { i.group_call_leave(&cc) }).await.unwrap();
    let a_id = a.account_id.clone();
    let next_index = (first["index"].as_u64().unwrap() + 1) % 16;
    let rotated = bob
        .wait_event("rotated key", move |n, v| n == "group_call_key" && v["account_id"] == a_id.as_str() && v["index"] == next_index)
        .await;
    // Ana's app is told to use it once it went out to Bob (not before), and waits a moment more.
    let own = ana.wait_event("own rotated key", move |n, v| n == "group_call_key" && v["me"] == true && v["index"] == next_index).await;
    assert_eq!(own["key"], rotated["key"]);
    assert!(own["switch_in_ms"].as_i64().unwrap() > 0, "the sender waits before using it");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(keys_from(&cris, &a.account_id).iter().all(|k| k["index"] != next_index), "the one who left gets no new key");
}
