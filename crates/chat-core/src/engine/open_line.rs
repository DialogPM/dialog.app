//! Open line: a device that takes calls for a program (a phone robot, an AI agent through
//! crates/dialog-agent) must be reachable by anyone who calls it, every time, without a person
//! accepting each new caller's conversation first.
//!
//! Without it, a caller whose conversation we have not accepted (a message request,
//! engine/requests.rs) rings only `STRANGER_CALLS` times, counted for good (engine/calls.rs);
//! after that every call of theirs is a missed call and the caller is told `need_permission`.
//! A person lifts that by accepting the chat (answering one call accepts it too), but a program
//! that did not answer those first calls (it was not running yet, it declined them, the
//! connection failed) has nobody to tap "Accept": that caller could never reach it again.
//!
//! With the open line on, a stranger's calls ring here every time, past `STRANGER_CALLS` too
//! (the first ones are still counted, so turning it off later gives the usual rule, as if it
//! had never been on). Nothing is accepted: the stranger still gets no receipts, no profile key, and
//! cannot add us to a group, exactly as for any message request (answering a call accepts the
//! chat, as it always did). What still applies:
//!
//! * blocked accounts never ring;
//! * calls turned off (engine/call_settings.rs) still win: no ring, `calls_disabled`;
//! * "calls from: accepted" (`calls_from`, engine/call_settings.rs) still wins: it is the
//!   account owner's own choice, the same on all the account's devices, and this one does not
//!   override it;
//! * the flood limit on strangers (`OFFERS_PER_WINDOW` new calls per caller in
//!   `OFFER_WINDOW_MS`, engine/calls.rs): a fourth new call of one stranger within a minute is
//!   dropped, which no person redialling a robot reaches, while it keeps one account from
//!   filling the call history;
//! * do not disturb, notification profiles and muted chats, as for every call.
//!
//! The setting belongs to this device alone, like auto-answer (engine/auto_answer.rs): never in
//! the vault settings record nor in a backup, so the person's phone on the same account keeps
//! its rules. Off by default; the apps never turn it on (they have no switch for it), the agent
//! library does. Changing it needs the account password: whoever holds an unlocked device must
//! not be able to open it to every caller.

use serde::{Deserialize, Serialize};

use super::Inner;
use crate::error::Result;

const KV_KEY: &str = "open_line";

/// Stored setting, in this device's database only. A record that cannot be read reads as off.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct OpenLineRecord {
    #[serde(default)]
    enabled: bool,
}

/// Payload of `get_open_line` / `set_open_line` and of the `open_line_changed` event.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OpenLine {
    pub enabled: bool,
}

/// `set_open_line`: the password always.
#[derive(Default, Deserialize)]
pub struct OpenLinePatch {
    #[serde(default)]
    pub password: String,
    pub enabled: bool,
}

impl Inner {
    /// Whether strangers' calls ring here every time (see the module).
    pub(super) fn open_line(&self) -> bool {
        self.db.borrow().kv_get_json::<OpenLineRecord>(KV_KEY).ok().flatten().unwrap_or_default().enabled
    }

    pub fn get_open_line(&self) -> OpenLine {
        OpenLine { enabled: self.open_line() }
    }

