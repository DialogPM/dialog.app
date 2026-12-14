//! Polls (engine/polls.rs) and admin deletes (engine/receive.rs) against a real server.
//!
//! `scripts/test-e2e.sh --test e2e_polls`
//!
//! * A poll in a group of three accounts, one of them with two devices: votes from several
//!   people, a vote changed on the voter's other device, the same tallies on every device,
//!   closed by its author, a late vote ignored, a vote from someone outside the group ignored,
//!   and a disappearing poll that goes away with its votes.
//! * An admin deletes a member's message for everyone; a member's attempt to delete someone
//!   else's message (as a modified app, with a forged "admin" claim, and with the server
//!   listing them as admin) changes nothing anywhere.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chat_core::content::{DataMessage, PollVote};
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

const PASSWORD: &str = "Polls-test-password-1";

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

/// Who chose each option of a poll, as account ids, sorted.
fn tallies(m: &Value) -> Vec<Vec<String>> {
    m["poll"]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| {
            let mut v: Vec<String> = o["voters"].as_array().unwrap().iter().map(|x| x["account_id"].as_str().unwrap().to_string()).collect();
            v.sort();
            v
        })
        .collect()
}

fn sorted(v: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

async fn send_text(core: &Core, conv: &str, text: &str) -> Value {
    dispatch(core, "send_message", json!({"conversation_id": conv, "text": text})).await.unwrap()
}

async fn count_rows(core: &Core, query: &'static str, arg: &str) -> i64 {
    let arg = arg.to_string();
    core.run(move |i| async move { Ok(i.db.borrow().conn.query_row(query, [arg], |r| r.get::<_, i64>(0)).unwrap()) }).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn polls_in_a_group() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let (ana, ana_id, _) = account(&base.path().join("ana"), "Ana").await;
    let (phone, bob_id, bob_number) = account(&base.path().join("phone"), "Bob").await;
    let (cris, cris_id, _) = account(&base.path().join("cris"), "Cris").await;
    let (dan, dan_id, _) = account(&base.path().join("dan"), "Dan").await;
    // Bob's second device.
    let laptop = device(&base.path().join("laptop"));
    dispatch(&laptop, "login", json!({"server_url": server(), "number": bob_number, "password": PASSWORD, "device_name": "laptop"})).await.unwrap();

    let g = dispatch(&ana, "create_group", json!({"name": "Lunch", "description": null, "member_account_ids": [bob_id, cris_id], "avatar_path": null}))
        .await
        .unwrap();
    let gid = g["group_id"].as_str().unwrap().to_string();
    let a_conv = g["id"].as_str().unwrap().to_string();
    let p_conv = group_conv(&phone, &gid).await;
    let l_conv = group_conv(&laptop, &gid).await;
    let c_conv = group_conv(&cris, &gid).await;
    // Everyone has everyone's sender key before the poll.
    for (core, conv, text) in [(&phone, &p_conv, "bob here"), (&cris, &c_conv, "cris here")] {
        send_text(core, conv, text).await;
    }
    for (core, conv) in [(&ana, &a_conv), (&laptop, &l_conv), (&cris, &c_conv), (&phone, &p_conv)] {
        wait_message(core, conv, "hello", |m| m["text"] == "bob here").await;
    }
    wait_message(&ana, &a_conv, "hello", |m| m["text"] == "cris here").await;

    // --- the poll reaches every device -------------------------------------------------------
    let bad = dispatch(&ana, "poll_send", json!({"conversation_id": a_conv, "question": "Where?", "options": ["Only one"]})).await;
    assert!(bad.is_err(), "a poll has at least two options");
    let sent = dispatch(&ana, "poll_send", json!({"conversation_id": a_conv, "question": "Where do we eat?", "options": ["Pizza", "Soup", "Salad"]}))
        .await
        .unwrap();
    let pid = sent["id"].as_str().unwrap().to_string();
    assert_eq!(sent["text"], "📊 Where do we eat?\n\n1. Pizza\n2. Soup\n3. Salad", "the text older apps show");
    assert_eq!(sent["poll"]["mine"], true);
    let is_poll = |m: &Value| m["id"] == json!(pid) && m["poll"]["question"] == "Where do we eat?";
    for (core, conv) in [(&phone, &p_conv), (&laptop, &l_conv), (&cris, &c_conv)] {
        let m = wait_message(core, conv, "the poll", is_poll).await;
        assert_eq!(m["poll"]["mine"], false);
        assert_eq!(m["poll"]["closed"], false);
    }
    let preview = dispatch(&cris, "get_conversation", json!({"conversation_id": c_conv})).await.unwrap();
    assert_eq!((preview["last_message"]["text"].clone(), preview["last_message"]["poll"].clone()), (json!("Where do we eat?"), json!(true)));

    // --- votes from several people; Bob changes his on his other device -----------------------
    let one = |v: &str| json!([v]);
    dispatch(&phone, "poll_vote", json!({"message_id": pid, "options": one("1")})).await.unwrap();
    dispatch(&cris, "poll_vote", json!({"message_id": pid, "options": one("2")})).await.unwrap();
    dispatch(&ana, "poll_vote", json!({"message_id": pid, "options": one("1")})).await.unwrap();
    let two = dispatch(&cris, "poll_vote", json!({"message_id": pid, "options": ["1", "2"]})).await;
    assert!(two.is_err(), "a single-choice poll takes one option");
    // The laptop has Bob's phone vote first, then changes it.
    wait_message(&laptop, &l_conv, "Bob's vote on the laptop", |m| is_poll(m) && m["poll"]["my_choice"] == one("1")).await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    dispatch(&laptop, "poll_vote", json!({"message_id": pid, "options": one("2")})).await.unwrap();
    let expected = vec![sorted(&[&ana_id]), sorted(&[&bob_id, &cris_id]), vec![]];
    for (core, conv, me_choice) in [(&ana, &a_conv, "1"), (&phone, &p_conv, "2"), (&laptop, &l_conv, "2"), (&cris, &c_conv, "2")] {
        let m = wait_message(core, conv, "the same tallies", |m| is_poll(m) && tallies(m) == expected).await;
        assert_eq!(m["poll"]["voters"], 3);
        assert_eq!(m["poll"]["my_choice"], one(me_choice));
    }
    // Votes are not messages of their own.
    for (core, conv) in [(&ana, &a_conv), (&laptop, &l_conv)] {
        let texts: Vec<Value> = messages(core, conv).await.into_iter().filter(|m| m["system"].is_null()).map(|m| m["text"].clone()).collect();
        assert_eq!(texts.len(), 3, "{texts:?}");
    }

    // --- someone outside the group votes: nobody counts it -------------------------------------
    let stranger_vote = DataMessage {
        id: uuid::Uuid::new_v4().to_string(),
        group_id: Some(gid.clone()),
        poll_vote: Some(PollVote { target_id: pid.clone(), options: vec!["3".into()] }),
        sent_at: chat_core::util::now_ms(),
        ..Default::default()
    };
    for to in [ana_id.clone(), bob_id.clone()] {
        let dm = stranger_vote.clone();
        dan.run(move |i| async move { i.insecure_send_account_data(&to, dm).await }).await.unwrap();
    }

    // --- closed by its author; a later vote is ignored everywhere ------------------------------
    let not_mine = dispatch(&cris, "poll_close", json!({"message_id": pid})).await;
    assert!(not_mine.is_err(), "only the author closes a poll");
    dispatch(&ana, "poll_close", json!({"message_id": pid})).await.unwrap();
    for (core, conv) in [(&phone, &p_conv), (&laptop, &l_conv), (&cris, &c_conv)] {
        wait_message(core, conv, "the close", |m| is_poll(m) && m["poll"]["closed"] == true).await;
    }
    let refused = dispatch(&cris, "poll_vote", json!({"message_id": pid, "options": one("3")})).await;
    assert!(refused.is_err(), "no voting on a closed poll");
    // A modified app votes anyway, after the close; then says something, so we know the vote
    // went through (one sender's group messages arrive in order).
    let late = json!({"id": uuid::Uuid::new_v4().to_string(), "poll_vote": {"target_id": pid, "options": ["3"]}, "sent_at": chat_core::util::now_ms()});
    let g2 = gid.clone();
    cris.run(move |i| async move { i.insecure_send_group_raw(&g2, late).await }).await.unwrap();
    send_text(&cris, &c_conv, "after the late vote").await;
    // Dan says something in his own chats with Ana and Bob, after his vote: once it is there,
    // the vote was handled.
    for peer in [&ana_id, &bob_id] {
        let conv = dispatch(&dan, "open_direct_conversation", json!({"account_id": peer})).await.unwrap()["id"].as_str().unwrap().to_string();
        send_text(&dan, &conv, "dan was here").await;
    }
    for (core, conv) in [(&ana, &a_conv), (&phone, &p_conv), (&laptop, &l_conv)] {
        let dan_conv = dispatch(core, "open_direct_conversation", json!({"account_id": dan_id})).await.unwrap()["id"].as_str().unwrap().to_string();
        wait_message(core, &dan_conv, "Dan's marker", |m| m["text"] == "dan was here").await;
        wait_message(core, conv, "Cris's marker", |m| m["text"] == "after the late vote").await;
        let m = wait_message(core, conv, "the poll", is_poll).await;
        assert_eq!(tallies(&m), expected, "neither the late vote nor the stranger's counted");
        assert_eq!(m["poll"]["closed"], true);
    }

    // --- history sync: a device Bob links now gets the poll with its votes and its close --------
    let tablet = device(&base.path().join("tablet"));
    dispatch(&tablet, "login", json!({"server_url": server(), "number": bob_number, "password": PASSWORD, "device_name": "tablet"})).await.unwrap();
    let t_conv = group_conv(&tablet, &gid).await;
    let m = wait_message(&tablet, &t_conv, "the restored poll", |m| is_poll(m) && tallies(m) == expected && m["poll"]["closed"] == true).await;
    assert_eq!(m["poll"]["my_choice"], one("2"));

    // --- forwarded: a new poll with the same question and no votes -----------------------------
    let bob_ana = dispatch(&phone, "open_direct_conversation", json!({"account_id": ana_id})).await.unwrap()["id"].as_str().unwrap().to_string();
    dispatch(&phone, "forward_messages", json!({"message_ids": [pid], "conversation_ids": [bob_ana]})).await.unwrap();
    let fwd = wait_message(&phone, &bob_ana, "the forwarded poll", |m| m["poll"]["question"] == "Where do we eat?").await;
    assert_eq!((fwd["poll"]["voters"].clone(), fwd["poll"]["closed"].clone(), fwd["forwarded"].clone()), (json!(0), json!(false), json!(true)));
    let found = dispatch(&ana, "search_messages", json!({"query": "Where do we eat", "conversation_id": a_conv})).await.unwrap();
    assert_eq!(found.as_array().unwrap().len(), 1, "polls are found by their question");

    // --- a disappearing poll goes with its votes -------------------------------------------------
    dispatch(&ana, "set_conversation_settings", json!({"conversation_id": a_conv, "disappearing_seconds": 15})).await.unwrap();
    for (core, conv) in [(&phone, &p_conv), (&cris, &c_conv)] {
        for _ in 0..200 {
            let c = dispatch(core, "get_conversation", json!({"conversation_id": conv})).await.unwrap();
            if c["disappearing_seconds"] == 15 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let short = dispatch(&ana, "poll_send", json!({"conversation_id": a_conv, "question": "Coffee?", "options": ["Yes", "No"], "multi": true})).await.unwrap();
    let sid = short["id"].as_str().unwrap().to_string();
    assert!(short["expires_at"].is_i64());
    let is_short = |m: &Value| m["id"] == json!(sid);
    wait_message(&phone, &p_conv, "the short poll", is_short).await;
    dispatch(&phone, "poll_vote", json!({"message_id": sid, "options": ["1", "2"]})).await.unwrap();
    let m = wait_message(&ana, &a_conv, "Bob's vote on the short poll", |m| is_short(m) && m["poll"]["voters"] == 1).await;
    assert_eq!(tallies(&m), vec![sorted(&[&bob_id]), sorted(&[&bob_id])], "two options in a multiple-choice poll");
    assert!(count_rows(&ana, "SELECT COUNT(*) FROM poll_votes WHERE poll_id = ?1", &sid).await > 0);
    dispatch(&phone, "mark_read", json!({"conversation_id": p_conv})).await.unwrap();
    for (core, conv) in [(&ana, &a_conv), (&phone, &p_conv)] {
        let mut gone = false;
        for _ in 0..300 {
            if !messages(core, conv).await.iter().any(is_short) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(gone, "the poll disappeared");
        assert_eq!(count_rows(core, "SELECT COUNT(*) FROM poll_votes WHERE poll_id = ?1", &sid).await, 0, "its votes too");
        assert_eq!(count_rows(core, "SELECT COUNT(*) FROM polls WHERE message_id = ?1", &sid).await, 0);
    }

    for core in [ana, phone, laptop, tablet, cris, dan] {
        core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admins_delete_for_everyone() {
    admin_delete(false).await;
}

/// The same in a private (v2) group, where the server holds only encrypted member entries.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admins_delete_for_everyone_v2() {
    admin_delete(true).await;
}

async fn admin_delete(v2: bool) {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    if v2 {
        let info: Value = reqwest::get(format!("{}/v1/info", server())).await.unwrap().json().await.unwrap();
        if info["groups_v2"].as_bool() != Some(true) {
            eprintln!("server without groups v2, skipping");
            return;
        }
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let (ana, _ana_id, _) = account(&base.path().join("ana"), "Ana").await;
    let (bob, bob_id, _) = account(&base.path().join("bob"), "Bob").await;
    let (cris, cris_id, _) = account(&base.path().join("cris"), "Cris").await;
    let g = if v2 {
        let req: chat_core::model::CreateGroupRequest =
            serde_json::from_value(json!({"name": "Club", "description": null, "member_account_ids": [bob_id, cris_id], "avatar_path": null})).unwrap();
        serde_json::to_value(ana.run(move |i| async move { i.create_group_v2(req).await }).await.unwrap()).unwrap()
    } else {
        dispatch(&ana, "create_group", json!({"name": "Club", "description": null, "member_account_ids": [bob_id, cris_id], "avatar_path": null}))
            .await
            .unwrap()
    };
    let gid = g["group_id"].as_str().unwrap().to_string();
    let a_conv = g["id"].as_str().unwrap().to_string();
    let b_conv = group_conv(&bob, &gid).await;
    let c_conv = group_conv(&cris, &gid).await;

    // Cris writes two messages; everyone has them.
    let first = send_text(&cris, &c_conv, "spam one").await["id"].as_str().unwrap().to_string();
    let second = send_text(&cris, &c_conv, "spam two").await["id"].as_str().unwrap().to_string();
    for (core, conv) in [(&ana, &a_conv), (&bob, &b_conv)] {
        wait_message(core, conv, "Cris's messages", |m| m["text"] == "spam two").await;
    }

    // --- a member cannot delete someone else's message --------------------------------------------
    let refused = dispatch(&bob, "delete_message", json!({"message_id": first, "for_everyone": true})).await;
    assert!(refused.is_err(), "only admins delete other people's messages");
    // A modified app sends the delete anyway, with a forged admin claim in it.
    let forged = json!({"id": uuid::Uuid::new_v4().to_string(), "delete": first, "admin": true, "deleted_by_admin": true, "role": "admin", "sent_at": chat_core::util::now_ms()});
    let g2 = gid.clone();
    bob.run(move |i| async move { i.insecure_send_group_raw(&g2, forged).await }).await.unwrap();
    // The server lists Bob as an admin too (a lying or compromised server): it changes nothing,
    // admins are those of the end-to-end attested list.
    // (v1 groups: the server's list is a plain table; a v2 group's is encrypted entries.)
    if let (false, Ok(args)) = (v2, std::env::var("CHATAPP_E2E_MYSQL")) {
        let out = std::process::Command::new("mysql")
            .args(args.split_whitespace())
            .args(["-N", "-B", "-e", &format!("UPDATE group_members SET role = 'admin' WHERE group_id = '{gid}' AND account_id = '{bob_id}'; UPDATE chat_groups SET revision = revision + 1 WHERE id = '{gid}';")])
            .output()
            .expect("run mysql");
        assert!(out.status.success(), "mysql: {}", String::from_utf8_lossy(&out.stderr));
        for core in [&ana, &cris] {
            let gid = gid.clone();
            core.run(move |i| async move { i.sync_group(&gid, None).await }).await.unwrap();
        }
        let forged2 = json!({"id": uuid::Uuid::new_v4().to_string(), "delete": second, "sent_at": chat_core::util::now_ms()});
        let g2 = gid.clone();
        bob.run(move |i| async move { i.insecure_send_group_raw(&g2, forged2).await }).await.unwrap();
    } else if !v2 {
        eprintln!("CHATAPP_E2E_MYSQL not set: the lying-server part is skipped");
    }
    send_text(&bob, &b_conv, "bob's marker").await;
    for (core, conv) in [(&ana, &a_conv), (&cris, &c_conv)] {
        wait_message(core, conv, "Bob's marker", |m| m["text"] == "bob's marker").await;
        let all = messages(core, conv).await;
        for (id, text) in [(&first, "spam one"), (&second, "spam two")] {
            let m = all.iter().find(|m| m["id"] == json!(id)).unwrap();
            assert_eq!((m["deleted"].clone(), m["text"].clone()), (json!(false), json!(text)), "a member's delete is ignored");
        }
    }

    // --- the admin deletes Cris's message: gone everywhere, "deleted by an admin" -------------------
    dispatch(&ana, "delete_message", json!({"message_id": first, "for_everyone": true})).await.unwrap();
    let is_gone = |m: &Value| m["id"] == json!(first) && m["deleted"] == true;
    let on_ana = wait_message(&ana, &a_conv, "deleted for the admin", is_gone).await;
    assert_eq!(on_ana["deleted_by"], "You");
    for (core, conv) in [(&bob, &b_conv), (&cris, &c_conv)] {
        let m = wait_message(core, conv, "the admin's delete", is_gone).await;
        assert!(m["text"].is_null());
        assert_eq!(m["deleted_by"], "Ana");
    }
    // The other message stays.
    let still = messages(&bob, &b_conv).await;
    assert!(still.iter().any(|m| m["id"] == json!(second) && m["deleted"] == false));

    // --- copied: a new group of the same kind, with the members and the rules -------------------
    dispatch(&ana, "update_group", json!({"conversation_id": a_conv, "settings": {"only_admins_edit": true}})).await.unwrap();
    let copy = dispatch(&ana, "clone_group", json!({"conversation_id": a_conv, "name": "Club 2"})).await.unwrap();
    let copy_gid = copy["group_id"].as_str().unwrap().to_string();
    assert_ne!(copy_gid, gid);
    let g2 = copy_gid.clone();
    assert_eq!(ana.run(move |i| async move { Ok(i.is_group_v2(&g2)) }).await.unwrap(), v2, "the same kind of group");
    let cc = group_conv(&cris, &copy_gid).await;
    // The name comes with the group key, which may arrive just after the group itself.
    let mut info = Value::Null;
    for _ in 0..200 {
        info = dispatch(&cris, "get_group_info", json!({"conversation_id": cc})).await.unwrap();
        if info["name"] == "Club 2" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(info["name"], "Club 2");
    assert_eq!(info["member_count"], 3);
    assert_eq!(info["settings"]["only_admins_edit"], true, "the rules are copied");
    assert_eq!(info["my_role"], "member");

    for core in [ana, bob, cris] {
        core.shutdown().await;
    }
}
