//! Call privacy settings (per account, the same on all our devices):
//!
//! * `allow_calls` (default on): when off, one-to-one offers do not ring on any of our devices
//!   and leave no history; the caller's device is told `hangup` with reason `calls_disabled`.
//!   Group calls do not ring either, and this device cannot start, join or place calls.
//! * `relay_only` (default off): every call of ours goes through the TURN relay only
//!   (iceTransportPolicy "relay"), so no peer learns our IP address. The core reports it to the
//!   UIs as `relay` on call events and also drops any non-relay candidate we would send, in
//!   ICE signals and inside the SDP (defense in depth: with the relay policy WebRTC gathers none).
//!   It is the user's own choice; whether it counts for calls is the server's `relay_policy`
//!   below. Direct file transfers (engine/file_transfers.rs) always follow the choice itself.
//! * `relay_strangers` (read only, default off) is not ours but the server's: the operator's
//!   `calls_relay_strangers` setting, announced in `/v1/info` and read each time the connection
//!   comes up. While it is on, calls with anyone who is not our contact are relayed the same
//!   way (`relays_stranger`, used by engine/calls.rs and engine/group_calls.rs), so a stranger
//!   never learns our IP address. A server that does not say (an older one) means off: such
//!   calls then connect like any other. Relaying costs the operator's relay bandwidth, which
//!   is why it is theirs to turn on.
//! * `relay_policy` (read only, default `user`) is the server's too: the operator's
//!   `calls_relay_policy` setting, read the same way. `user` respects each user's `relay_only`;
//!   `direct` ignores it, so every call tries the direct path and the relay is only the usual
//!   fallback; `relay` relays every call. It never changes the stored `relay_only`.
//!   `calls_relay_only` is the answer the call paths use; `relay_strangers` applies beside it.
//! * `calls_from` (default `everyone`): who may ring us one-to-one. `everyone` keeps the rule
//!   of message requests (engine/calls.rs): the first few calls of someone whose chat we have
//!   not accepted ring, the rest are refused, and their offers are rate limited. `accepted`
//!   rings only for people whose direct chat is accepted (engine/requests.rs: a contact, a chat
//!   we started, wrote in or accepted); anyone else's call is treated like a stranger's over the
//!   limit: a missed call in their chat and a `need_permission` hangup to the caller. It wins
//!   over a device's open line (engine/open_line.rs). Group calls keep their own rule (they
//!   ring in groups we accepted).
//! * `low_data` (default `mobile`): "use less data for calls". `always` caps every call low
//!   (about 300 kbps per peer), `mobile` only while a phone is on mobile data, `never` keeps the
//!   normal caps. The UIs apply it to the senders (bitrate caps); desktop and web have no mobile
//!   data, so for them `mobile` means the normal caps.
//!
//! * `defaults` (read only): the operator's defaults for two settings the phone apps keep on
//!   the device ("show who is calling", "calls in the phone's call history"), from the
//!   `defaults` object of `/v1/info`, read with `relay_strangers`. They only apply while the
//!   user has not chosen; each absent value means the app's own default.
//! * `rules` (read only): how the operator wants calls to be set up (engine/call_rules.rs), read
//!   the same way.
//!
//! Like do not disturb (engine/dnd.rs), the settings reach our other devices through the vault
//! settings record (engine/vault.rs); the newest change wins.

use serde::{Deserialize, Serialize};

use super::call_rules::CallRules;
use super::Inner;
use crate::api::{ClientDefaultsDto, ServerInfoDto};
use crate::error::Result;
use crate::util::now_ms;

const KV_KEY: &str = "call_settings";
/// The server's `calls_relay_strangers` as last read from `/v1/info` (bool; absent = off).
const RELAY_STRANGERS_KEY: &str = "calls_relay_strangers";
/// The server's `calls_relay_policy` as last read from `/v1/info` ([`RelayPolicy`]; absent = user).
const RELAY_POLICY_KEY: &str = "calls_relay_policy";
/// The server's `defaults` as last read from `/v1/info` (absent = none).
const CLIENT_DEFAULTS_KEY: &str = "client_defaults";
/// The server's `call_rules` as last read from `/v1/info` ([`CallRules`]; absent = the defaults).
const CALL_RULES_KEY: &str = "call_rules";