    pub async fn set_open_line(&self, patch: OpenLinePatch) -> Result<OpenLine> {
        self.require_lock_password(&patch.password).await?;
        self.db.borrow().kv_set_json(KV_KEY, &OpenLineRecord { enabled: patch.enabled })?;
        let state = OpenLine { enabled: patch.enabled };
        self.emit("open_line_changed", &state);
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::CallSignal;
    use crate::engine::auto_answer::tests::audio_offer;
    use crate::crypto::AccountSecret;
    use crate::engine::{CallSettingsPatch, Core, CoreConfig, EventSink, Inner};
    use crate::model::AccountInfo;
    use crate::util::now_ms;
    use serde_json::{json, Value};
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    const PW: &str = "open line pass 1";
    const ME: &str = "00000000-0000-4000-8000-000000000001";
    const STRANGER: &str = "00000000-0000-4000-8000-000000000004";
    const BLOCKED: &str = "00000000-0000-4000-8000-000000000005";
    const NEWCOMER: &str = "00000000-0000-4000-8000-000000000007";

    #[derive(Default)]
    struct Events(Mutex<Vec<(String, Value)>>);
    impl EventSink for Events {
        fn emit(&self, e: &str, v: Value) {
            self.0.lock().unwrap().push((e.to_string(), v));
        }
    }
    impl Events {
        fn take(&self, name: &str) -> Vec<Value> {
            let mut all = self.0.lock().unwrap();
            let (mine, rest): (Vec<_>, Vec<_>) = all.drain(..).partition(|(e, _)| e == name);
            *all = rest;
            mine.into_iter().map(|(_, v)| v).collect()
        }
    }

    fn start(events: Arc<Events>, dir: &tempfile::TempDir) -> Core {
        let secrets: Arc<dyn crate::secrets::SecretStore> = Arc::new(crate::secrets::MemorySecrets::default());
        Core::start_with_secrets(
            CoreConfig { data_dir: dir.path().to_path_buf(), db_key: [9u8; 32], default_server_url: String::new(), platform: "test".into(), events },
            Some(secrets),
        )
        .unwrap()
    }

    /// Logged in (no server behind it), data locked with `PW`, a stranger whose chat we did not
    /// accept and someone blocked.
    async fn setup(i: &Rc<Inner>) -> Result<()> {
        let account = AccountInfo { account_id: ME.into(), number: "100".into(), device_id: 1, server_url: "http://127.0.0.1:9".into() };
        i.set_session(account, "token".into(), &AccountSecret([3u8; 32]), 1)?;
        i.lock_with_password(PW).await?;
        i.db.borrow().conn.execute_batch(&format!(
            "INSERT INTO contacts (account_id, number, is_contact, blocked) VALUES
                ('{STRANGER}', '400', 0, 0), ('{BLOCKED}', '500', 0, 1), ('{NEWCOMER}', '700', 0, 0);
             INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES
                ('c-stranger', 'direct', '{STRANGER}', 0, 0, 0), ('c-newcomer', 'direct', '{NEWCOMER}', 0, 0, 0);"
        ))?;
        Ok(())
    }

    fn patch(v: Value) -> OpenLinePatch {
        serde_json::from_value(v).unwrap()
    }

    /// A fresh offer from `from` arrives; whether it rang here.
    async fn rings(i: &Rc<Inner>, events: &Events, from: &str, call_id: &str) -> bool {
        let s = CallSignal { call_id: call_id.into(), kind: "offer".into(), data: json!({ "sdp": audio_offer() }), target_device: None, group_id: None };
        i.handle_call_signal(from, 1, now_ms(), s).await.unwrap();
        let ev = events.take("call_signal");
        assert!(ev.len() <= 1);
        !ev.is_empty()
    }

    /// Another signal of a call from `from` (the caller gives up); whether it reached the UI.
    async fn passes(i: &Rc<Inner>, events: &Events, from: &str, call_id: &str) -> bool {
        let s = CallSignal { call_id: call_id.into(), kind: "hangup".into(), data: json!({}), target_device: None, group_id: None };
        i.handle_call_signal(from, 1, now_ms(), s).await.unwrap();
        !events.take("call_signal").is_empty()
    }

    /// `need_permission` hangups queued for callers.
    fn refusals(i: &Inner) -> i64 {
        i.db.borrow().conn.query_row("SELECT COUNT(*) FROM outbox WHERE job LIKE '%need_permission%'", [], |r| r.get(0)).unwrap()
    }

    /// The per-caller flood limit counts within a minute; tests that place many calls start a
    /// new minute.
    fn new_minute(i: &Inner) {
        i.call_offers.borrow_mut().clear();
    }

    #[tokio::test]
    async fn set_needs_the_password() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = start(events.clone(), &dir);
        core.run(|i| async move {
            setup(&i).await?;
            assert_eq!(i.get_open_line(), OpenLine { enabled: false }, "off by default");
            assert!(i.set_open_line(patch(json!({ "enabled": true }))).await.is_err());
            assert!(i.set_open_line(patch(json!({ "password": "wrong", "enabled": true }))).await.is_err());
            assert!(!i.open_line());
            assert_eq!(i.set_open_line(patch(json!({ "password": PW, "enabled": true }))).await?, OpenLine { enabled: true });
            assert_eq!(events.take("open_line_changed"), vec![json!({ "enabled": true })]);
            assert!(i.get_open_line().enabled);
            // Never in what the account's other devices and backups get.
            i.set_call_settings(CallSettingsPatch { relay_only: Some(true), ..Default::default() }).await?;
            let text = String::from_utf8(i.backup_record("settings")?.expect("a settings record")).unwrap();
            assert!(text.contains("relay_only") && !text.contains("open_line"), "{text}");
            i.set_open_line(patch(json!({ "password": PW, "enabled": false }))).await?;
            assert!(!i.open_line());
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_strangers_calls_ring_every_time() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = start(events.clone(), &dir);
        core.run(|i| async move {
            setup(&i).await?;
            // Off (what the apps have): the first three ring, then `need_permission`.
            for n in 0..3 {
                assert!(rings(&i, &events, STRANGER, &format!("call-{n}")).await, "call {n} rings");
            }
            new_minute(&i);
            assert!(!rings(&i, &events, STRANGER, "call-3").await, "the fourth does not");
            assert!(!passes(&i, &events, STRANGER, "call-3").await);
            assert_eq!(refusals(&i), 1);

            // On: every call rings, its other signals go through, nobody is refused, and the
            // conversation is still a request.
            i.set_open_line(patch(json!({ "password": PW, "enabled": true }))).await?;
            for n in 4..10 {
                if n % 3 == 0 {
                    new_minute(&i);
                }
                let id = format!("call-{n}");
                assert!(rings(&i, &events, STRANGER, &id).await, "call {n} rings");
                assert!(passes(&i, &events, STRANGER, &id).await, "and its signals reach the UI");
            }
            assert_eq!(refusals(&i), 1, "no more need_permission");
            assert!(!i.conversation_accepted_id("c-stranger"), "nothing was accepted");

            // The flood limit stays: a fourth new call in the same minute is dropped (no ring,
            // no refusal).
            new_minute(&i);
            for n in 10..13 {
                assert!(rings(&i, &events, STRANGER, &format!("call-{n}")).await);
            }
            assert!(!rings(&i, &events, STRANGER, "call-13").await, "too many calls in a minute");
            assert!(rings(&i, &events, STRANGER, "call-12").await, "a repeated offer of a counted call still rings");
            assert_eq!(refusals(&i), 1);

            // Blocked accounts never ring.
            new_minute(&i);
            assert!(!rings(&i, &events, BLOCKED, "call-b").await);

            // "Calls from: accepted" (the account owner's choice) wins over the open line.
            new_minute(&i);
            i.set_call_settings(serde_json::from_value(json!({ "calls_from": "accepted" })).unwrap()).await?;
            assert!(!rings(&i, &events, STRANGER, "call-20").await);
            assert_eq!(refusals(&i), 2);
            i.set_call_settings(serde_json::from_value(json!({ "calls_from": "everyone" })).unwrap()).await?;

            // Calls turned off win too: `calls_disabled`, no ring.
            new_minute(&i);
            i.set_call_settings(CallSettingsPatch { allow_calls: Some(false), ..Default::default() }).await?;
            assert!(!rings(&i, &events, STRANGER, "call-21").await);
            i.set_call_settings(CallSettingsPatch { allow_calls: Some(true), ..Default::default() }).await?;

            // Off again: the stranger's three calls were used up long ago.
            new_minute(&i);
            i.set_open_line(patch(json!({ "password": PW, "enabled": false }))).await?;
            assert!(!rings(&i, &events, STRANGER, "call-22").await);
            assert_eq!(refusals(&i), 3);

            // Calls that rang with the open line on count towards the usual three.
            new_minute(&i);
            i.set_open_line(patch(json!({ "password": PW, "enabled": true }))).await?;
            assert!(rings(&i, &events, NEWCOMER, "new-0").await && rings(&i, &events, NEWCOMER, "new-1").await);
            i.set_open_line(patch(json!({ "password": PW, "enabled": false }))).await?;
            assert!(rings(&i, &events, NEWCOMER, "new-2").await, "the third");
            new_minute(&i);
            assert!(!rings(&i, &events, NEWCOMER, "new-3").await, "then need_permission");
            assert_eq!(refusals(&i), 4);
            Ok(())
        })
        .await
        .unwrap();
    }
}
