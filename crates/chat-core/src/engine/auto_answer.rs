//! Auto-answer: a device the user leaves somewhere on purpose (an old phone as a baby monitor,
//! a computer by an elderly parent) takes one-to-one calls by itself, without anyone tapping
//! Answer. The core decides whether an incoming offer is auto-answered (`auto_answer` on the
//! `call_signal` event, engine/calls.rs); the UI only obeys.
//!
//! * `enabled` (default off).
//! * `who`: `anyone` (every call that would ring here), `contacts` (callers in our contacts),
//!   or `listed` (default): at most [`MAX_ACCOUNTS`] accounts the user picked. Each listed
//!   account is stored with the fingerprint of its identity key as it was when it was listed;
//!   while the key we hold for it differs, the entry is `suspended` and its calls ring as usual,
//!   until the user lists it again (with the password). A key we do not know yet cannot be
//!   listed: trusting whatever key shows up first would let whoever answers for that account
//!   first see through the camera.
//! * `video` (default on): off answers with the microphone only, even a video call.
//!
//! Unlike the other call settings (engine/call_settings.rs) this one belongs to this device
//! alone: it is never put in the vault settings record nor in a backup, so it never reaches
//! the account's other devices (the phone in the user's pocket must keep ringing). Changing it
//! needs the account password, also on a profile that opens by itself ("remember the
//! password"): whoever holds the unlocked device must not be able to turn it into a camera.
//!
//! An auto-answered call is not silenced by do not disturb, a notification profile or a muted
//! chat: the device is set up to answer. Everything else still applies: blocked callers, calls
//! turned off, the limits on strangers, stale offers. Group calls never auto-answer.

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use super::Inner;
use crate::error::{CoreError, ErrorCode, Result};

const KV_KEY: &str = "auto_answer";
/// Most accounts that may be listed.
pub const MAX_ACCOUNTS: usize = 20;

/// Whose calls are answered by themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoAnswerWho {
    /// Every call that would ring here, a stranger's too.
    Anyone,
    /// Callers in our contacts.
    Contacts,
    /// Only the listed accounts. Also what an unknown value (from a newer version) reads as:
    /// the most restrictive choice.
    #[default]
    #[serde(other)]
    Listed,
}

/// A listed account and the fingerprint (engine/trust.rs `key_fingerprint`) of its identity
/// key when it was listed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ListedAccount {
    account_id: String,
    key_fp: String,
}

/// Stored setting, in this device's database only. A record that cannot be read (damaged, or
/// in a shape this version does not know) reads as off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct AutoAnswerRecord {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    who: AutoAnswerWho,
    #[serde(default)]
    accounts: Vec<ListedAccount>,
    #[serde(default = "default_true")]
    video: bool,
}

fn default_true() -> bool {
    true
}

impl Default for AutoAnswerRecord {
    fn default() -> Self {
        AutoAnswerRecord { enabled: false, who: AutoAnswerWho::Listed, accounts: Vec::new(), video: true }
    }
}

/// A listed account as the UIs see it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AutoAnswerAccount {
    pub account_id: String,
    /// The account's identity key is not the one it had when it was listed: its calls are not
    /// answered by themselves until the user lists it again.
    pub suspended: bool,
}

/// Payload of `get_auto_answer` / `set_auto_answer` and of the `auto_answer_changed` event.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AutoAnswer {
    pub enabled: bool,
    pub who: AutoAnswerWho,
    pub video: bool,
    pub accounts: Vec<AutoAnswerAccount>,
}

/// `set_auto_answer`: the password always; absent fields stay as they are. `accounts` is the
/// whole new list.
#[derive(Default, Deserialize)]
pub struct AutoAnswerPatch {
    #[serde(default)]
    pub password: String,
    pub enabled: Option<bool>,
    pub who: Option<AutoAnswerWho>,
    pub video: Option<bool>,
    pub accounts: Option<Vec<String>>,
}

impl Inner {
    fn auto_answer_record(&self) -> AutoAnswerRecord {
        self.db.borrow().kv_get_json(KV_KEY).ok().flatten().unwrap_or_default()
    }