/// "Use less data for calls".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LowData {
    /// Every call is capped low.
    Always,
    /// Always the normal caps.
    Never,
    /// Low only on mobile data (a phone not on Wi-Fi); the normal caps on Wi-Fi. Also what an
    /// unknown value (from a newer device) reads as.
    #[default]
    #[serde(other)]
    Mobile,
}

/// The server's rule for relaying calls: whether the user's own relay-only setting counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayPolicy {
    /// The user's setting is ignored: calls connect directly when they can.
    Direct,
    /// Every call goes through the relay only.
    Relay,
    /// The user's setting is respected. Also what an unknown value (from a newer server) reads as.
    #[default]
    #[serde(other)]
    User,
}

/// Who may ring us one-to-one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallsFrom {
    /// Only people whose direct chat is accepted (contacts included).
    Accepted,
    /// Everyone, strangers within the limits of message requests. Also what an unknown value
    /// (from a newer device) reads as.
    #[default]
    #[serde(other)]
    Everyone,
}

/// Stored setting (also the vault copy).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CallSettingsRecord {
    #[serde(default = "default_true")]
    pub allow_calls: bool,
    #[serde(default)]
    pub relay_only: bool,
    #[serde(default)]
    pub low_data: LowData,
    #[serde(default)]
    pub calls_from: CallsFrom,
    /// When it was changed (ms), to keep the newest change across devices; 0 = never set.
    #[serde(default)]
    pub updated_at: i64,
}

fn default_true() -> bool {
    true
}

impl Default for CallSettingsRecord {
    fn default() -> Self {
        CallSettingsRecord { allow_calls: true, relay_only: false, low_data: LowData::Mobile, calls_from: CallsFrom::Everyone, updated_at: 0 }
    }
}

/// Payload of `get_call_settings` / `set_call_settings` and of the `call_settings_changed` event.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CallSettings {
    pub allow_calls: bool,
    pub relay_only: bool,
    pub low_data: LowData,
    pub calls_from: CallsFrom,
    /// The server's setting, not ours (`set_call_settings` cannot change it): calls with people
    /// who are not our contacts go through the relay only. The UIs use it for the calls they
    /// place; for the others the call events say `relay`.
    pub relay_strangers: bool,
    /// The server's setting, not ours either: whether `relay_only` counts for calls. The UIs
    /// apply it to the calls they place and show the switch accordingly.
    pub relay_policy: RelayPolicy,
    /// The server's defaults for settings the apps keep on the device (each null when the
    /// server does not say).
    pub defaults: ClientDefaultsDto,
    /// The server's rules for calls, not ours either.
    pub rules: CallRules,
}

/// `set_call_settings`: absent fields stay as they are.
#[derive(Debug, Default, Deserialize)]
pub struct CallSettingsPatch {
    pub allow_calls: Option<bool>,
    pub relay_only: Option<bool>,
    pub low_data: Option<LowData>,
    pub calls_from: Option<CallsFrom>,
}


impl Inner {
    pub(super) fn call_settings_record(&self) -> CallSettingsRecord {
        self.db.borrow().kv_get_json(KV_KEY).ok().flatten().unwrap_or_default()
    }

    pub fn get_call_settings(&self) -> CallSettings {
        self.call_settings_of(self.call_settings_record())
    }

    fn call_settings_of(&self, r: CallSettingsRecord) -> CallSettings {
        CallSettings {
            allow_calls: r.allow_calls,
            relay_only: r.relay_only,
            low_data: r.low_data,
            calls_from: r.calls_from,
            relay_strangers: self.relay_strangers(),
            relay_policy: self.relay_policy(),
            defaults: self.client_defaults(),
            rules: self.call_rules(),
        }
    }

    /// Calls may ring here and be placed from here.
    pub fn calls_allowed(&self) -> bool {
        self.call_settings_record().allow_calls
    }

    /// Only people whose direct chat is accepted may ring us one-to-one.
    pub(super) fn calls_from_accepted_only(&self) -> bool {
        self.call_settings_record().calls_from == CallsFrom::Accepted
    }

