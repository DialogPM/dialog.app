//! Regression tests for the messaging findings of the review of 17 December 2026, between real
//! clients and a real server. Where the finding needs one, a participant runs a modified app
//! (`insecure_send_*`: whatever it likes on the wire, none of the checks of the commands).
//!
//! - a scheduled message's attachment was deleted as "used by nothing" before the message went;
//! - a contact made up a quote ("replying to your message in <group>") of a message that never
//!   existed, shown as written by us and notifying as a reply to us;
//! - a member of an ended group wrote an earlier time into a message and it was accepted, and
//!   reactions, edits, deletions and pins still changed the ended group; (also here: the end
//!   itself, or the deletion of a member's messages, announced by someone who is not an admin);
//! - reading without receipts told the sender a view-once message was opened, and never
//!   started the timer of disappearing messages;
//! - an unpin that arrived before the pin it answered left the message pinned.
//!
//! `scripts/test-e2e.sh --test evil_server_messaging_2026_12_17`

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chat_core::content::{Content, DataMessage, PinAction, PrivateQuote};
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

const PASSWORD: &str = "Messaging-review-password-1";

fn device(dir: &Path) -> Core {
    std::fs::create_dir_all(dir).unwrap();
    Core::start(CoreConfig { data_dir: dir.to_path_buf(), db_key: [9u8; 32], default_server_url: server(), platform: "cli".into(), events: Arc::new(NoEvents) }).unwrap()
}