    /// Fingerprint of the identity key we hold for `account_id` (pinned by a session, a scan or
    /// the transparency log); None when we have none yet.
    fn pinned_key_fp(&self, account_id: &str) -> Option<String> {
        let key: Option<Vec<u8>> = self
            .db
            .borrow()
            .conn
            .query_row("SELECT identity_key FROM identities WHERE account_id = ?1", [account_id], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        key.map(|k| super::trust::key_fingerprint(&k))
    }

    /// A listed account whose key changed since it was listed.
    fn listed_suspended(&self, a: &ListedAccount) -> bool {
        self.pinned_key_fp(&a.account_id).as_deref() != Some(a.key_fp.as_str())
    }

    pub fn get_auto_answer(&self) -> AutoAnswer {
        self.auto_answer_of(&self.auto_answer_record())
    }

    fn auto_answer_of(&self, r: &AutoAnswerRecord) -> AutoAnswer {
        let accounts = r
            .accounts
            .iter()
            .map(|a| AutoAnswerAccount { account_id: a.account_id.clone(), suspended: self.listed_suspended(a) })
            .collect();
        AutoAnswer { enabled: r.enabled, who: r.who, video: r.video, accounts }
    }

    pub async fn set_auto_answer(&self, patch: AutoAnswerPatch) -> Result<AutoAnswer> {
        self.require_lock_password(&patch.password).await?;
        let cur = self.auto_answer_record();
        let accounts = match patch.accounts {
            None => cur.accounts,
            Some(ids) => self.listed_accounts(ids)?,
        };
        let r = AutoAnswerRecord {
            enabled: patch.enabled.unwrap_or(cur.enabled),
            who: patch.who.unwrap_or(cur.who),
            accounts,
            video: patch.video.unwrap_or(cur.video),
        };
        self.db.borrow().kv_set_json(KV_KEY, &r)?;
        let state = self.auto_answer_of(&r);
        self.emit("auto_answer_changed", &state);
        Ok(state)
    }

    /// The new list, each account with the key we hold for it now. For one already listed and
    /// not suspended that is the key it was listed with; one listed again while suspended is
    /// confirmed with its current key (the user saw it suspended and chose it again).
    fn listed_accounts(&self, ids: Vec<String>) -> Result<Vec<ListedAccount>> {
        let me = self.me().unwrap_or_default();
        let mut out: Vec<ListedAccount> = Vec::new();
        for id in ids {
            let id = id.trim().to_string();
            if id.is_empty() || out.iter().any(|a| a.account_id == id) {
                continue;
            }
            if out.len() >= MAX_ACCOUNTS {
                return Err(CoreError::invalid(format!("at most {MAX_ACCOUNTS} accounts can answer by themselves")));
            }
            if id == me {
                return Err(CoreError::invalid("our own account cannot be listed"));
            }
            if self.is_blocked(&id) {
                return Err(CoreError::invalid(format!("{id} is blocked")));
            }
            let Some(key_fp) = self.pinned_key_fp(&id) else {
                return Err(CoreError::new(
                    ErrorCode::NotFound,
                    format!("no identity key known yet for {id}: exchange a message with them, or open their safety number, first"),
                ));
            };
            out.push(ListedAccount { account_id: id, key_fp });
        }
        Ok(out)
    }

    /// Whether an incoming one-to-one offer from `from` is answered by itself, and if so
    /// whether with the camera (`Some(video)`). Decided once per offer (engine/calls.rs
    /// `handle_call_signal`), after the checks every offer goes through; it does not say the
    /// offer rings (a stranger past its limit still does not).
    pub(super) fn auto_answer_offer(&self, from: &str) -> Option<bool> {
        let r = self.auto_answer_record();
        if !r.enabled || !self.calls_allowed() || self.is_blocked(from) || self.me().is_ok_and(|me| me == from) {
            return None;
        }
        let allowed = match r.who {
            AutoAnswerWho::Anyone => true,
            AutoAnswerWho::Contacts => self.is_contact(from),
            AutoAnswerWho::Listed => r.accounts.iter().any(|a| a.account_id == from && !self.listed_suspended(a)),
        };
        allowed.then_some(r.video)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::content::CallSignal;
    use crate::crypto::AccountSecret;
    use crate::engine::{Core, CoreConfig, EventSink, Inner, DND_FOREVER};
    use crate::model::AccountInfo;
    use crate::util::now_ms;
    use serde_json::{json, Value};
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    const PW: &str = "auto answer pass 1";
    const ME: &str = "00000000-0000-4000-8000-000000000001";
    pub(in crate::engine) const FRIEND: &str = "00000000-0000-4000-8000-000000000002";
    pub(in crate::engine) const KNOWN: &str = "00000000-0000-4000-8000-000000000003";
    const STRANGER: &str = "00000000-0000-4000-8000-000000000004";
    const BLOCKED: &str = "00000000-0000-4000-8000-000000000005";
    const NO_KEY: &str = "00000000-0000-4000-8000-000000000006";

    #[derive(Default)]
    pub(in crate::engine) struct Events(Mutex<Vec<(String, Value)>>);
    impl EventSink for Events {
        fn emit(&self, e: &str, v: Value) {
            self.0.lock().unwrap().push((e.to_string(), v));
        }
    }

    impl Events {
        pub(in crate::engine) fn take(&self, name: &str) -> Vec<Value> {
            let mut all = self.0.lock().unwrap();
            let (hit, rest): (Vec<_>, Vec<_>) = all.drain(..).partition(|(e, _)| e == name);
            *all = rest;
            hit.into_iter().map(|(_, v)| v).collect()
        }
    }

    /// An audio offer as libwebrtc writes it (engine/call_checks.rs accepts it).
    pub(in crate::engine) fn audio_offer() -> String {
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
            "a=fingerprint:sha-256 4A:AD:B9:B1:3F:82:18:3B:54:02:12:DF:3E:5D:49:6B:19:E5:7C:AB:3D:B4:0A:3E:4E:A9:66:9F:12:E5:8A:01",
            "a=setup:actpass",
            "a=mid:0",
            "a=sendrecv",
            "a=msid:5c3b1a 7f0a52c1-3c1e-4f0e-9a52-6d1a0b0c9e11",
            "a=rtcp-mux",
            "a=rtpmap:111 opus/48000/2",
            "",
        ]
        .join("\r\n")
    }

    pub(in crate::engine) fn start(events: Arc<Events>, dir: &tempfile::TempDir) -> Core {
        let secrets: Arc<dyn crate::secrets::SecretStore> = Arc::new(crate::secrets::MemorySecrets::default());
        Core::start_with_secrets(
            CoreConfig { data_dir: dir.path().to_path_buf(), db_key: [9u8; 32], default_server_url: String::new(), platform: "test".into(), events },
            Some(secrets),
        )
        .unwrap()
    }

    /// Logged in (no server behind it), data locked with `PW`, and a few people: a contact, a
    /// known person whose chat we accepted, a stranger whose chat we did not, someone blocked,
    /// and a contact whose key we do not hold yet.
    pub(in crate::engine) async fn setup(i: &Rc<Inner>) -> Result<()> {
        let account = AccountInfo { account_id: ME.into(), number: "100".into(), device_id: 1, server_url: "http://127.0.0.1:9".into() };
        i.set_session(account, "token".into(), &AccountSecret([3u8; 32]), 1)?;
        i.lock_with_password(PW).await?;
        let db = i.db.borrow();
        db.conn.execute_batch(&format!(
            "INSERT INTO contacts (account_id, number, is_contact, blocked) VALUES
                ('{FRIEND}', '200', 1, 0), ('{KNOWN}', '300', 0, 0), ('{STRANGER}', '400', 0, 0),
                ('{BLOCKED}', '500', 1, 1), ('{NO_KEY}', '600', 1, 0);
             INSERT INTO identities (account_id, identity_key, first_seen) VALUES
                ('{FRIEND}', x'0501', 0), ('{KNOWN}', x'0502', 0), ('{STRANGER}', x'0503', 0), ('{BLOCKED}', x'0504', 0);
             INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES
                ('c-friend', 'direct', '{FRIEND}', 0, 0, 1), ('c-known', 'direct', '{KNOWN}', 0, 0, 1),
                ('c-stranger', 'direct', '{STRANGER}', 0, 0, 0);"
        ))?;
        Ok(())
    }

    fn patch(v: Value) -> AutoAnswerPatch {
        serde_json::from_value(v).unwrap()
    }

    /// A fresh offer from `from` arrives; the `call_signal` events it produced.
    async fn offer(i: &Rc<Inner>, events: &Events, from: &str, call_id: &str) -> Vec<Value> {
        let s = CallSignal {
            call_id: call_id.into(),
            kind: "offer".into(),
            data: json!({ "sdp": audio_offer(), "video": true }),
            target_device: None,
            group_id: None,
        };
        i.handle_call_signal(from, 1, now_ms(), s).await.unwrap();
        events.take("call_signal")
    }

    /// Whether the offer rang here and was marked to answer by itself.
    async fn answered(i: &Rc<Inner>, events: &Events, from: &str, call_id: &str) -> Option<bool> {
        let ev = offer(i, events, from, call_id).await;
        assert!(ev.len() <= 1);
        ev.first().map(|e| e["auto_answer"].as_bool().unwrap())
    }

    #[test]
    fn defaults_and_old_records() {
        let d = AutoAnswerRecord::default();
        assert!(!d.enabled && d.who == AutoAnswerWho::Listed && d.accounts.is_empty() && d.video);
        let r: AutoAnswerRecord = serde_json::from_str("{}").unwrap();
        assert_eq!(r, d);
        // An unknown choice (a newer version) reads as the most restrictive one.
        let r: AutoAnswerRecord = serde_json::from_str(r#"{"enabled":true,"who":"family"}"#).unwrap();
        assert_eq!((r.enabled, r.who), (true, AutoAnswerWho::Listed));
        assert_eq!(serde_json::to_value(AutoAnswerWho::Anyone).unwrap(), "anyone");
        assert!(crate::engine::call_checks::valid_sdp(&audio_offer()));
    }

    #[tokio::test]
    async fn set_needs_the_password_and_checks_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = start(events.clone(), &dir);
        core.run(|i| async move {
            setup(&i).await?;
            assert_eq!(i.get_auto_answer(), AutoAnswer { enabled: false, who: AutoAnswerWho::Listed, video: true, accounts: vec![] });

            // No password, a wrong one: refused, nothing changes. Also with "remember the
            // password" on (the profile opens by itself, the password is asked all the same).
            for pw in ["", "nope"] {
                let e = i.set_auto_answer(patch(json!({ "password": pw, "enabled": true }))).await.unwrap_err();
                assert_eq!(e.code, ErrorCode::InvalidPassword);
            }
            i.set_auto_unlock(true, Some(PW)).await?;
            assert!(i.auto_unlock_enabled());
            let e = i.set_auto_answer(patch(json!({ "password": "nope", "enabled": true }))).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidPassword);
            assert!(!i.get_auto_answer().enabled);

            let st = i.set_auto_answer(patch(json!({ "password": PW, "enabled": true, "accounts": [FRIEND, KNOWN, FRIEND] }))).await?;
            let ids: Vec<&str> = st.accounts.iter().map(|a| a.account_id.as_str()).collect();
            assert_eq!(ids, [FRIEND, KNOWN], "listed once each, in order");
            assert!(st.enabled && st.accounts.iter().all(|a| !a.suspended));
            // A patch keeps the other fields.
            let st = i.set_auto_answer(patch(json!({ "password": PW, "video": false }))).await?;
            assert!(st.enabled && !st.video && st.accounts.len() == 2);

            // Ourselves, someone blocked, someone whose key we do not hold: refused, the list stays.
            let e = i.set_auto_answer(patch(json!({ "password": PW, "accounts": [ME] }))).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidInput);
            let e = i.set_auto_answer(patch(json!({ "password": PW, "accounts": [BLOCKED] }))).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidInput);
            let e = i.set_auto_answer(patch(json!({ "password": PW, "accounts": [FRIEND, NO_KEY] }))).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::NotFound);
            assert_eq!(i.get_auto_answer().accounts.len(), 2);