    /// The user's own choice that every call goes through the TURN relay only. For calls ask
    /// [`Inner::calls_relay_only`], which also applies the server's policy.
    pub fn relay_only(&self) -> bool {
        self.call_settings_record().relay_only
    }

    /// Whether every call of ours goes through the TURN relay only: the user's choice, unless the
    /// server's policy decides. Relaying strangers ([`Inner::relays_stranger`]) is separate and
    /// checked beside it.
    pub fn calls_relay_only(&self) -> bool {
        match self.relay_policy() {
            RelayPolicy::User => self.relay_only(),
            RelayPolicy::Direct => false,
            RelayPolicy::Relay => true,
        }
    }

    /// The server's relay policy for calls (its `calls_relay_policy` setting, as last read; the
    /// user decides when it never said, or when it cannot be read).
    pub fn relay_policy(&self) -> RelayPolicy {
        self.db.borrow().kv_get_json(RELAY_POLICY_KEY).ok().flatten().unwrap_or_default()
    }

    /// The server relays the calls with people who are not contacts (its `calls_relay_strangers`
    /// setting, as last read; off when it never said, or when it cannot be read).
    pub fn relay_strangers(&self) -> bool {
        self.db.borrow().kv_get_json(RELAY_STRANGERS_KEY).ok().flatten().unwrap_or(false)
    }

    /// Whether a call with `account_id` must go through the TURN relay only because they are a
    /// stranger: the server's setting is on and the account is neither a contact nor ourselves.
    /// The rule for all calls ([`Inner::calls_relay_only`]) is separate and checked beside it.
    pub(super) fn relays_stranger(&self, account_id: &str) -> bool {
        self.relay_strangers() && !self.is_contact(account_id) && !self.session().is_ok_and(|s| s.account.account_id == account_id)
    }

    /// Remembers what the server says about relaying the calls with strangers, and tells the
    /// UIs when it changed.
    pub(super) fn note_relay_strangers(&self, on: bool) -> Result<()> {
        if self.relay_strangers() == on {
            return Ok(());
        }
        self.db.borrow().kv_set_json(RELAY_STRANGERS_KEY, &on)?;
        self.emit("call_settings_changed", &self.get_call_settings());
        Ok(())
    }

    /// Remembers the server's relay policy, and tells the UIs when it changed.
    pub(super) fn note_relay_policy(&self, policy: RelayPolicy) -> Result<()> {
        if self.relay_policy() == policy {
            return Ok(());
        }
        self.db.borrow().kv_set_json(RELAY_POLICY_KEY, &policy)?;
        self.emit("call_settings_changed", &self.get_call_settings());
        Ok(())
    }

    /// The server's defaults for settings the apps keep on the device, as last read.
    pub fn client_defaults(&self) -> ClientDefaultsDto {
        self.db.borrow().kv_get_json(CLIENT_DEFAULTS_KEY).ok().flatten().unwrap_or_default()
    }

    /// Remembers the server's defaults, and tells the UIs when they changed.
    pub(super) fn note_client_defaults(&self, d: ClientDefaultsDto) -> Result<()> {
        if self.client_defaults() == d {
            return Ok(());
        }
        self.db.borrow().kv_set_json(CLIENT_DEFAULTS_KEY, &d)?;
        self.emit("call_settings_changed", &self.get_call_settings());
        Ok(())
    }

    /// The server's rules for calls, as last read (the defaults when it never said).
    pub fn call_rules(&self) -> CallRules {
        self.db.borrow().kv_get_json(CALL_RULES_KEY).ok().flatten().unwrap_or_default()
    }

    /// Remembers the server's rules for calls, and tells the UIs when they changed.
    pub(super) fn note_call_rules(&self, rules: CallRules) -> Result<()> {
        if self.call_rules() == rules {
            return Ok(());
        }
        self.db.borrow().kv_set_json(CALL_RULES_KEY, &rules)?;
        self.emit("call_settings_changed", &self.get_call_settings());
        Ok(())
    }

    /// Reads the server's settings (`/v1/info`), each time the connection comes up.
    pub(super) async fn refresh_server_call_settings(&self) -> Result<()> {
        let info = self.session()?.api.info().await?;
        self.note_server_call_settings(&info)
    }

