//! Scheduled conferences end to end against a real server (engine/conferences.rs,
//! engine/recordings.rs, the recording state of engine/group_calls.rs):
//! creating one gives a link; whoever holds it previews and joins (nobody is picked in
//! advance); the conference's call starts only once it opens; the recording rule is enforced
//! and everyone in the call, also who joins later, sees who records; a recording is stored
//! encrypted and can be sent to the conference's chat; the creator replaces the link, removes a
//! participant and cancels; the ninth person is refused.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8080 cargo test -p chat-core --test e2e_conferences -- --nocapture`

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::content::{Content, GroupChange, GroupControl};
use chat_core::engine::conferences::{Conference, CreateConferenceRequest, MAX_PEOPLE};
use chat_core::engine::invites::SetInviteRequest;
use chat_core::engine::recordings::{RecordingAppendRequest, RecordingBeginRequest, RecordingFinishRequest};
use chat_core::engine::{GroupCallJoinRequest, GroupCallRecordingRequest, GroupCallStartRequest};
use chat_core::error::ErrorCode;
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
    name: String,
    core: Core,
    events: Arc<Events>,
    account: AccountInfo,
    dir: tempfile::TempDir,
}

impl Client {
    async fn new(name: &str) -> Self {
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
        let c = Self { name: name.to_string(), core, events, account: r.account, dir };
        c.wait_event("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
        c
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

    /// The latest `group_call` event of a call.
    fn last_call(&self, call_id: &str) -> Option<Value> {
        self.events.0.lock().unwrap().iter().rev().find(|(n, v)| n == "group_call" && v["call_id"] == call_id).map(|(_, v)| v.clone())
    }

    /// Waits until the latest state of the call says so.
    async fn wait_call(&self, what: &str, call_id: &str, pred: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..300 {
            if let Some(v) = self.last_call(call_id).filter(|v| pred(v)) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}", self.name);
    }

    /// Waits until `account` is a member of the group that this client vouches for end to end
    /// (it proved it holds the link), not just one the server lists.
    async fn wait_attested(&self, what: &str, conv: &str, account: &str) {
        for _ in 0..300 {
            let c = conv.to_string();
            let info = self.core.run(move |i| async move { i.group_info(&c) }).await.unwrap();
            if info.members.iter().any(|m| m.account_id == account && m.verified) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}", self.name);
    }

    async fn join(&self, link: &str) -> chat_core::error::Result<chat_core::engine::invites::JoinResult> {
        let l = link.to_string();
        self.core.run(move |i| async move { i.join_group_by_link(&l).await }).await
    }

    /// What the server answers to a lookup of the link, as a modified client would read it.
    async fn raw_lookup(&self, link: &str) -> Value {
        let (token, _) = chat_core::crypto::invite_keys(&chat_core::engine::invites::parse_invite_link(link).unwrap());
        let body = serde_json::json!({ "token": chat_core::crypto::b64(token) });
        self.core.run(move |i| async move { i.session()?.api.post("/v1/invites/lookup", &body).await }).await.unwrap()
    }

    async fn is_attested(&self, gid: &str, account: &str) -> bool {
        let (g, a) = (gid.to_string(), account.to_string());
        self.core.run(move |i| async move { Ok(i.is_attested_member(&g, &a)) }).await.unwrap()
    }

    /// Waits until this client vouches (or no longer does) for `account` in the group.
    async fn wait_is_attested(&self, what: &str, gid: &str, account: &str, want: bool) {
        for _ in 0..300 {
            if self.is_attested(gid, account).await == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}", self.name);
    }

    /// The group's key as this device holds it (base64).
    async fn group_key(&self, gid: &str) -> String {
        let g = gid.to_string();
        let key: Vec<u8> = self
            .core
            .run(move |i| async move { Ok(i.db.borrow().conn.query_row("SELECT group_key FROM groups WHERE group_id = ?1", [g], |r| r.get(0)).unwrap()) })
            .await
            .unwrap();
        chat_core::crypto::b64(key)
    }

    /// Writes `to` directly; returns once it got it (what we sent it before was handled).
    async fn marker(&self, to: &Client, text: &str) {
        let (n, t) = (to.account.number.clone(), text.to_string());
        self.core
            .run(move |i| async move {
                let c = i.add_contact_by_number(&n, None).await?;
                let conv = i.open_direct_conversation(&c.account_id).await?;
                i.send_message(serde_json::from_value(json!({ "conversation_id": conv.id, "text": t })).unwrap()).await
            })
            .await
            .unwrap();
        to.wait_event("the marker", |n, v| n == "message" && v["message"]["text"] == text).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    async fn conference(&self, conv: &str) -> Option<Conference> {
        let c = conv.to_string();
        self.core.run(move |i| async move { i.get_conference(&c) }).await.unwrap()
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn recorders(call: &Value) -> Vec<String> {
    call["participants"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["recording"] == true)
        .map(|p| p["account_id"].as_str().unwrap().to_string())
        .collect()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conferences() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let ana = Client::new("ana").await;
    let bob = Client::new("bob").await;
    let cris = Client::new("cris").await;
    let dan = Client::new("dan").await;

    // --- create: a group of one, a link, the schedule --------------------------------------
    let starts = now_ms() + 5 * 60_000;
    let bad = CreateConferenceRequest { title: "x".into(), starts_at: starts, duration_min: 60, recording: "moderators".into() };
    assert!(ana.core.run(move |i| async move { i.create_conference(bad).await }).await.is_err(), "unknown recording rule");
    let past = CreateConferenceRequest { title: "x".into(), starts_at: starts - 86_400_000, duration_min: 60, recording: "none".into() };
    assert!(ana.core.run(move |i| async move { i.create_conference(past).await }).await.is_err(), "a start in the past");
    let req = CreateConferenceRequest { title: "Weekly sync".into(), starts_at: starts, duration_min: 45, recording: "creator".into() };
    let conf = ana.core.run(move |i| async move { i.create_conference(req).await }).await.unwrap();
    assert_eq!(conf.title, "Weekly sync");
    assert_eq!((conf.starts_at, conf.duration_min, conf.ends_at), (starts, 45, starts + 45 * 60_000));
    assert_eq!(conf.recording, "creator");
    assert!(conf.mine && conf.can_record && !conf.cancelled);
    assert_eq!(conf.state, "open", "it opens 15 minutes before the start");
    assert_eq!((conf.member_count, conf.max_people), (1, MAX_PEOPLE));
    let link = conf.link.clone().expect("the creator has the link");
    assert!(link.starts_with("chatapp://join/"));
    let listed = ana.core.run(|i| async move { i.list_conferences() }).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].conversation_id, conf.conversation_id);
    // It is a group like any other for the rest of the app, with the conference attached.
    let cid = conf.conversation_id.clone();
    let info = ana.core.run(move |i| async move { i.group_info(&cid) }).await.unwrap();
    assert_eq!(info.conference.as_ref().map(|c| c.starts_at), Some(starts));
    assert!(info.settings.only_admins_edit, "participants cannot rewrite the conference");

    // --- whoever has the link previews and joins ---------------------------------------------
    let l = link.clone();
    let preview = bob.core.run(move |i| async move { i.preview_group_invite(&l).await }).await.unwrap();
    assert_eq!(preview.name, "Weekly sync");
    assert!(!preview.is_member && !preview.approval);
    let pc = preview.conference.expect("the link says it is a conference");
    assert_eq!((pc.starts_at, pc.duration_min, pc.recording.as_str()), (starts, 45, "creator"));
    assert!(!pc.full && !pc.ended && !pc.cancelled);
    let joined = bob.join(&link).await.unwrap();
    assert_eq!(joined.status, "joined");
    let bob_conv = joined.conversation_id.clone().unwrap();
    let bc = bob.conference(&bob_conv).await.expect("bob sees the conference");
    assert_eq!((bc.title.as_str(), bc.starts_at, bc.recording.as_str()), ("Weekly sync", starts, "creator"));
    assert!(!bc.mine && !bc.can_record, "only the creator records");
    assert!(bc.link.is_none(), "participants do not hand out the link");
    assert_eq!(bob.core.run(|i| async move { i.list_conferences() }).await.unwrap().len(), 1);
    // Ana learns of Bob from his proof of the link (not from the server's list).
    ana.wait_attested("bob joined", &conf.conversation_id, &bob.account.account_id).await;

    // --- replacing the link: the old one stops working ----------------------------------------
    let req = SetInviteRequest { conversation_id: conf.conversation_id.clone(), enabled: true, approval: None, reset: true };
    let info = ana.core.run(move |i| async move { i.set_group_invite(req).await }).await.unwrap();
    let new_link = info.conference.as_ref().and_then(|c| c.link.clone()).expect("a new link");
    assert_ne!(new_link, link);
    assert!(cris.join(&link).await.is_err(), "the replaced link lets nobody in");
    let l = new_link.clone();
    let preview = cris.core.run(move |i| async move { i.preview_group_invite(&l).await }).await.unwrap();
    assert!(preview.conference.is_some(), "the new link still says it is a conference");
    let link = new_link;

    // --- the call, and who records ------------------------------------------------------------
    let conv = conf.conversation_id.clone();
    let call = ana
        .core
        .run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: conv, video: false, sfu: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    let call_id = call.call_id.clone();
    assert_eq!(call.recording_rule.as_deref(), Some("creator"));
    assert!(call.can_record);
    bob.wait_call("ring", &call_id, |v| v["ringing"] == true).await;
    let (bc, cid) = (bob_conv.clone(), call_id.clone());
    let info = bob
        .core
        .run(move |i| async move { i.group_call_join(GroupCallJoinRequest { conversation_id: bc, call_id: cid, video: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    assert!(!info.can_record);
    ana.wait_call("bob in the call", &call_id, |v| v["participants"].as_array().unwrap().len() == 2).await;
    // Bob may not record: refused before anything is announced or stored.
    let req = GroupCallRecordingRequest { conversation_id: bob_conv.clone(), on: true, notice: None };
    let err = bob.core.run(move |i| async move { i.group_call_recording(req).await }).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::RecordingNotAllowed);
    let req = RecordingBeginRequest { conversation_id: bob_conv.clone(), mime: "audio/webm".into(), video: false };
    let err = bob.core.run(move |i| async move { i.recording_begin(req) }).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::RecordingNotAllowed);
    // Ana cannot store a recording before the call was told.
    let req = RecordingBeginRequest { conversation_id: conf.conversation_id.clone(), mime: "audio/webm".into(), video: false };
    assert!(ana.core.run(move |i| async move { i.recording_begin(req) }).await.is_err(), "announce first");
    let req = GroupCallRecordingRequest { conversation_id: conf.conversation_id.clone(), on: true, notice: Some("Recording started".into()) };
    let info = ana.core.run(move |i| async move { i.group_call_recording(req).await }).await.unwrap();
    assert!(info.participants.iter().any(|p| p.me && p.recording));
    let seen = bob.wait_call("ana records", &call_id, |v| !recorders(v).is_empty()).await;
    assert_eq!(recorders(&seen), vec![ana.account.account_id.clone()]);
    // The chat says so too (what a client from before recording would see).
    bob.wait_event("recording notice", |n, v| n == "message" && v["message"]["text"] == "Recording started").await;

    // Someone who joins later sees it as well.
    let joined = cris.join(&link).await.unwrap();
    let cris_conv = joined.conversation_id.clone().unwrap();
    ana.wait_attested("cris joined", &conf.conversation_id, &cris.account.account_id).await;
    // The people in the call tell the newcomer that it is on (no waiting for a heartbeat), so
    // she joins it instead of starting a second call.
    cris.wait_call("the call in progress", &call_id, |v| v["joined"] == false).await;
    let cc = cris_conv.clone();
    let info = cris
        .core
        .run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: cc, video: false, sfu: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    assert_eq!(info.call_id, call_id, "starting while a call is on joins it");
    let seen = cris.wait_call("the latecomer sees who records", &call_id, |v| !recorders(v).is_empty()).await;
    assert_eq!(recorders(&seen), vec![ana.account.account_id.clone()]);

    // --- the recording: encrypted at rest, sent to the chat -----------------------------------
    let req = RecordingBeginRequest { conversation_id: conf.conversation_id.clone(), mime: "audio/webm;codecs=opus".into(), video: false };
    let rec = ana.core.run(move |i| async move { i.recording_begin(req) }).await.unwrap();
    assert_eq!((rec.state.as_str(), rec.mime.as_str(), rec.title.as_str()), ("recording", "audio/webm", "Weekly sync"));
    let marker = b"PLAINTEXT-RECORDING-MARKER-0123456789";
    let mut expected = Vec::new();
    for piece in 0..3u8 {
        let mut data = vec![piece; 50_000];
        data.extend_from_slice(marker);
        expected.extend_from_slice(&data);
        let req = RecordingAppendRequest { id: rec.id.clone(), data_base64: chat_core::crypto::b64(&data) };
        ana.core.run(move |i| async move { i.recording_append(req).await }).await.unwrap();
    }
    let on_disk = |dir: &std::path::Path| -> Vec<Vec<u8>> {
        std::fs::read_dir(dir.join("recordings")).unwrap().flatten().map(|e| std::fs::read(e.path()).unwrap()).collect()
    };
    let has_marker = |files: &[Vec<u8>]| files.iter().any(|f| f.windows(marker.len()).any(|w| w == marker));
    let pieces = on_disk(ana.dir.path());
    assert_eq!(pieces.len(), 3);
    assert!(!has_marker(&pieces), "pieces are encrypted on disk");
    let req = RecordingFinishRequest { id: rec.id.clone(), duration_ms: 12_000 };
    let done = ana.core.run(move |i| async move { i.recording_finish(req).await }).await.unwrap();
    assert_eq!((done.state.as_str(), done.size, done.duration_ms), ("ready", expected.len() as u64, 12_000));
    let files = on_disk(ana.dir.path());
    assert_eq!(files.len(), 1, "the pieces became one file");
    assert!(!has_marker(&files), "the recording is encrypted on disk");
    let path = done.path.clone().unwrap();
    let back = ana.core.run(move |i| async move { i.read_media_file(std::path::Path::new(&path)).await }).await.unwrap();
    assert_eq!(back, expected);
    let list = ana.core.run(|i| async move { i.recordings_list(None) }).await.unwrap();
    assert_eq!(list.len(), 1);
    // Sent to the conference's chat: Bob gets the file.
    let id = rec.id.clone();
    let sent = ana.core.run(move |i| async move { i.recording_send(&id).await }).await.unwrap();
    assert_eq!(sent.attachments.len(), 1);
    let got = bob
        .wait_event("the recording in the chat", |n, v| {
            n == "message" && v["message"]["attachments"][0]["file_name"].as_str().is_some_and(|f| f.starts_with("conference-"))
        })
        .await;
    assert_eq!(got["message"]["attachments"][0]["size"], expected.len());
    // Deleting removes the file.
    let id = rec.id.clone();
    ana.core.run(move |i| async move { i.recording_delete(&id) }).await.unwrap();
    assert!(on_disk(ana.dir.path()).is_empty());

    // Ana stops: the mark goes away for everyone.
    let req = GroupCallRecordingRequest { conversation_id: conf.conversation_id.clone(), on: false, notice: None };
    ana.core.run(move |i| async move { i.group_call_recording(req).await }).await.unwrap();
    bob.wait_call("nobody records", &call_id, |v| recorders(v).is_empty()).await;
    cris.wait_call("nobody records", &call_id, |v| recorders(v).is_empty()).await;
    // Everyone leaves.
    for (cl, conv) in [(&cris, cris_conv.clone()), (&bob, bob_conv.clone()), (&ana, conf.conversation_id.clone())] {
        cl.core.run(move |i| async move { i.group_call_leave(&conv) }).await.unwrap();
    }
    ana.wait_call("call over", &call_id, |v| v["ended"] == true).await;

    // --- the limit: eight people, the ninth is refused ----------------------------------------
    let mut extra = Vec::new();
    for n in 0..(MAX_PEOPLE - 3) {
        let c = Client::new(&format!("guest{n}")).await;
        assert_eq!(c.join(&link).await.unwrap().status, "joined");
        extra.push(c);
    }
    let l = link.clone();
    let preview = dan.core.run(move |i| async move { i.preview_group_invite(&l).await }).await.unwrap();
    assert_eq!(preview.member_count, MAX_PEOPLE as i64);
    assert!(preview.conference.as_ref().unwrap().full);
    assert_eq!(dan.join(&link).await.unwrap_err().code, ErrorCode::ConferenceFull);

    // --- removing a participant: the link stays, the removed one cannot come back --------------
    let (conv, acc) = (conf.conversation_id.clone(), bob.account.account_id.clone());
    let info = ana.core.run(move |i| async move { i.remove_group_member(&conv, &acc).await }).await.unwrap();
    assert_eq!(info.member_count, MAX_PEOPLE - 1);
    assert_eq!(info.conference.as_ref().and_then(|c| c.link.clone()).as_deref(), Some(link.as_str()), "the conference keeps its link");
    assert_eq!(bob.join(&link).await.unwrap_err().code, ErrorCode::Banned);
    // There is room again: Dan gets in, and reads the conference with the group's new key.
    let joined = dan.join(&link).await.unwrap();
    assert_eq!(joined.status, "joined");
    let dan_conv = joined.conversation_id.clone().unwrap();
    assert_eq!(dan.conference(&dan_conv).await.map(|c| c.title), Some("Weekly sync".to_string()));

    // --- a conference that has not opened yet --------------------------------------------------
    let later = now_ms() + 2 * 86_400_000;
    let req = CreateConferenceRequest { title: "Next week".into(), starts_at: later, duration_min: 30, recording: "none".into() };
    let conf2 = ana.core.run(move |i| async move { i.create_conference(req).await }).await.unwrap();
    assert_eq!(conf2.state, "upcoming");
    assert!(!conf2.can_record, "\"none\" lets nobody record, not even the creator");
    let joined = cris.join(conf2.link.as_deref().unwrap()).await.unwrap();
    assert_eq!(joined.status, "joined", "people can sign up long before");
    let cc2 = joined.conversation_id.clone().unwrap();
    let c2 = cc2.clone();
    let err = cris
        .core
        .run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: c2, video: false, sfu: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ConferenceNotOpen);
    // The creator can open the room early (to try it); nobody records under "none".
    let conv = conf2.conversation_id.clone();
    let call2 = ana
        .core
        .run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: conv, video: false, sfu: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    assert_eq!(call2.recording_rule.as_deref(), Some("none"));
    let req = GroupCallRecordingRequest { conversation_id: conf2.conversation_id.clone(), on: true, notice: None };
    let err = ana.core.run(move |i| async move { i.group_call_recording(req).await }).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::RecordingNotAllowed);
    let conv = conf2.conversation_id.clone();
    ana.core.run(move |i| async move { i.group_call_leave(&conv) }).await.unwrap();
    assert_eq!(ana.core.run(|i| async move { i.list_conferences() }).await.unwrap().len(), 2);

    // --- cancelling ---------------------------------------------------------------------------
    let conv = conf2.conversation_id.clone();
    let cancelled = ana.core.run(move |i| async move { i.cancel_conference(&conv).await }).await.unwrap();
    assert!(cancelled.cancelled && cancelled.link.is_none());
    assert_eq!(cancelled.state, "cancelled");
    // A participant may not cancel.
    let conv = dan_conv.clone();
    assert!(dan.core.run(move |i| async move { i.cancel_conference(&conv).await }).await.is_err());
    // Cris is told, sees it cancelled and cannot start the call; the link is dead.
    cris.wait_event("cancelled", |n, v| n == "message" && v["message"]["system"]["type"] == "conference_cancelled").await;
    assert!(cris.conference(&cc2).await.unwrap().cancelled);
    let c2 = cc2.clone();
    let err = cris
        .core
        .run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: c2, video: false, sfu: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ConferenceCancelled);
    assert!(bob.join(conf2.link.as_deref().unwrap()).await.is_err(), "a cancelled conference's link lets nobody in");

    // --- an ordinary group call is never recorded ----------------------------------------------
    let n = bob.account.number.clone();
    ana.core.run(move |i| async move { i.add_contact_by_number(&n, None).await }).await.unwrap();
    let req: CreateGroupRequest =
        serde_json::from_value(json!({ "name": "Plain group", "member_account_ids": [bob.account.account_id.clone()] })).unwrap();
    let group = ana.core.run(move |i| async move { i.create_group(req).await }).await.unwrap();
    let conv = group.id.clone();
    let call3 = ana
        .core
        .run(move |i| async move { i.group_call_start(GroupCallStartRequest { conversation_id: conv, video: false, sfu: false, sfu_capable: false, ..Default::default() }).await })
        .await
        .unwrap();
    assert!(call3.recording_rule.is_none() && !call3.can_record);
    let req = GroupCallRecordingRequest { conversation_id: group.id.clone(), on: true, notice: None };
    let err = ana.core.run(move |i| async move { i.group_call_recording(req).await }).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::RecordingNotAllowed);
    drop(extra);
}

/// A conference keeps its link when somebody is removed. The removed account gets no blob from
/// the server any more; should it learn the group's new key some other way, no member takes its
/// announcement that it joined with the link, until an admin lifts the ban. Who leaves by itself
/// comes back with the link as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_participant_does_not_come_back_with_the_link() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let ana = Client::new("ana").await;
    let bob = Client::new("bob").await;
    let cris = Client::new("cris").await;
    let dan = Client::new("dan").await;
    let bob_id = bob.account.account_id.clone();
    let req = CreateConferenceRequest { title: "Weekly sync".into(), starts_at: now_ms() + 5 * 60_000, duration_min: 45, recording: "none".into() };
    let conf = ana.core.run(move |i| async move { i.create_conference(req).await }).await.unwrap();
    let link = conf.link.clone().unwrap();
    let gid = cris.join(&link).await.unwrap().group_id;
    ana.wait_is_attested("cris joined", &gid, &cris.account.account_id, true).await;
    assert!(bob.raw_lookup(&link).await["blob"].is_string());
    bob.join(&link).await.unwrap();
    ana.wait_is_attested("bob joined", &gid, &bob_id, true).await;
    cris.wait_is_attested("bob joined", &gid, &bob_id, true).await;