            // At most 20.
            let many: Vec<String> = (0..21).map(|n| format!("00000000-0000-4000-8000-1000000000{n:02}")).collect();
            {
                let db = i.db.borrow();
                for id in &many {
                    db.conn.execute("INSERT INTO identities (account_id, identity_key, first_seen) VALUES (?1, x'0599', 0)", [id])?;
                }
            }
            let e = i.set_auto_answer(patch(json!({ "password": PW, "accounts": many }))).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidInput);
            let st = i.set_auto_answer(patch(json!({ "password": PW, "accounts": &many[..20] }))).await?;
            assert_eq!(st.accounts.len(), 20);
            let st = i.set_auto_answer(patch(json!({ "password": PW, "accounts": [], "enabled": false }))).await?;
            assert_eq!(st, AutoAnswer { enabled: false, who: AutoAnswerWho::Listed, video: false, accounts: vec![] });
            Ok(())
        })
        .await
        .unwrap();
        let changes = events.take("auto_answer_changed");
        assert_eq!(changes.len(), 4, "every change that was made, none of the refused ones");
        assert_eq!(changes[0]["accounts"][0], json!({ "account_id": FRIEND, "suspended": false }));
    }

    #[tokio::test]
    async fn who_is_answered() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = start(events.clone(), &dir);
        let ev = events.clone();
        core.run(|i| async move {
            let events = ev;
            setup(&i).await?;
            // Off by default: every call rings as usual.
            assert_eq!(answered(&i, &events, FRIEND, "c-1").await, Some(false));

            // Listed: only the accounts on the list.
            i.set_auto_answer(patch(json!({ "password": PW, "enabled": true, "accounts": [KNOWN] }))).await?;
            assert_eq!(answered(&i, &events, KNOWN, "c-2").await, Some(true));
            assert_eq!(answered(&i, &events, FRIEND, "c-3").await, Some(false));
            assert_eq!(answered(&i, &events, STRANGER, "c-4").await, Some(false));
            assert_eq!(answered(&i, &events, BLOCKED, "c-5").await, None, "blocked: nothing at all");

            // Contacts: contacts only (the known person is not one).
            i.set_auto_answer(patch(json!({ "password": PW, "who": "contacts" }))).await?;
            assert_eq!(answered(&i, &events, FRIEND, "c-6").await, Some(true));
            assert_eq!(answered(&i, &events, KNOWN, "c-7").await, Some(false));
            assert_eq!(answered(&i, &events, STRANGER, "c-8").await, Some(false));

            // Anyone: a stranger too, while its calls ring at all (the first few).
            i.set_auto_answer(patch(json!({ "password": PW, "who": "anyone" }))).await?;
            assert_eq!(answered(&i, &events, STRANGER, "c-9").await, Some(true));
            assert_eq!(answered(&i, &events, KNOWN, "c-10").await, Some(true));
            for n in 11..20 {
                let _ = answered(&i, &events, STRANGER, &format!("c-{n}")).await;
            }
            assert_eq!(answered(&i, &events, STRANGER, "c-20").await, None, "past the stranger limits it does not ring");

            // With the camera unless the user said microphone only.
            let ev = offer(&i, &events, FRIEND, "c-21").await;
            assert_eq!((ev[0]["auto_answer"].as_bool(), ev[0]["auto_answer_video"].as_bool()), (Some(true), Some(true)));
            i.set_auto_answer(patch(json!({ "password": PW, "video": false }))).await?;
            let ev = offer(&i, &events, FRIEND, "c-22").await;
            assert_eq!((ev[0]["auto_answer"].as_bool(), ev[0]["auto_answer_video"].as_bool()), (Some(true), Some(false)));

            // Calls turned off: nothing rings, nothing answers.
            i.set_call_settings(crate::engine::CallSettingsPatch { allow_calls: Some(false), ..Default::default() }).await?;
            assert_eq!(answered(&i, &events, FRIEND, "c-23").await, None);
            i.set_call_settings(crate::engine::CallSettingsPatch { allow_calls: Some(true), ..Default::default() }).await?;

            // Only offers: the other signals of the call, and our own devices, never say so.
            let s = CallSignal { call_id: "c-22".into(), kind: "hangup".into(), data: json!({}), target_device: None, group_id: None };
            i.handle_call_signal(FRIEND, 1, now_ms(), s).await?;
            let s = CallSignal { call_id: "c-22".into(), kind: "hangup".into(), data: json!({}), target_device: None, group_id: None };
            i.handle_call_signal(ME, 2, now_ms(), s).await?;
            let ev = events.take("call_signal");
            assert_eq!(ev.len(), 2);
            assert!(ev.iter().all(|e| e["auto_answer"] == false && e["auto_answer_video"] == false));
            Ok(())
        })
        .await
        .unwrap();
    }

    /// A listed account whose identity key changes is suspended: its calls ring as usual until
    /// the user lists it again with the password.
    #[tokio::test]
    async fn a_changed_key_suspends_the_account() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = start(events.clone(), &dir);
        let ev = events.clone();
        core.run(|i| async move {
            let events = ev;
            setup(&i).await?;
            i.set_auto_answer(patch(json!({ "password": PW, "enabled": true, "accounts": [FRIEND, KNOWN] }))).await?;
            assert_eq!(answered(&i, &events, FRIEND, "k-1").await, Some(true));

            i.db.borrow().conn.execute("UPDATE identities SET identity_key = x'05ff' WHERE account_id = ?1", [FRIEND])?;
            let st = i.get_auto_answer();
            assert_eq!(st.accounts, [
                AutoAnswerAccount { account_id: FRIEND.into(), suspended: true },
                AutoAnswerAccount { account_id: KNOWN.into(), suspended: false },
            ]);
            assert_eq!(answered(&i, &events, FRIEND, "k-2").await, Some(false), "it rings, it is not answered");
            assert_eq!(answered(&i, &events, KNOWN, "k-3").await, Some(true));

            // Changing something else keeps it suspended; listing it again confirms the new key.
            let st = i.set_auto_answer(patch(json!({ "password": PW, "video": false }))).await?;
            assert!(st.accounts[0].suspended);
            let e = i.set_auto_answer(patch(json!({ "password": "nope", "accounts": [FRIEND, KNOWN] }))).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidPassword);
            let st = i.set_auto_answer(patch(json!({ "password": PW, "accounts": [FRIEND, KNOWN] }))).await?;
            assert!(st.accounts.iter().all(|a| !a.suspended));
            assert_eq!(answered(&i, &events, FRIEND, "k-4").await, Some(true));
            Ok(())
        })
        .await
        .unwrap();
    }

    /// Do not disturb, a muted chat: an auto-answered caller still gets through, the others are
    /// silenced as before (a missed call, no event).
    #[tokio::test]
    async fn quiet_hours_do_not_stop_an_auto_answer() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = start(events.clone(), &dir);
        let ev = events.clone();
        core.run(|i| async move {
            let events = ev;
            setup(&i).await?;
            i.set_auto_answer(patch(json!({ "password": PW, "enabled": true, "accounts": [FRIEND] }))).await?;
            i.set_dnd(DND_FOREVER).await?;
            assert_eq!(answered(&i, &events, FRIEND, "d-1").await, Some(true));
            assert_eq!(answered(&i, &events, KNOWN, "d-2").await, None, "silenced");
            assert!(events.take("missed_call").iter().any(|m| m["call_id"] == "d-2"));
            assert_eq!(answered(&i, &events, STRANGER, "d-3").await, None, "silenced, its stranger call not used up");

            // Anyone: a stranger's call that rings is answered through do not disturb too.
            i.set_auto_answer(patch(json!({ "password": PW, "who": "anyone" }))).await?;
            assert_eq!(answered(&i, &events, STRANGER, "d-4").await, Some(true));
            i.set_dnd(0).await?;

            // A muted chat whose calls do not ring.
            i.set_auto_answer(patch(json!({ "password": PW, "who": "listed" }))).await?;
            i.db.borrow().conn.execute("UPDATE conversations SET muted_until = -1 WHERE id IN ('c-friend', 'c-known')", [])?;
            i.set_chat_notify("c-friend", super::super::chat_alerts::ChatNotify { calls: Some(false), ..Default::default() })?;
            i.set_chat_notify("c-known", super::super::chat_alerts::ChatNotify { calls: Some(false), ..Default::default() })?;
            assert_eq!(answered(&i, &events, KNOWN, "d-5").await, None, "muted: silenced");
            assert_eq!(answered(&i, &events, FRIEND, "d-6").await, Some(true));
            Ok(())
        })
        .await
        .unwrap();
    }

    /// The setting stays on this device: the vault settings record (what the account's other
    /// devices and backups get) never carries it.
    #[tokio::test]
    async fn never_in_the_vault() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = start(events.clone(), &dir);
        core.run(|i| async move {
            setup(&i).await?;
            i.set_call_settings(crate::engine::CallSettingsPatch { relay_only: Some(true), ..Default::default() }).await?;
            i.set_auto_answer(patch(json!({ "password": PW, "enabled": true, "who": "anyone", "accounts": [FRIEND] }))).await?;
            let record = i.backup_record("settings")?.expect("a settings record");
            let text = String::from_utf8(record).unwrap();
            assert!(text.contains("relay_only"), "the call settings are there");
            assert!(!text.contains("auto_answer") && !text.contains("anyone") && !text.contains(FRIEND), "{text}");
            Ok(())
        })
        .await
        .unwrap();
    }
}