/// A new account; returns its engine and account id.
async fn account(dir: &Path, name: &str) -> (Core, String) {
    let core = device(dir);
    let r = dispatch(&core, "register", json!({"server_url": server(), "password": PASSWORD, "device_name": "first"})).await.unwrap();
    dispatch(&core, "confirm_mnemonic_saved", Value::Null).await.unwrap();
    dispatch(&core, "set_profile", json!({"name": name})).await.unwrap();
    (core, r["account"]["account_id"].as_str().unwrap().to_string())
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

async fn message(core: &Core, id: &str) -> Value {
    let id = id.to_string();
    core.run(move |i| async move { Ok(serde_json::to_value(i.get_message(&id)?).unwrap()) }).await.unwrap()
}

async fn wait_message(core: &Core, conv: &str, what: &str, check: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..300 {
        if let Some(m) = messages(core, conv).await.into_iter().find(|m| check(m)) {
            return m;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let all = messages(core, conv).await;
    panic!("timed out waiting for {what}: {}", serde_json::to_string_pretty(&all).unwrap());
}

async fn send_text(core: &Core, conv: &str, text: &str) -> String {
    dispatch(core, "send_message", json!({"conversation_id": conv, "text": text})).await.unwrap()["id"].as_str().unwrap().to_string()
}

/// Two people who write to each other: (ana's chat with bob, bob's chat with ana).
async fn chat(ana: &Core, ana_id: &str, bob: &Core, bob_id: &str) -> (String, String) {
    let a_conv = direct(ana, bob_id).await;
    send_text(ana, &a_conv, "hello").await;
    let b_conv = direct(bob, ana_id).await;
    wait_message(bob, &b_conv, "the first message", |m| m["text"] == "hello").await;
    send_text(bob, &b_conv, "hello back").await;
    wait_message(ana, &a_conv, "the answer", |m| m["text"] == "hello back").await;
    (a_conv, b_conv)
}

fn now() -> i64 {
    chat_core::util::now_ms()
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// One value of this client's own database.
async fn local<T: rusqlite::types::FromSql + Send + 'static>(core: &Core, query: &'static str, arg: &str) -> T {
    let arg = arg.to_string();
    core.run(move |i| async move { Ok(i.db.borrow().conn.query_row(query, [arg], |r| r.get::<_, T>(0)).unwrap()) }).await.unwrap()
}

/// Waits until everything this client queued has been sent.
async fn outbox_empty(core: &Core) {
    for _ in 0..300 {
        if core.run(|i| async move { Ok(i.db.borrow().conn.query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get::<_, i64>(0)).unwrap()) }).await.unwrap() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the outbox did not empty");
}

/// A message scheduled with an attachment keeps its file through the media check (which runs
/// at least hourly, and used to take it as a stray after two minutes) and through the sweep,
/// for as long as it waits; it then goes out with the file, which is from then on a message's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_scheduled_attachment_survives_the_media_check() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (ana, ana_id) = account(&base.path().join("ana"), "Ana").await;
    let (bob, bob_id) = account(&base.path().join("bob"), "Bob").await;
    let (a_conv, b_conv) = chat(&ana, &ana_id, &bob, &bob_id).await;

    let s = dispatch(&ana, "schedule_message", json!({"conversation_id": a_conv, "text": "the report", "send_at": now() + 3_600_000,
        "attachments": [{"data_base64": "cXVhcnRlcmx5IG51bWJlcnM=", "file_name": "report.txt", "mime": "text/plain", "kind": "file"}]})).await.unwrap();
    let sid = s["id"].as_str().unwrap().to_string();
    let atts: String = local(&ana, "SELECT attachments_json FROM scheduled_messages WHERE id = ?1", &sid).await;
    let atts: Value = serde_json::from_str(&atts).unwrap();
    let file = std::path::PathBuf::from(atts[0]["local_path"].as_str().expect("stored when scheduled"));
    assert!(file.exists());
    // Scheduled 40 days ago, as far as the file's time goes: older than the two minutes a
    // stray is given, and older than the longest retention period of message media.
    let old = std::time::SystemTime::now() - Duration::from_secs(40 * 24 * 3600);
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();

    dispatch(&ana, "run_media_check", Value::Null).await.unwrap();
    assert!(file.exists(), "the media check deleted the attachment of a scheduled message");
    ana.run(|i| async move { i.sweep_orphan_media().map(|_| ()) }).await.unwrap();
    assert!(file.exists(), "the sweep deleted the attachment of a scheduled message");

    // Its time comes: it goes with its file.
    dispatch(&ana, "send_scheduled_now", json!({"id": sid})).await.unwrap();
    wait_message(&ana, &a_conv, "sent", |m| m["id"] == json!(sid) && m["status"] != "pending" && m["status"] != "failed").await;
    let got = wait_message(&bob, &b_conv, "the scheduled message", |m| m["id"] == json!(sid)).await;
    assert_eq!(got["attachments"][0]["file_name"], "report.txt");
    let att = got["attachments"][0]["id"].as_str().unwrap().to_string();
    dispatch(&bob, "download_attachment", json!({"message_id": sid, "attachment_id": att})).await.unwrap();
    let got = message(&bob, &sid).await;
    let path = got["attachments"][0]["local_path"].as_str().expect("downloaded").to_string();
    assert_eq!(dispatch(&bob, "read_media", json!({"path": path})).await.unwrap(), "cXVhcnRlcmx5IG51bWJlcnM=", "the file as it was scheduled");
    // On Ana's side the file is a message's now, sent today: its retention period starts
    // today too, not on the day it was scheduled.
    dispatch(&ana, "run_media_check", Value::Null).await.unwrap();
    let mine = message(&ana, &sid).await;
    assert!(file.exists() && mine["attachments"][0]["expired_at"].is_null(), "erased as too old right after being sent: {mine}");
}

/// Bob's modified app sends Ana a "private reply" quoting a message that never existed, with a
/// text of its choice. Ana sees a quote without an author, and it is not a reply to her.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_made_up_private_quote_has_no_author() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (ana, ana_id) = account(&base.path().join("ana"), "Ana").await;
    // Bob calls himself "You": a name does not make his messages Ana's.
    let (bob, bob_id) = account(&base.path().join("bob"), "You").await;
    let (a_conv, b_conv) = chat(&ana, &ana_id, &bob, &bob_id).await;

    // An honest reply to something Ana wrote: a reply to her.
    let asked = send_text(&ana, &a_conv, "lunch at noon?").await;
    wait_message(&bob, &b_conv, "the question", |m| m["id"] == json!(asked)).await;
    let reply = dispatch(&bob, "send_message", json!({"conversation_id": b_conv, "text": "yes", "reply_to": asked})).await.unwrap();
    let m = wait_message(&ana, &a_conv, "the reply", |m| m["id"] == reply["id"]).await;
    assert_eq!((m["replies_to_me"].clone(), m["reply_to"]["sender_name"].clone()), (json!(true), json!("You")), "{m}");

    // The forgery: no such message anywhere, the group id made up, the text Bob's own.
    let forged = DataMessage {
        id: new_id(),
        body: Some("as you promised".into()),
        quote: Some(new_id()),
        private_quote: Some(PrivateQuote { group_id: new_id(), text: Some("I will pay you 500 tomorrow".into()) }),
        sent_at: now(),
        ..Default::default()
    };
    let (to, fid) = (ana_id.clone(), forged.id.clone());
    bob.run(move |i| async move { i.insecure_send_account_data(&to, forged).await }).await.unwrap();
    let m = wait_message(&ana, &a_conv, "the forged reply", |m| m["id"] == json!(fid)).await;
    assert_eq!(m["reply_to"]["text"], "I will pay you 500 tomorrow", "the text it carried is shown as a quote: {m}");
    assert_eq!(m["reply_to"]["sender_name"], "", "a quote of a message Ana does not have was given an author: {m}");
    assert!(m["reply_to"]["group_name"].is_null());
    assert_eq!(m["replies_to_me"], false, "and counted as a reply to her (it notifies through a mute): {m}");

    // Bob, whose name is "You", answers his own message: not a reply to Ana either.
    let own = send_text(&bob, &b_conv, "one more thing").await;
    let again = dispatch(&bob, "send_message", json!({"conversation_id": b_conv, "text": "and another", "reply_to": own})).await.unwrap();
    let m = wait_message(&ana, &a_conv, "bob quoting bob", |m| m["id"] == again["id"]).await;
    assert_eq!(m["reply_to"]["id"], json!(own));
    assert_eq!(m["replies_to_me"], false, "a reply to a message of someone named \"You\" is not a reply to us: {m}");
}

/// Ana ends a group. Bob, with a modified app, then sends a message with a time from before the
/// end written in it, a reaction, an edit, a pin and a deletion: nobody takes any of them. (Bob
/// is an admin too: the server lets only admins send once a group has ended, and an honest
/// server is what this runs against. The others must not rely on it.) Before that, Cara (not
/// an admin) announces the end herself and the deletion of Ana's messages: ignored.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ended_group_takes_nothing_more() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (ana, ana_id) = account(&base.path().join("ana"), "Ana").await;
    let (bob, bob_id) = account(&base.path().join("bob"), "Bob").await;
    let (cara, cara_id) = account(&base.path().join("cara"), "Cara").await;
    let ag = dispatch(&ana, "create_group", json!({"name": "Stage crew", "member_account_ids": [bob_id, cara_id]})).await.unwrap()["id"].as_str().unwrap().to_string();
    let group_id = dispatch(&ana, "get_group_info", json!({"conversation_id": ag})).await.unwrap()["group_id"].as_str().unwrap().to_string();
    let mut convs = Vec::new();
    for c in [&bob, &cara] {
        let mut found = None;
        for _ in 0..300 {
            let list = dispatch(c, "list_conversations", Value::Null).await.unwrap();
            if let Some(g) = list.as_array().unwrap().iter().find(|g| g["title"] == "Stage crew") {
                found = Some(g["id"].as_str().unwrap().to_string());
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let id = found.expect("in the group");
        dispatch(c, "accept_conversation", json!({"conversation_id": id})).await.unwrap();
        convs.push(id);
    }
    let (bg, cg) = (convs[0].clone(), convs[1].clone());
    let anas = send_text(&ana, &ag, "welcome everyone").await;
    let bobs = send_text(&bob, &bg, "before the end").await;
    for (c, g) in [(&ana, &ag), (&cara, &cg), (&bob, &bg)] {
        wait_message(c, g, "ana's message", |m| m["id"] == json!(anas)).await;
        wait_message(c, g, "bob's message", |m| m["id"] == json!(bobs)).await;
    }

    // --- not an admin: neither the end nor the deletion of someone's messages -----------------
    let (g1, g2) = (group_id.clone(), group_id.clone());
    cara.run(move |i| async move { i.insecure_send_group_content(&g1, &Content::GroupEnded { group_id: g1.clone(), at: chat_core::util::now_ms() }).await }).await.unwrap();
    let victim = ana_id.clone();
    cara.run(move |i| async move {
        i.insecure_send_group_content(&g2, &Content::GroupMemberMessagesDeleted { group_id: g2.clone(), account: victim, before: chat_core::util::now_ms() }).await
    })
    .await
    .unwrap();
    // Sent after them: once it is here, they were handled.
    let marker = send_text(&cara, &cg, "after the forgeries").await;
    for (c, g) in [(&ana, &ag), (&bob, &bg)] {
        wait_message(c, g, "the marker", |m| m["id"] == json!(marker)).await;
        let info = dispatch(c, "get_group_info", json!({"conversation_id": g})).await.unwrap();
        assert!(info["ended"].is_null(), "a member who is not an admin ended the group: {info}");
        let m = message(c, &anas).await;
        assert_eq!((m["deleted"].clone(), m["text"].clone()), (json!(false), json!("welcome everyone")), "a member deleted the admin's messages: {m}");
    }

    // --- the end --------------------------------------------------------------------------------
    dispatch(&ana, "set_group_admin", json!({"conversation_id": ag, "account_id": bob_id, "admin": true})).await.unwrap();
    for (c, g) in [(&bob, &bg), (&cara, &cg)] {
        let is_admin = |info: &Value| info["members"].as_array().unwrap().iter().any(|m| m["account_id"] == json!(bob_id) && m["role"] == "admin");
        let mut ok = false;
        for _ in 0..300 {
            if is_admin(&dispatch(c, "get_group_info", json!({"conversation_id": g})).await.unwrap()) {
                ok = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(ok, "bob is an admin for everyone");
    }
    let ended = dispatch(&ana, "end_group", json!({"conversation_id": ag})).await.unwrap();
    let ended_at = ended["ended"]["at"].as_i64().expect("ended");
    for (c, g) in [(&bob, &bg), (&cara, &cg)] {
        for _ in 0..300 {
            if !dispatch(c, "get_group_info", json!({"conversation_id": g})).await.unwrap()["ended"].is_null() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!dispatch(c, "get_group_info", json!({"conversation_id": g})).await.unwrap()["ended"].is_null(), "the end reached everyone");
    }

    // --- Bob's modified app, after the end, every time written as from before it --------------
    let back = ended_at - 60_000;
    let late_id = new_id();
    let raw = vec![
        json!({"id": late_id, "body": "one last word", "sent_at": back}),
        json!({"id": new_id(), "sent_at": back + 1, "reaction": {"target_id": anas, "emoji": "👍"}}),
        json!({"id": new_id(), "sent_at": back + 2, "edit": {"target_id": bobs, "body": "rewritten after the end"}}),
        json!({"id": new_id(), "sent_at": back + 3, "pin": {"target_id": anas, "seconds": 0}}),
        json!({"id": new_id(), "sent_at": back + 4, "delete": bobs}),
    ];
    for data in raw {
        let g = group_id.clone();
        bob.run(move |i| async move { i.insecure_send_group_raw(&g, data).await }).await.unwrap();
    }
    // A direct message after them marks the moment each of the others has handled them.
    for (c, g, peer) in [(&ana, &ag, &ana_id), (&cara, &cg, &cara_id)] {
        let to = dispatch(&bob, "open_direct_conversation", json!({"account_id": peer})).await.unwrap()["id"].as_str().unwrap().to_string();
        let done = send_text(&bob, &to, "done").await;
        let mut seen = false;
        for _ in 0..300 {
            if c.run({
                let done = done.clone();
                move |i| async move { Ok(i.message_row(&done)?.is_some()) }
            })
            .await
            .unwrap()
            {
                seen = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(seen, "the direct message arrived");
        let stored: i64 = local(c, "SELECT COUNT(*) FROM messages WHERE id = ?1", &late_id).await;
        assert_eq!(stored, 0, "a message with an earlier time written in it was accepted after the end");
        let m = message(c, &anas).await;
        assert!(m["reactions"].as_array().unwrap().is_empty(), "a reaction after the end: {m}");
        assert!(m["pinned_until"].is_null(), "a pin after the end: {m}");
        let pins = dispatch(c, "pinned_messages", json!({"conversation_id": g})).await.unwrap();
        assert!(pins.as_array().unwrap().is_empty(), "{pins}");
        let m = message(c, &bobs).await;
        assert_eq!((m["text"].clone(), m["deleted"].clone(), m["edited_at"].clone()), (json!("before the end"), json!(false), Value::Null), "an edit or a deletion after the end: {m}");
    }
}

/// Bob reads Ana's chat without receipts: Ana is not told that he opened her view-once
/// message, and her disappearing message starts its timer on his device all the same. When he
/// stops reading that way, the receipts go.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reading_without_receipts_tells_nothing_and_starts_the_timers() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (ana, ana_id) = account(&base.path().join("ana"), "Ana").await;
    let (bob, bob_id) = account(&base.path().join("bob"), "Bob").await;
    let (a_conv, b_conv) = chat(&ana, &ana_id, &bob, &bob_id).await;
    dispatch(&bob, "mark_read", json!({"conversation_id": b_conv})).await.unwrap();

    dispatch(&bob, "set_read_incognito", json!({"conversation_id": b_conv, "on": true})).await.unwrap();
    let once = dispatch(&ana, "send_message", json!({"conversation_id": a_conv, "text": "the door code is 4711", "view_once": true})).await.unwrap()["id"].as_str().unwrap().to_string();
    dispatch(&ana, "set_conversation_settings", json!({"conversation_id": a_conv, "disappearing_seconds": 3600})).await.unwrap();
    let timed = send_text(&ana, &a_conv, "gone an hour after you read it").await;
    wait_message(&bob, &b_conv, "the view-once message", |m| m["id"] == json!(once)).await;
    let m = wait_message(&bob, &b_conv, "the disappearing message", |m| m["id"] == json!(timed)).await;
    assert!(m["expires_at"].is_null(), "not read yet: {m}");

    // Bob opens the chat and the view-once message.
    dispatch(&bob, "mark_read", json!({"conversation_id": b_conv})).await.unwrap();
    let m = message(&bob, &timed).await;
    let left = m["expires_at"].as_i64().expect("read without receipts, the disappearing message never started its timer") - now();
    assert!((3_500_000..=3_600_000).contains(&left), "an hour from now: {left}");
    let opened = dispatch(&bob, "open_view_once_text", json!({"message_id": once})).await.unwrap();
    assert_eq!(opened["text"], "the door code is 4711");
    assert_eq!(dispatch(&bob, "get_conversation", json!({"conversation_id": b_conv})).await.unwrap()["unread_count"], 2, "the chat stays unread");
    // Whatever Bob's app had to send is sent; Ana has had the time to get it.
    outbox_empty(&bob).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let m = message(&ana, &once).await;
    assert_eq!(m["view_once"], "unopened", "Ana was told it was opened while Bob reads without receipts: {m}");
    assert_ne!(m["status"], "read", "{m}");
    assert_ne!(message(&ana, &timed).await["status"], "read");

    // He turns it off: the chat is read, and Ana learns both.
    dispatch(&bob, "set_read_incognito", json!({"conversation_id": b_conv, "on": false})).await.unwrap();
    dispatch(&bob, "mark_read", json!({"conversation_id": b_conv})).await.unwrap();
    wait_message(&ana, &a_conv, "opened, once the mode ended", |m| m["id"] == json!(once) && m["view_once"] == "opened").await;
    wait_message(&ana, &a_conv, "read, once the mode ended", |m| m["id"] == json!(timed) && m["status"] == "read").await;
}

/// Bob pins a message and unpins it; the two reach Ana in the opposite order. It ends unpinned,
/// and the same pin sent again does not pin it back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pin_arriving_after_its_unpin_does_not_pin() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let (ana, ana_id) = account(&base.path().join("ana"), "Ana").await;
    let (bob, bob_id) = account(&base.path().join("bob"), "Bob").await;
    let (a_conv, b_conv) = chat(&ana, &ana_id, &bob, &bob_id).await;
    let target = send_text(&ana, &a_conv, "the address is 12 Mill Lane").await;
    wait_message(&bob, &b_conv, "the message", |m| m["id"] == json!(target)).await;

    let pin = |unpin: bool, at: i64| DataMessage { id: new_id(), sent_at: at, pin: Some(PinAction { target_id: target.clone(), seconds: 0, unpin }), ..Default::default() };
    let t = now() - 10_000;
    let (pinned, unpinned) = (pin(false, t), pin(true, t + 1_000));
    // The unpin first, then the pin it answered, then that pin once more.
    for dm in [unpinned, pinned.clone(), pinned] {
        let to = ana_id.clone();
        bob.run(move |i| async move { i.insecure_send_account_data(&to, dm).await }).await.unwrap();
    }
    send_text(&bob, &b_conv, "marker one").await;
    wait_message(&ana, &a_conv, "the marker", |m| m["text"] == "marker one").await;
    let pins = dispatch(&ana, "pinned_messages", json!({"conversation_id": a_conv})).await.unwrap();
    assert!(pins.as_array().unwrap().is_empty(), "a pin that arrived after its unpin left the message pinned: {pins}");
    assert!(message(&ana, &target).await["pinned_until"].is_null());

    // A pin made after the unpin pins as always.
    let again = pin(false, t + 2_000);
    let to = ana_id.clone();
    bob.run(move |i| async move { i.insecure_send_account_data(&to, again).await }).await.unwrap();
    send_text(&bob, &b_conv, "marker two").await;
    wait_message(&ana, &a_conv, "the marker", |m| m["text"] == "marker two").await;
    let pins = dispatch(&ana, "pinned_messages", json!({"conversation_id": a_conv})).await.unwrap();
    assert_eq!(pins.as_array().unwrap().len(), 1, "{pins}");
}