    let (conv, acc) = (conf.conversation_id.clone(), bob_id.clone());
    ana.core.run(move |i| async move { i.remove_group_member(&conv, &acc).await }).await.unwrap();
    cris.wait_is_attested("bob removed", &gid, &bob_id, false).await;
    // Dan comes after the removal: he hears of it from Ana.
    dan.join(&link).await.unwrap();
    for c in [&ana, &cris] {
        c.wait_is_attested("dan joined", &gid, &dan.account.account_id, true).await;
    }
    let g = gid.clone();
    let b = bob_id.clone();
    let mut told = false;
    for _ in 0..300 {
        let (g, b) = (g.clone(), b.clone());
        told = dan.core.run(move |i| async move { Ok(i.attested(&g).is_some_and(|a| a.removed.contains(&b))) }).await.unwrap();
        if told {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(told, "dan was told whom the admins removed");

    // --- the server: no blob, and the app says why ----------------------------------------------
    let raw = bob.raw_lookup(&link).await;
    assert!(raw["banned"] == true && raw["blob"].is_null(), "no blob for a banned account: {raw}");
    let l = link.clone();
    let p = bob.core.run(move |i| async move { i.preview_group_invite(&l).await }).await.unwrap();
    assert!(p.banned && !p.is_member);
    assert_eq!(bob.join(&link).await.unwrap_err().code, ErrorCode::Banned);

    // --- the members: a valid proof and the new key are not enough ------------------------------
    let secret = chat_core::engine::invites::parse_invite_link(&link).unwrap();
    let forged = GroupControl {
        group_id: gid.clone(),
        group_key: ana.group_key(&gid).await,
        revision: 1000,
        change: GroupChange::JoinedByLink,
        id: uuid::Uuid::new_v4().to_string(),
        members: None,
        join_proof: Some(chat_core::crypto::b64(chat_core::crypto::join_proof(&secret, &gid, &bob_id))),
        removed: None,
        readmitted: vec![],
    };
    assert_ne!(forged.group_key, bob.group_key(&gid).await, "the key was replaced");
    for c in [&ana, &cris, &dan] {
        let (to, content) = (c.account.account_id.clone(), Content::Group(forged.clone()));
        bob.core.run(move |i| async move { i.send_to_account(&to, &content, false).await }).await.unwrap();
        bob.marker(c, &format!("marker for {}", c.name)).await;
        assert!(!c.is_attested(&gid, &bob_id).await, "{}: the removed account is back", c.name);
    }

    // --- an admin lifts the ban: the link works again, for every member --------------------------
    let (conv, acc) = (conf.conversation_id.clone(), bob_id.clone());
    ana.core.run(move |i| async move { i.unban_group_member(&conv, &acc).await }).await.unwrap();
    for c in [&cris, &dan] {
        let mut lifted = false;
        for _ in 0..300 {
            let (g, b) = (gid.clone(), bob_id.clone());
            lifted = c.core.run(move |i| async move { Ok(i.attested(&g).is_some_and(|a| !a.removed.contains(&b))) }).await.unwrap();
            if lifted {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(lifted, "{}: not told that the ban was lifted", c.name);
    }
    // The very announcement they refused is good now: only the removal stood in its way.
    for c in [&ana, &cris, &dan] {
        let again = GroupControl { id: uuid::Uuid::new_v4().to_string(), ..forged.clone() };
        let (to, content) = (c.account.account_id.clone(), Content::Group(again));
        bob.core.run(move |i| async move { i.send_to_account(&to, &content, false).await }).await.unwrap();
        c.wait_is_attested("bob may come back", &gid, &bob_id, true).await;
    }
    assert_eq!(bob.join(&link).await.unwrap().status, "joined");
    // Ana answers with her member list: Bob has it before anything else changes.
    bob.marker(&ana, "bob is back").await;
    ana.marker(&bob, "welcome back").await;

    // --- leaving is not being removed -----------------------------------------------------------
    let cris_id = cris.account.account_id.clone();
    let g = gid.clone();
    let conv = cris.core.run(move |i| async move { i.conversation_id_for_group(&g) }).await.unwrap().unwrap();
    cris.core.run(move |i| async move { i.leave_group(&conv).await }).await.unwrap();
    for c in [&ana, &bob, &dan] {
        c.wait_is_attested("cris left", &gid, &cris_id, false).await;
    }
    assert_eq!(cris.join(&link).await.unwrap().status, "joined");
    for c in [&ana, &bob, &dan] {
        c.wait_is_attested("cris is back", &gid, &cris_id, true).await;
    }
}