    /// What `/v1/info` says about calls; also while the connection stays up (engine/net.rs).
    pub(super) fn note_server_call_settings(&self, info: &ServerInfoDto) -> Result<()> {
        self.note_relay_strangers(info.calls_relay_strangers)?;
        self.note_relay_policy(info.calls_relay_policy)?;
        self.note_client_defaults(info.defaults.unwrap_or_default())?;
        self.note_call_rules(CallRules::read(info.call_rules.as_ref()))
    }

    pub async fn set_call_settings(&self, patch: CallSettingsPatch) -> Result<CallSettings> {
        let cur = self.call_settings_record();
        let r = CallSettingsRecord {
            allow_calls: patch.allow_calls.unwrap_or(cur.allow_calls),
            relay_only: patch.relay_only.unwrap_or(cur.relay_only),
            low_data: patch.low_data.unwrap_or(cur.low_data),
            calls_from: patch.calls_from.unwrap_or(cur.calls_from),
            updated_at: now_ms().max(cur.updated_at + 1),
        };
        self.db.borrow().kv_set_json(KV_KEY, &r)?;
        self.vault_put_settings().await;
        let state = self.call_settings_of(r);
        self.emit("call_settings_changed", &state);
        Ok(state)
    }

    /// The settings from another of our devices (vault settings record): newest change wins.
    pub(super) fn apply_synced_call_settings(&self, remote: CallSettingsRecord) -> Result<()> {
        if remote.updated_at <= self.call_settings_record().updated_at {
            return Ok(());
        }
        let before = self.get_call_settings();
        self.db.borrow().kv_set_json(KV_KEY, &remote)?;
        let after = self.get_call_settings();
        if after != before {
            self.emit("call_settings_changed", &after);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Core, CoreConfig, EventSink};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Events(Mutex<Vec<(String, serde_json::Value)>>);
    impl EventSink for Events {
        fn emit(&self, e: &str, v: serde_json::Value) {
            self.0.lock().unwrap().push((e.to_string(), v));
        }
    }

    #[test]
    fn defaults_and_old_records() {
        let d = CallSettingsRecord::default();
        assert!(d.allow_calls && !d.relay_only && d.updated_at == 0);
        // Missing fields (a record from a future or partial writer) keep the safe defaults.
        let r: CallSettingsRecord = serde_json::from_str(r#"{"updated_at":5}"#).unwrap();
        assert_eq!(r, CallSettingsRecord { allow_calls: true, relay_only: false, low_data: LowData::Mobile, calls_from: CallsFrom::Everyone, updated_at: 5 });
        // An unknown "less data" value (a newer device) reads as the default, not as an error.
        let r: CallSettingsRecord = serde_json::from_str(r#"{"low_data":"sometimes","relay_only":true}"#).unwrap();
        assert_eq!((r.low_data, r.relay_only), (LowData::Mobile, true));
        let r: CallSettingsRecord = serde_json::from_str(r#"{"low_data":"always"}"#).unwrap();
        assert_eq!(r.low_data, LowData::Always);
        assert_eq!(serde_json::to_value(LowData::Never).unwrap(), "never");
        // Who may ring: everyone unless the record says accepted; an unknown value reads as
        // the default.
        let r: CallSettingsRecord = serde_json::from_str(r#"{"calls_from":"accepted"}"#).unwrap();
        assert_eq!(r.calls_from, CallsFrom::Accepted);
        let r: CallSettingsRecord = serde_json::from_str(r#"{"calls_from":"friends_of_friends"}"#).unwrap();
        assert_eq!(r.calls_from, CallsFrom::Everyone);
        assert_eq!(serde_json::to_value(CallsFrom::Accepted).unwrap(), "accepted");
    }

    #[tokio::test]
    async fn set_and_sync() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [6u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: events.clone(),
        })
        .unwrap();
        core.run(|i| async move {
            assert_eq!(i.get_call_settings(), CallSettings { allow_calls: true, relay_only: false, low_data: LowData::Mobile, calls_from: CallsFrom::Everyone, relay_strangers: false, relay_policy: RelayPolicy::User, defaults: Default::default(), rules: Default::default() });
            assert!(i.calls_allowed() && !i.relay_only());

            let st = i.set_call_settings(CallSettingsPatch { allow_calls: Some(false), ..Default::default() }).await?;
            assert_eq!(st, CallSettings { allow_calls: false, relay_only: false, low_data: LowData::Mobile, calls_from: CallsFrom::Everyone, relay_strangers: false, relay_policy: RelayPolicy::User, defaults: Default::default(), rules: Default::default() });
            let st = i.set_call_settings(CallSettingsPatch { relay_only: Some(true), ..Default::default() }).await?;
            assert_eq!(st, CallSettings { allow_calls: false, relay_only: true, low_data: LowData::Mobile, calls_from: CallsFrom::Everyone, relay_strangers: false, relay_policy: RelayPolicy::User, defaults: Default::default(), rules: Default::default() }, "a patch keeps the other field");
            let patch: CallSettingsPatch = serde_json::from_value(serde_json::json!({ "low_data": "always" })).unwrap();
            let st = i.set_call_settings(patch).await?;
            assert_eq!(st, CallSettings { allow_calls: false, relay_only: true, low_data: LowData::Always, calls_from: CallsFrom::Everyone, relay_strangers: false, relay_policy: RelayPolicy::User, defaults: Default::default(), rules: Default::default() });
            assert!(!i.calls_allowed() && i.relay_only());
            assert!(!i.calls_from_accepted_only());
            let patch: CallSettingsPatch = serde_json::from_value(serde_json::json!({ "calls_from": "accepted" })).unwrap();
            let st = i.set_call_settings(patch).await?;
            assert_eq!(st.calls_from, CallsFrom::Accepted);
            assert_eq!((st.low_data, st.relay_only), (LowData::Always, true), "a patch keeps the other fields");
            assert!(i.calls_from_accepted_only());

            // An older change from another device loses; a newer one wins.
            let local = i.call_settings_record();
            i.apply_synced_call_settings(CallSettingsRecord { allow_calls: true, relay_only: false, low_data: LowData::Never, calls_from: CallsFrom::Everyone, updated_at: local.updated_at - 1 })?;
            assert!(!i.calls_allowed());
            i.apply_synced_call_settings(CallSettingsRecord { allow_calls: true, relay_only: false, low_data: LowData::Never, calls_from: CallsFrom::Everyone, updated_at: local.updated_at + 1 })?;
            assert!(i.calls_allowed() && !i.relay_only());
            assert_eq!(i.get_call_settings().low_data, LowData::Never, "less data syncs too");
            assert!(!i.calls_from_accepted_only(), "who may ring syncs too");
            // The same state again changes nothing visible.
            i.apply_synced_call_settings(CallSettingsRecord { allow_calls: true, relay_only: false, low_data: LowData::Never, calls_from: CallsFrom::Everyone, updated_at: local.updated_at + 2 })?;
            i.set_call_settings(CallSettingsPatch::default()).await?;
            assert!(i.call_settings_record().updated_at > local.updated_at + 2, "a local change is always the newest");
            Ok(())
        })
        .await
        .unwrap();
        let changes = events.0.lock().unwrap().iter().filter(|(e, _)| e == "call_settings_changed").count();
        assert_eq!(changes, 6, "every set, and the synced change that changed something");
    }

    /// Calls with strangers are relayed only while the server says so; the user's own
    /// relay-only setting does not depend on it.
    #[tokio::test]
    async fn relaying_strangers_follows_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [7u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: events.clone(),
        })
        .unwrap();
        core.run(|i| async move {
            {
                let db = i.db.borrow();
                db.conn.execute("INSERT INTO contacts (account_id, is_contact) VALUES ('friend', 1), ('known', 0)", [])?;
            }
            // The server never said (an older one), or says no: nobody is relayed as a stranger.
            assert!(!i.relay_strangers() && !i.get_call_settings().relay_strangers);
            for who in ["friend", "known", "stranger"] {
                assert!(!i.relays_stranger(who), "{who}: off by default");
            }
            i.note_relay_strangers(false)?;
            assert!(!i.relays_stranger("stranger"));

            // The server turns it on: everyone who is not a contact, and only them.
            i.note_relay_strangers(true)?;
            assert!(i.relay_strangers() && i.get_call_settings().relay_strangers);
            assert!(i.relays_stranger("stranger"), "never seen");
            assert!(i.relays_stranger("known"), "someone we talked to without adding them");
            assert!(!i.relays_stranger("friend"), "a contact connects directly");
            assert!(!i.relay_only(), "the user's own setting is not touched");
            // Changing our own settings neither changes nor loses the server's.
            let st = i.set_call_settings(CallSettingsPatch { relay_only: Some(true), ..Default::default() }).await?;
            assert_eq!(st, CallSettings { allow_calls: true, relay_only: true, low_data: LowData::Mobile, calls_from: CallsFrom::Everyone, relay_strangers: true, relay_policy: RelayPolicy::User, defaults: Default::default(), rules: Default::default() });
            i.note_relay_strangers(true)?;

            // And off again: back to direct, while the user's relay-only stays on.
            i.note_relay_strangers(false)?;
            assert!(!i.relays_stranger("stranger") && !i.relays_stranger("known"));
            assert!(i.relay_only() && !i.get_call_settings().relay_strangers);
            Ok(())
        })
        .await
        .unwrap();
        let changes: Vec<bool> = events
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(e, _)| e == "call_settings_changed")
            .map(|(_, v)| v["relay_strangers"] == true)
            .collect();
        assert_eq!(changes, [true, true, false], "the UIs hear of each change, and only of changes");
    }

    /// The server's relay policy decides for calls only: the user's stored choice stays as it
    /// is, keeps syncing, and still governs direct file transfers.
    #[tokio::test]
    async fn relay_policy_decides_for_calls_only() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [8u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: events.clone(),
        })
        .unwrap();
        core.run(|i| async move {
            assert_eq!(i.relay_policy(), RelayPolicy::User, "a server that never said: the user decides");
            i.note_relay_policy(RelayPolicy::User)?;
            for own in [false, true] {
                i.set_call_settings(CallSettingsPatch { relay_only: Some(own), ..Default::default() }).await?;
                let stored = i.call_settings_record();
                for (policy, relayed) in [(RelayPolicy::Direct, false), (RelayPolicy::Relay, true), (RelayPolicy::User, own)] {
                    i.note_relay_policy(policy)?;
                    i.note_relay_policy(policy)?;
                    assert_eq!(i.calls_relay_only(), relayed, "{policy:?}, own setting {own}");
                    let st = i.get_call_settings();
                    assert_eq!((st.relay_policy, st.relay_only), (policy, own), "the UIs get both");
                    assert_eq!(i.call_settings_record(), stored, "the user's choice is not touched");
                    assert_eq!(i.relay_only(), own);
                    assert_eq!(i.transfer_may_go_direct("t"), !own, "file transfers follow the user's choice under {policy:?}");
                }
            }

            // Under a policy the user's choice still changes and syncs; it counts again later.
            i.note_relay_policy(RelayPolicy::Direct)?;
            let newer = CallSettingsRecord { relay_only: false, updated_at: i.call_settings_record().updated_at + 1, ..Default::default() };
            i.apply_synced_call_settings(newer)?;
            assert!(!i.relay_only() && i.relay_policy() == RelayPolicy::Direct);
            i.set_call_settings(CallSettingsPatch { relay_only: Some(true), ..Default::default() }).await?;
            assert!(i.relay_only() && !i.calls_relay_only());
            // Relaying strangers is a setting of its own.
            i.note_relay_strangers(true)?;
            assert!(i.relays_stranger("stranger") && !i.calls_relay_only());
            i.note_relay_policy(RelayPolicy::User)?;
            assert!(i.calls_relay_only());
            Ok(())
        })
        .await
        .unwrap();
        let seen: Vec<String> = events
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(e, _)| e == "call_settings_changed")
            .map(|(_, v)| v["relay_policy"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            seen,
            ["user", "direct", "relay", "user", "user", "direct", "relay", "user", "direct", "direct", "direct", "direct", "user"],
            "the UIs hear of each change, and only of changes"
        );
    }

    /// The rules for calls follow the server, are kept, and go back to the
    /// defaults with a server that does not say.
    #[tokio::test]
    async fn call_rules_follow_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [9u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: events.clone(),
        })
        .unwrap();
        let info = |rules: Option<serde_json::Value>| {
            let mut info = serde_json::json!({ "name": "s", "version": "1", "registration_enabled": true, "max_attachment_bytes": 1, "max_devices": 6 });
            if let Some(r) = rules {
                info["call_rules"] = r;
            }
            serde_json::from_value::<ServerInfoDto>(info).unwrap()
        };
        let off = info(Some(serde_json::json!({ "no_capture": false, "consent_seconds": 60, "echo_models": ["Pixel*"], "video_models": 5 })));
        core.run(move |i| async move {
            i.note_server_call_settings(&info(None))?;
            i.note_server_call_settings(&info(Some(serde_json::json!("x"))))?;
            assert_eq!(i.get_call_settings().rules, CallRules::default());
            i.note_server_call_settings(&off)?;
            i.note_server_call_settings(&off)?;
            let r = i.get_call_settings().rules;
            assert_eq!(r, CallRules { no_capture: false, consent_seconds: 60, echo_models: vec!["Pixel*".into()], ..Default::default() });
            // Our own settings do not touch them.
            assert_eq!(i.set_call_settings(CallSettingsPatch::default()).await?.rules, r);
            // Kept in the database: a start without a connection has them too.
            assert!(i.db.borrow().kv_get_json::<CallRules>(CALL_RULES_KEY)?.is_some_and(|kept| kept == r));
            i.note_server_call_settings(&info(None))?;
            assert_eq!(i.call_rules(), CallRules::default());
            Ok(())
        })
        .await
        .unwrap();
        let told: Vec<_> = events.0.lock().unwrap().iter().filter(|(e, _)| e == "call_settings_changed").map(|(_, v)| v["rules"]["consent_seconds"].clone()).collect();
        assert_eq!(told, [60, 60, 30], "the change, our own setting, and the way back");
    }

    /// The policy in `/v1/info`: absent (an older server) or unknown (a newer one) means the
    /// user decides.
    #[test]
    fn server_info_relay_policy() {
        let read = |v: Option<&str>| {
            let mut info = serde_json::json!({ "name": "s", "version": "1", "registration_enabled": true, "max_attachment_bytes": 1, "max_devices": 6 });
            if let Some(v) = v {
                info["calls_relay_policy"] = v.into();
            }
            serde_json::from_value::<crate::api::ServerInfoDto>(info).unwrap().calls_relay_policy
        };
        assert_eq!(read(None), RelayPolicy::User);
        assert_eq!(read(Some("user")), RelayPolicy::User);
        assert_eq!(read(Some("direct")), RelayPolicy::Direct);
        assert_eq!(read(Some("relay")), RelayPolicy::Relay);
        assert_eq!(read(Some("relay_on_weekends")), RelayPolicy::User);
        assert_eq!(serde_json::to_value(RelayPolicy::Direct).unwrap(), "direct");
    }

    /// `/v1/info` of a server without the setting reads as off.
    #[test]
    fn server_info_without_the_setting() {
        let base = serde_json::json!({ "name": "s", "version": "1", "registration_enabled": true, "max_attachment_bytes": 1, "max_devices": 6 });
        let info: crate::api::ServerInfoDto = serde_json::from_value(base.clone()).unwrap();
        assert!(!info.calls_relay_strangers);
        let mut on = base;
        on["calls_relay_strangers"] = true.into();
        let info: crate::api::ServerInfoDto = serde_json::from_value(on).unwrap();
        assert!(info.calls_relay_strangers);
    }

    /// The operator's defaults: absent object or absent values mean "none".
    #[test]
    fn server_info_defaults() {
        let base = serde_json::json!({ "name": "s", "version": "1", "registration_enabled": true, "max_attachment_bytes": 1, "max_devices": 6 });
        let info: crate::api::ServerInfoDto = serde_json::from_value(base.clone()).unwrap();
        assert_eq!(info.defaults, None);
        let mut with = base;
        with["defaults"] = serde_json::json!({ "call_show_caller": false });
        let info: crate::api::ServerInfoDto = serde_json::from_value(with).unwrap();
        assert_eq!(info.defaults, Some(ClientDefaultsDto { call_show_caller: Some(false), call_system_history: None }));
    }
}
