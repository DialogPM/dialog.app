//! Key transparency, client side (docs/KEY-TRANSPARENCY.md).
//!
//! The server keeps an append-only Merkle log of every account's identity key and signs its
//! tree heads with a key we pin on first contact (like the zkgroup parameters). Here we:
//!
//! 1. refuse a first contact whose identity key is not the one the log holds for the account
//!    (`kt_require`, called before a pre-key bundle is used);
//! 2. keep the latest verified tree head and accept a new one only with a valid consistency
//!    proof (the log is append-only: no rewritten history, no rollback);
//! 3. monitor the log for our own account: every entry is downloaded once, the tree is
//!    recomputed and compared with the signed head, and any entry with our account id and a
//!    key that is not ours raises an alert (the server published a fake key for us);
//! 4. gossip: every data message carries our latest head; a contact's head that is not
//!    consistent with ours (same size and another root, or no valid consistency proof) is a
//!    split view, raised as an alert with both signed heads as evidence;
//! 5. verify, in the background, every identity we pinned from an incoming first message; an
//!    identity not verified yet is verified before anything is sent to it, and one the log
//!    contradicts gets nothing at all.
//!
//! State lives in the kv table (per device, never synced).

use std::rc::Rc;
use std::time::Duration;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::Inner;
use crate::crypto::{b64, unb64};
use crate::error::{CoreError, ErrorCode, Result};
use crate::keytrans::{self as kt, CompactRange, Entry, Failure, Gossip, TreeHead};
use crate::util::now_ms;

const KEY: &str = "kt_public_key";
const HEAD: &str = "kt_head";
const MONITOR: &str = "kt_monitor";
const ALERTS: &str = "kt_alerts";
const SELF_STATUS: &str = "kt_self";
const GOSSIP_SEEN: &str = "kt_gossip_seen";
const GOSSIP_UNPROVEN: &str = "kt_gossip_unproven";
/// A contact follows a log this device was never told of (`Withheld`).
const WITHHELD: &str = "kt_log_withheld";

const TICK: Duration = Duration::from_secs(60);
/// Head refresh + self-check interval.
const REFRESH_MS: i64 = 30 * 60 * 1000;
/// The server is asked again for a log key a contact has and we do not at most this often.
const WITHHELD_RECHECK_MS: i64 = 24 * 3600 * 1000;
const PAGE: u64 = 1000;
/// Pages of the log downloaded per monitoring run (the rest at the next run).
const MAX_PAGES: usize = 50;
/// Background verifications of pinned identities per tick.
const SWEEP_BATCH: usize = 20;
const MAX_ALERTS: usize = 50;
const MAX_SEEN: usize = 64;
/// A contact's head the server would not prove consistent with ours counts as a split view
/// after this many failed requests, the last one at least this long after the first. One
/// failure, or a few in the same minute, is a network or a server having a bad moment.
const UNPROVEN_MAX: u32 = 3;
const UNPROVEN_SPAN_MS: i64 = 10 * 60 * 1000;

pub const VERIFIED: &str = "verified";
pub const PENDING: &str = "pending";
pub const ALERT: &str = "alert";
pub const UNAVAILABLE: &str = "unavailable";

/// A detected inconsistency (shown until dismissed).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KtAlert {
    /// "split_view" | "fork" | "rollback" | "bad_signature" | "key_mismatch" |
    /// "own_key_mismatch" | "log_mismatch" | "log_key_changed"
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    pub detail: String,
    pub at: i64,
    /// Signed heads etc. proving the server misbehaved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Value>,
}

/// Overall key transparency state (settings / banner).
#[derive(Debug, Clone, Serialize)]
pub struct KtOverview {
    /// The server publishes a key transparency log (and we pinned its key).
    pub enabled: bool,
    pub tree_size: Option<u64>,
    /// When the latest head was verified.
    pub checked_at: Option<i64>,
    /// Our own account in the log: verified | pending | alert | unavailable.
    pub own_status: String,
    /// Log entries checked by the self-monitor.
    pub monitored: u64,
    pub alerts: Vec<KtAlert>,
    /// The server gives this device no log, yet a contact's messages come with a head of one:
    /// contacts' keys go unchecked here while the server could check them. Also raised as a
    /// "split_view" alert; this stays after the alert is dismissed, until a log key is pinned.
    pub log_withheld: bool,
}

/// Key transparency state of one contact's identity key (safety number screen).
#[derive(Debug, Clone, Serialize)]
pub struct KtContactStatus {
    pub account_id: String,
    /// verified | pending | alert | unavailable
    pub status: String,
    pub tree_size: Option<u64>,
    pub checked_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ContactRecord {
    status: String,
    #[serde(default)]
    identity_key: Option<String>,
    #[serde(default)]
    index: Option<u64>,
    #[serde(default)]
    tree_size: Option<u64>,
    checked_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Monitor {
    range: CompactRange,
    #[serde(default)]
    own_index: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SelfStatus {
    status: String,
    checked_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Withheld {
    from: String,
    at: i64,
}

#[derive(Deserialize)]
struct HeadResp {
    head: TreeHead,
    #[serde(default)]
    consistency: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct ProofResp {
    head: TreeHead,
    #[serde(default)]
    consistency: Option<Vec<String>>,
    entry: Entry,
    inclusion: Vec<String>,
}

#[derive(Deserialize)]
struct ConsistencyResp {
    proof: Vec<String>,
}

#[derive(Deserialize)]
struct EntriesResp {
    entries: Vec<Entry>,
}

/// Consistency requests for one contact's heads that got no answer (network errors and the
/// server's refusals alike: the server chooses which one we see).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Unproven {
    from: String,
    count: u32,
    first_at: i64,
}

/// Notes one more unanswered consistency request for a head gossiped by `from`. True when the
/// bound is reached: the server keeps failing to show that this contact's view of the log
/// and ours are one log, which is what it would do after showing us two.
fn note_unproven(list: &mut Vec<Unproven>, from: &str, now: i64) -> bool {
    let i = match list.iter().position(|u| u.from == from) {
        Some(i) => i,
        None => {
            if list.len() >= MAX_SEEN {
                list.remove(0);
            }
            list.push(Unproven { from: from.to_string(), count: 0, first_at: now });
            list.len() - 1
        }
    };
    let u = &mut list[i];
    u.count = u.count.saturating_add(1);
    if u.count >= UNPROVEN_MAX && now - u.first_at >= UNPROVEN_SPAN_MS {
        list.remove(i);
        return true;
    }
    false
}

fn contact_key(account_id: &str) -> String {
    format!("kt_contact:{account_id}")
}

fn failure_error(f: &Failure) -> CoreError {
    let msg = match f {
        Failure::BadSignature => "the key transparency tree head is not signed by the server's pinned key",
        Failure::Fork { .. } => "the server showed two inconsistent versions of the key transparency log",
        Failure::Rollback => "the server went back to an older key transparency log",
        Failure::BadProof => "the server's key transparency proof does not verify",
        Failure::KeyMismatch => "this key is not the one in the key transparency log",
    };
    CoreError::new(ErrorCode::Forbidden, msg)
}

impl Inner {
    fn kt_key(&self) -> Option<[u8; 32]> {
        let k: String = self.db.borrow().kv_get_json(KEY).ok().flatten()?;
        unb64(&k).ok()?.try_into().ok()
    }

    fn kt_head(&self) -> Option<TreeHead> {
        self.db.borrow().kv_get_json(HEAD).ok().flatten()
    }

    /// Our latest verified head, attached to outgoing data messages (gossip).
    pub(super) fn kt_gossip_head(&self) -> Option<TreeHead> {
        self.kt_key()?;
        self.kt_head()
    }

    fn kt_alerts(&self) -> Vec<KtAlert> {
        self.db.borrow().kv_get_json(ALERTS).ok().flatten().unwrap_or_default()
    }

    /// Records an alert (the same kind for the same account at most once a day) and tells the UI.
    fn kt_alert(&self, kind: &str, account_id: Option<&str>, detail: &str, evidence: Option<Value>) {
        let mut alerts = self.kt_alerts();
        let now = now_ms();
        if alerts.iter().any(|a| a.kind == kind && a.account_id.as_deref() == account_id && now - a.at < 24 * 3600 * 1000) {
            return;
        }
        log::error!("key transparency alert ({kind}){}: {detail}", account_id.map(|a| format!(" for {a}")).unwrap_or_default());
        alerts.push(KtAlert { kind: kind.into(), account_id: account_id.map(String::from), detail: detail.into(), at: now, evidence });
        if alerts.len() > MAX_ALERTS {
            alerts.drain(..alerts.len() - MAX_ALERTS);
        }
        let _ = self.db.borrow().kv_set_json(ALERTS, &alerts);
        self.emit("kt_alerts", &alerts);
    }

    /// Turns a refused view of the log into an alert and an error.
    fn kt_failed(&self, f: Failure, account_id: Option<&str>, from: Option<&str>) -> CoreError {
        let err = failure_error(&f);
        match &f {
            Failure::Fork { ours, theirs } => {
                let kind = if from.is_some() { "split_view" } else { "fork" };
                let evidence = json!({ "ours": ours, "theirs": theirs, "gossiped_by": from });
                self.kt_alert(kind, from.or(account_id), &err.message, Some(evidence));
            }
            Failure::Rollback => self.kt_alert("rollback", account_id, &err.message, None),
            Failure::BadSignature => self.kt_alert("bad_signature", account_id, &err.message, None),
            Failure::BadProof => self.kt_alert("log_mismatch", account_id, &err.message, None),
            Failure::KeyMismatch => self.kt_alert("key_mismatch", account_id, &err.message, None),
        }
        err
    }

    /// Pins the server's log key (each time the connection starts). A changed key is refused.
    pub(super) async fn kt_setup(&self) -> Result<bool> {
        let info: Value = self.session()?.api.get("/v1/info").await?;
        let Some(key) = info.get("kt_public_key").and_then(|v| v.as_str()).map(String::from) else {
            return Ok(self.kt_key().is_some());
        };
        if unb64(&key).ok().is_none_or(|k| k.len() != 32) {
            return Err(CoreError::internal("invalid key transparency key"));
        }
        let pinned: Option<String> = self.db.borrow().kv_get_json(KEY)?;
        match pinned {
            None => self.db.borrow().kv_set_json(KEY, &key)?,
            Some(p) if p == key => {}
            Some(_) => {
                self.kt_alert("log_key_changed", None, "the server's key transparency key changed: refusing it", None);
                return Err(CoreError::new(ErrorCode::Forbidden, "the server's key transparency key changed"));
            }
        }
        Ok(true)
    }

    async fn kt_get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.session()?.api.get_anonymous(path).await.map_err(CoreError::from)
    }

    /// Accepts a head the server served (with its consistency proof from our stored size).
    fn kt_accept(&self, head: &TreeHead, consistency: Option<&[String]>) -> Result<TreeHead> {
        let key = self.kt_key().ok_or_else(|| CoreError::new(ErrorCode::NotFound, "no key transparency on this server"))?;
        let proof = match consistency {
            Some(p) => Some(kt::hashes_b64(p).ok_or_else(|| self.kt_failed(Failure::BadProof, None, None))?),
            None => None,
        };
        let ours = self.kt_head();
        let keep = kt::accept_head(&key, ours.as_ref(), head, proof.as_deref()).map_err(|f| self.kt_failed(f, None, None))?;
        if ours.as_ref() != Some(&keep) {
            self.db.borrow().kv_set_json(HEAD, &keep)?;
        }
        Ok(keep)
    }

    fn kt_since(&self) -> u64 {
        self.kt_head().map_or(0, |h| h.tree_size)
    }

    /// Fetches and verifies the latest head.
    ///
    /// The server's consistency proof starts at the head we had when we asked, and `kt_accept`
    /// checks it against the head we have when the answer arrives. `kt_lock` keeps the two the
    /// same: without it, a contact's gossiped head (or another answer) stored in between made an
    /// honest proof look like a fork.
    pub async fn kt_update_head(&self) -> Result<TreeHead> {
        let _kt = self.kt_lock.lock().await;
        self.kt_update_head_locked().await
    }

    /// `kt_update_head` for a caller that holds `kt_lock`.
    async fn kt_update_head_locked(&self) -> Result<TreeHead> {
        let r: HeadResp = self.kt_get(&format!("/v1/kt/head?since={}", self.kt_since())).await?;
        self.kt_accept(&r.head, r.consistency.as_deref())
    }

    /// Fetches `account_id`'s entry with proofs and checks it holds `identity_key` (when given).
    /// Outer error: network, not in the log, or a bad head (already alerted); inner error: the
    /// entry itself does not verify (left to the caller).
    async fn kt_fetch_entry(&self, account_id: &str, identity_key: Option<&[u8]>) -> Result<std::result::Result<Entry, Failure>> {
        let r: ProofResp = {
            let _kt = self.kt_lock.lock().await; // as in `kt_update_head`
            let r: ProofResp = self.kt_get(&format!("/v1/kt/proof/{account_id}?since={}", self.kt_since())).await?;
            self.kt_accept(&r.head, r.consistency.as_deref())?;
            r
        };
        let head = r.head.clone();
        let Some(inclusion) = kt::hashes_b64(&r.inclusion) else { return Ok(Err(Failure::BadProof)) };
        Ok(kt::check_entry(&head, &r.entry, &inclusion, account_id, identity_key).map(|_| r.entry))
    }

    fn kt_pinned(&self, account_id: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .borrow()
            .conn
            .query_row("SELECT identity_key FROM identities WHERE account_id = ?1", [account_id], |r| r.get(0))
            .optional()?)
    }

    fn kt_record(&self, account_id: &str) -> Option<ContactRecord> {
        self.db.borrow().kv_get_json(&contact_key(account_id)).ok().flatten()
    }

    fn kt_set_record(&self, account_id: &str, status: &str, identity_key: &[u8], index: Option<u64>) -> Result<()> {
        let r = ContactRecord {
            status: status.into(),
            identity_key: Some(b64(identity_key)),
            index,
            tree_size: self.kt_head().map(|h| h.tree_size),
            checked_at: now_ms(),
        };
        self.db.borrow().kv_set_json(&contact_key(account_id), &r)
    }

    /// Verifies that `identity_key` is `account_id`'s key in the log. A mismatch is recorded,
    /// raised as an alert and as an identity conflict (the conversation shows the warning).
    pub async fn kt_verify_contact(&self, account_id: &str, identity_key: &[u8]) -> Result<()> {
        match self.kt_fetch_entry(account_id, Some(identity_key)).await {
            Ok(Ok(e)) => self.kt_set_record(account_id, VERIFIED, identity_key, Some(e.index)),
            Ok(Err(f)) => {
                let e = self.kt_failed(f, Some(account_id), None);
                self.kt_set_record(account_id, ALERT, identity_key, None)?;
                self.identity_conflicts.borrow_mut().push(account_id.to_string());
                let _ = self.process_identity_conflicts();
                Err(e)
            }
            Err(e) if e.code == ErrorCode::NotFound => {
                Err(CoreError::network("the contact's key is not in the key transparency log yet").context(account_id))
            }
            Err(e) => Err(e),
        }
    }

    /// Before anything is encrypted for an account: its key must be the one in the log (when the
    /// server has a log). Only a key verified earlier is not fetched again; a pinned one is not
    /// enough, since an identity pinned from an incoming first message was never checked.
    pub(super) async fn kt_require(&self, account_id: &str, identity_key: &[u8]) -> Result<()> {
        if account_id == self.me()? {
            return Ok(());
        }
        // Not knowing yet whether the server has a log is not a reason to skip the check. A
        // server that never published a key has none (trust on first use only); a key pinned
        // once stays, whatever /v1/info says later.
        if self.kt_key().is_none() && !self.kt_setup().await? {
            return Ok(());
        }
        if let Some(r) = self.kt_record(account_id) {
            if r.status == VERIFIED && r.identity_key.as_deref() == Some(b64(identity_key).as_str()) {
                return Ok(());
            }
        }
        // Unchecked, or found not to be in the log: (again) ask the log. A mismatch is an
        // error, so nothing is encrypted for that key.
        self.kt_verify_contact(account_id, identity_key).await
    }

    /// `kt_require` for the identity we pinned for `account_id`, if any (without one, the first
    /// session checks the key the server serves). Called for every message, so it does not ask
    /// the server whether it has a log: until `kt_loop` pinned its key there is nothing to check
    /// against, and pinned identities are checked by the first message sent after that.
    pub(super) async fn kt_require_pinned(&self, account_id: &str) -> Result<()> {
        if self.kt_key().is_none() {
            return Ok(());
        }
        match self.kt_pinned(account_id)? {
            Some(key) => self.kt_require(account_id, &key).await,
            None => Ok(()),
        }
    }

    /// Whether `identity_key` (the pinned one of `account_id`) was found in the log, asking
    /// nobody: for a contact met without a server (engine/nearby.rs). Without a log every pinned
    /// key counts, as in [`Self::kt_require_pinned`].
    pub(super) fn kt_vouched(&self, account_id: &str, identity_key: &[u8]) -> bool {
        self.kt_key().is_none()
            || self.kt_record(account_id).is_some_and(|r| r.status == VERIFIED && r.identity_key.as_deref() == Some(&b64(identity_key)))
    }

    /// Whether two heads signed by the server are views of one append-only log: the same head,
    /// or the server proves that the larger extends the smaller. `false` also when the server
    /// cannot be asked.
    async fn kt_same_log(&self, key: &[u8; 32], a: &TreeHead, b: &TreeHead) -> bool {
        if !a.verify(key) || !b.verify(key) {
            return false;
        }
        match kt::compare_gossip(a, b) {
            Ok(Gossip::NeedProof(first, second)) => {
                match self.kt_get::<ConsistencyResp>(&format!("/v1/kt/consistency?first={first}&second={second}")).await {
                    Ok(r) => kt::hashes_b64(&r.proof).is_some_and(|p| kt::finish_gossip(a, b, &p).is_ok()),
                    Err(_) => false,
                }
            }
            Ok(_) => true,
            Err(_) => false,
        }
    }

    /// Looks again at the stored "fork" and "split_view" alerts. Each keeps the two signed heads
    /// that could not be reconciled when it was raised. Before `kt_lock` existed, an honest
    /// answer judged against a head stored while it was on its way raised such an alert. When the
    /// server now proves that the larger head extends the smaller one, the two are views of one
    /// append-only log and there was no fork: the alert is removed. A real fork stays, since no
    /// consistency proof exists between two heads that diverge.
    async fn kt_recheck_alerts(&self) {
        let Some(key) = self.kt_key() else { return };
        let mut cleared: Vec<(String, i64)> = Vec::new();
        for a in self.kt_alerts() {
            if a.kind != "fork" && a.kind != "split_view" {
                continue;
            }
            let Some(ev) = &a.evidence else { continue };
            let (Ok(x), Ok(y)) = (serde_json::from_value::<TreeHead>(ev["ours"].clone()), serde_json::from_value::<TreeHead>(ev["theirs"].clone())) else {
                continue;
            };
            if self.kt_same_log(&key, &x, &y).await {
                log::info!("key transparency: the {} alert of {} was a false alarm (the two heads are consistent), removing it", a.kind, a.at);
                cleared.push((a.kind.clone(), a.at));
            }
        }
        if cleared.is_empty() {
            return;
        }
        // Read again: an alert may have been raised while we were asking.
        let mut alerts = self.kt_alerts();
        alerts.retain(|a| !cleared.iter().any(|(kind, at)| *kind == a.kind && *at == a.at));
        let _ = self.db.borrow().kv_set_json(ALERTS, &alerts);
        self.emit("kt_alerts", &alerts);
    }

    /// Self-check: our entry holds our key, and no entry of the log holds another key for us.
    async fn kt_monitor(&self) -> Result<()> {
        self.kt_recheck_alerts().await;
        let s = self.session()?;
        let me = s.account.account_id.clone();
        let mine = s.keys.identity.identity_key().serialize().to_vec();
        let head = self.kt_update_head().await?;
        let mut status = match self.kt_fetch_entry(&me, Some(&mine)).await {
            Ok(Ok(_)) => VERIFIED,
            Ok(Err(Failure::KeyMismatch)) => {
                self.kt_alert("own_key_mismatch", Some(&me), "the log holds another identity key for your account", None);
                ALERT
            }
            Ok(Err(f)) => {
                self.kt_failed(f, Some(&me), None);
                ALERT
            }
            Err(e) if e.code == ErrorCode::NotFound => PENDING,
            Err(e) => return Err(e),
        };
        let mut m: Monitor = self.db.borrow().kv_get_json(MONITOR)?.unwrap_or_default();
        if m.range.size > head.tree_size {
            m = Monitor::default(); // cannot happen with an accepted head; start over
        }
        let root = head.root().ok_or_else(|| CoreError::internal("bad head"))?;
        let mut pages = 0;
        while m.range.size < head.tree_size && pages < MAX_PAGES {
            let (start, end) = (m.range.size, (m.range.size + PAGE).min(head.tree_size));
            let r: EntriesResp = self.kt_get(&format!("/v1/kt/entries?start={start}&end={end}")).await?;
            if r.entries.len() as u64 != end - start {
                return Err(self.kt_failed(Failure::BadProof, None, None));
            }
            for e in &r.entries {
                let Some(h) = e.hash().filter(|_| e.index == m.range.size) else {
                    return Err(self.kt_failed(Failure::BadProof, None, None));
                };
                if uuid::Uuid::parse_str(&e.account_id).ok() == uuid::Uuid::parse_str(&me).ok() {
                    if unb64(&e.identity_key).ok().as_deref() == Some(&mine[..]) {
                        m.own_index.get_or_insert(e.index);
                    } else {
                        self.kt_alert(
                            "own_key_mismatch",
                            Some(&me),
                            &format!("entry {} of the log holds another identity key for your account", e.index),
                            Some(json!({ "entry": e })),
                        );
                        status = ALERT;
                    }
                }
                m.range.push(h);
            }
            pages += 1;
        }
        if m.range.size == head.tree_size && m.range.root() != root {
            // The entries do not make the signed tree: start over next time, and say so.
            self.db.borrow().kv_set_json(MONITOR, &Monitor::default())?;
            return Err(self.kt_failed(Failure::BadProof, None, None));
        }
        self.db.borrow().kv_set_json(MONITOR, &m)?;
        if status != ALERT && self.kt_alerts().iter().any(|a| a.kind == "own_key_mismatch") {
            status = ALERT;
        }
        self.db.borrow().kv_set_json(SELF_STATUS, &SelfStatus { status: status.into(), checked_at: now_ms() })?;
        Ok(())
    }

    /// Verifies pinned identities that were not checked against the log yet (first messages
    /// received from new contacts).
    async fn kt_sweep(&self) {
        let Ok(me) = self.me() else { return };
        let pinned: Vec<(String, Vec<u8>)> = {
            let db = self.db.borrow();
            let Ok(mut st) = db.conn.prepare("SELECT account_id, identity_key FROM identities WHERE account_id != ?1") else { return };
            st.query_map(params![me], |r| Ok((r.get(0)?, r.get(1)?)))
                .map(|rows| rows.filter_map(|r| r.ok()).collect())
                .unwrap_or_default()
        };
        let mut done = 0;
        for (account, key) in pinned {
            if done >= SWEEP_BATCH {
                break;
            }
            let rec = self.kt_record(&account);
            let current = rec.as_ref().is_some_and(|r| r.identity_key.as_deref() == Some(b64(&key).as_str()));
            if current && rec.as_ref().is_some_and(|r| r.status == VERIFIED || r.status == ALERT) {
                continue;
            }
            done += 1;
            if let Err(e) = self.kt_verify_contact(&account, &key).await {
                log::warn!("key transparency check of {account}: {e}");
                if e.is_network() {
                    break;
                }
            }
        }
    }

    /// A contact's message carried their latest head: compare views of the log.
    pub(super) fn kt_on_gossip(self: &Rc<Self>, from: &str, head: TreeHead) {
        let (me, from) = (self.clone(), from.to_string());
        crate::platform::rt::spawn_local(async move {
            if let Err(e) = me.kt_gossip(&from, head).await {
                log::warn!("key transparency gossip from {from}: {e}");
            }
        });
    }

    /// Compares a head a contact sent us with ours (public for the integration tests).
    pub async fn kt_gossip(&self, from: &str, theirs: TreeHead) -> Result<()> {
        let key = match self.kt_key() {
            Some(k) => k,
            // No log here, but one for them: ask the server again, and say so if it still has none.
            None => match self.kt_find_log(from, &theirs).await? {
                Some(k) => k,
                None => return Ok(()),
            },
        };
        if !theirs.verify(&key) {
            // Someone we do not know can send anything; from a contact, a head the key we
            // pinned did not sign means the server gave one of us another log key, and with
            // it another log. Gossip exists to find exactly that.
            if !self.trusts_account(from) {
                log::warn!("ignoring a tree head from {from} not signed by our server");
                return Ok(());
            }
            let detail = "a contact's key transparency tree head is not signed by the log key this device pinned";
            self.kt_alert("split_view", Some(from), detail, Some(json!({ "ours": self.kt_head(), "theirs": theirs, "gossiped_by": from })));
            return Err(CoreError::new(ErrorCode::Forbidden, detail));
        }
        // Our head must not change between comparing it with theirs and storing theirs.
        let _kt = self.kt_lock.lock().await;
        let tag = format!("{}:{}", theirs.tree_size, theirs.root_hash);
        let mut seen: Vec<String> = self.db.borrow().kv_get_json(GOSSIP_SEEN)?.unwrap_or_default();
        if seen.contains(&tag) {
            return Ok(());
        }
        let ours = match self.kt_head() {
            Some(h) => h,
            None => self.kt_update_head_locked().await?,
        };
        let outcome = match kt::compare_gossip(&ours, &theirs) {
            Ok(Gossip::NeedProof(first, second)) => {
                match self.kt_get::<ConsistencyResp>(&format!("/v1/kt/consistency?first={first}&second={second}")).await {
                    Ok(r) => match kt::hashes_b64(&r.proof) {
                        Some(p) => kt::finish_gossip(&ours, &theirs, &p),
                        None => Err(Failure::Fork { ours: ours.clone(), theirs: theirs.clone() }),
                    },
                    // The server signed a head of this size and now cannot prove it.
                    Err(e) if e.code == ErrorCode::InvalidInput => Err(Failure::Fork { ours: ours.clone(), theirs: theirs.clone() }),
                    // Any other failure may be passing. It must not stay one for good: a
                    // server that showed two logs would answer every such request this way.
                    Err(e) => {
                        let mut unproven: Vec<Unproven> = self.db.borrow().kv_get_json(GOSSIP_UNPROVEN)?.unwrap_or_default();
                        let fork = note_unproven(&mut unproven, from, now_ms());
                        self.db.borrow().kv_set_json(GOSSIP_UNPROVEN, &unproven)?;
                        if !fork {
                            return Err(e);
                        }
                        Err(Failure::Fork { ours: ours.clone(), theirs: theirs.clone() })
                    }
                }
            }
            other => other,
        };
        if outcome.is_ok() {
            // The two views are one log: earlier failures with this contact were passing.
            let mut unproven: Vec<Unproven> = self.db.borrow().kv_get_json(GOSSIP_UNPROVEN)?.unwrap_or_default();
            if unproven.iter().any(|u| u.from == from) {
                unproven.retain(|u| u.from != from);
                self.db.borrow().kv_set_json(GOSSIP_UNPROVEN, &unproven)?;
            }
        }
        match outcome {
            Ok(Gossip::Newer) => {
                // Proven to extend ours: it is now our latest head.
                self.db.borrow().kv_set_json(HEAD, &theirs)?;
            }
            Ok(_) => {}
            Err(f) => {
                return Err(self.kt_failed(f, None, Some(from)));
            }
        }
        seen.push(tag);
        if seen.len() > MAX_SEEN {
            seen.drain(..seen.len() - MAX_SEEN);
        }
        self.db.borrow().kv_set_json(GOSSIP_SEEN, &seen)?;
        Ok(())
    }

    /// The log key the server announces now, for a device that has none while a contact's
    /// message carries a tree head. A server that has begun to keep a log since we connected
    /// answers with its key; one that still announces none keeps the log from this device.
    async fn kt_find_log(&self, from: &str, theirs: &TreeHead) -> Result<Option<[u8; 32]>> {
        // Someone we do not know can attach anything to a message.
        if !self.trusts_account(from) {
            return Ok(None);
        }
        let last: Option<Withheld> = self.db.borrow().kv_get_json(WITHHELD)?;
        if last.is_some_and(|w| (0..WITHHELD_RECHECK_MS).contains(&(now_ms() - w.at))) {
            return Ok(None);
        }
        if self.kt_setup().await? {
            return Ok(self.kt_key());
        }
        self.kt_note_withheld(from, theirs)?;
        Ok(None)
    }

    /// The same kind of alert as two different logs: one of the two was shown nothing at all.
    fn kt_note_withheld(&self, from: &str, theirs: &TreeHead) -> Result<()> {
        self.db.borrow().kv_set_json(WITHHELD, &Withheld { from: from.to_string(), at: now_ms() })?;
        let detail = "a contact follows a key transparency log that the server does not announce to this device";
        self.kt_alert("split_view", Some(from), detail, Some(json!({ "ours": null, "theirs": theirs, "gossiped_by": from, "log_withheld": true })));
        Ok(())
    }

    /// Background task: pins the key, then keeps the head, self-check and contacts verified.
    pub(super) async fn kt_loop(self: Rc<Self>) {
        loop {
            match self.kt_setup().await {
                Ok(true) => break,
                Ok(false) => {
                    // The server announces no log now; it may start to (or a contact shows that
                    // it has one, `kt_find_log`).
                    crate::platform::rt::sleep(Duration::from_millis(REFRESH_MS as u64)).await;
                    continue;
                }
                Err(e) if e.code == ErrorCode::Forbidden => return,
                Err(e) => log::debug!("key transparency setup: {e}"),
            }
            crate::platform::rt::sleep(TICK).await;
        }
        let mut last_full = 0;
        loop {
            if now_ms() - last_full > REFRESH_MS {
                match self.kt_monitor().await {
                    Ok(()) => last_full = now_ms(),
                    Err(e) => log::warn!("key transparency self-check: {e}"),
                }
            }
            self.kt_sweep().await;
            crate::platform::rt::sleep(TICK).await;
        }
    }

    pub fn kt_overview(&self) -> Result<KtOverview> {
        let head = self.kt_head();
        let enabled = self.kt_key().is_some();
        let own: Option<SelfStatus> = self.db.borrow().kv_get_json(SELF_STATUS)?;
        let monitored = self.db.borrow().kv_get_json::<Monitor>(MONITOR)?.map_or(0, |m| m.range.size);
        Ok(KtOverview {
            enabled,
            tree_size: head.as_ref().map(|h| h.tree_size),
            checked_at: head.map(|h| h.timestamp),
            own_status: if enabled { own.map(|o| o.status).unwrap_or_else(|| PENDING.into()) } else { UNAVAILABLE.into() },
            monitored,
            alerts: self.kt_alerts(),
            log_withheld: !enabled && self.db.borrow().kv_get(WITHHELD)?.is_some(),
        })
    }

    /// Status of a contact's key; checks it now when it was not verified yet.
    pub async fn kt_contact_status(&self, account_id: &str) -> Result<KtContactStatus> {
        let out = |r: Option<ContactRecord>, status: &str| KtContactStatus {
            account_id: account_id.to_string(),
            status: status.to_string(),
            tree_size: r.as_ref().and_then(|r| r.tree_size),
            checked_at: r.map(|r| r.checked_at),
        };
        if self.kt_key().is_none() {
            return Ok(out(None, UNAVAILABLE));
        }
        let Some(pinned) = self.kt_pinned(account_id)? else { return Ok(out(None, PENDING)) };
        let rec = self.kt_record(account_id).filter(|r| r.identity_key.as_deref() == Some(b64(&pinned).as_str()));
        if let Some(r) = rec.filter(|r| r.status == VERIFIED || r.status == ALERT) {
            let status = r.status.clone();
            return Ok(out(Some(r), &status));
        }
        let status = match self.kt_verify_contact(account_id, &pinned).await {
            Ok(()) => VERIFIED,
            Err(e) if e.code == ErrorCode::Forbidden => ALERT,
            Err(_) => PENDING,
        };
        Ok(out(self.kt_record(account_id), status))
    }

    /// Runs every check now (settings "Check now", tests).
    pub async fn kt_check_now(&self) -> Result<KtOverview> {
        if self.kt_key().is_none() && !self.kt_setup().await? {
            return self.kt_overview();
        }
        self.kt_monitor().await?;
        self.kt_sweep().await;
        self.kt_overview()
    }

    pub fn kt_dismiss_alerts(&self) -> Result<()> {
        self.db.borrow().kv_delete(ALERTS)?;
        self.emit("kt_alerts", &Vec::<KtAlert>::new());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::engine::{Core, CoreConfig, EventSink};

    struct NoEvents;
    impl EventSink for NoEvents {
        fn emit(&self, _: &str, _: Value) {}
    }

    /// A consistency request that keeps failing for one contact's heads ends as a split view;
    /// a failure now and then, or several at once, does not.
    #[test]
    fn unanswered_consistency_requests_are_bounded() {
        let mut list = Vec::new();
        let t = 1_000_000;
        // A burst (messages arriving together while the network is down) is not enough.
        for k in 0..10 {
            assert!(!note_unproven(&mut list, "a", t + k));
        }
        // Nor is another contact's count.
        assert!(!note_unproven(&mut list, "b", t + UNPROVEN_SPAN_MS));
        // Still failing later: the bound is reached, and counting starts again.
        assert!(note_unproven(&mut list, "a", t + UNPROVEN_SPAN_MS));
        assert_eq!(list, vec![Unproven { from: "b".into(), count: 1, first_at: t + UNPROVEN_SPAN_MS }]);
        // Spread out, but fewer than the bound.
        let mut list = Vec::new();
        assert!(!note_unproven(&mut list, "a", t));
        assert!(!note_unproven(&mut list, "a", t + UNPROVEN_SPAN_MS));
        assert!(note_unproven(&mut list, "a", t + UNPROVEN_SPAN_MS + 1));
        // The list stays small.
        let mut list = Vec::new();
        for k in 0..(MAX_SEEN as i64 + 10) {
            note_unproven(&mut list, &format!("c{k}"), t + k);
        }
        assert_eq!(list.len(), MAX_SEEN);
    }

    /// A log the server keeps from this device: said once a contact shows there is one.
    #[tokio::test]
    async fn a_log_withheld_from_this_device_is_reported() {
        const CONTACT: &str = "11111111-2222-4333-8444-555555555555";
        const STRANGER: &str = "22222222-2222-4333-8444-555555555555";
        let dir = tempfile::tempdir().unwrap();
        let c = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [6u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: Arc::new(NoEvents),
        })
        .unwrap();
        c.run(|i| async move {
            i.db.borrow().conn.execute("INSERT INTO contacts (account_id, number, is_contact, updated_at) VALUES (?1, '1234567812345678', 1, 0)", [CONTACT])?;
            let head = TreeHead { tree_size: 9, root_hash: b64([1u8; 32]), timestamp: 1, signature: b64([2u8; 64]) };
            // A stranger's head means nothing; for a contact's the server is asked first, and
            // no answer (no session here) is no proof of anything.
            assert!(i.kt_gossip(STRANGER, head.clone()).await.is_ok());
            assert!(i.kt_gossip(CONTACT, head.clone()).await.is_err());
            assert!(i.kt_alerts().is_empty() && !i.kt_overview()?.log_withheld);
            // The server answered that it has none.
            i.kt_note_withheld(CONTACT, &head)?;
            let o = i.kt_overview()?;
            assert!(o.log_withheld && !o.enabled);
            assert_eq!((o.alerts[0].kind.as_str(), o.alerts[0].account_id.as_deref()), ("split_view", Some(CONTACT)));
            assert_eq!(o.alerts[0].evidence.as_ref().unwrap()["theirs"]["tree_size"], 9);
            // Not asked again for each message; dismissing the alert does not hide the state.
            assert!(i.kt_gossip(CONTACT, head.clone()).await.is_ok());
            i.kt_dismiss_alerts()?;
            assert!(i.kt_overview()?.log_withheld);
            i.db.borrow().kv_set_json(KEY, &b64([7u8; 32]))?;
            assert!(!i.kt_overview()?.log_withheld);
            Ok(())
        })
        .await
        .unwrap();
    }

    /// A contact's head signed by another log key raises the split view alert; the same from
    /// someone we do not know is ignored.
    #[tokio::test]
    async fn a_head_under_another_log_key_is_a_split_view() {
        const CONTACT: &str = "11111111-2222-4333-8444-555555555555";
        const STRANGER: &str = "22222222-2222-4333-8444-555555555555";
        let dir = tempfile::tempdir().unwrap();
        let c = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [6u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: Arc::new(NoEvents),
        })
        .unwrap();
        c.run(|i| async move {
            i.db.borrow().kv_set_json(KEY, &b64([7u8; 32]))?;
            i.db.borrow().conn.execute("INSERT INTO contacts (account_id, number, is_contact, updated_at) VALUES (?1, '1234567812345678', 1, 0)", [CONTACT])?;
            let head = TreeHead { tree_size: 9, root_hash: b64([1u8; 32]), timestamp: 1, signature: b64([2u8; 64]) };
            assert!(i.kt_gossip(STRANGER, head.clone()).await.is_ok());
            assert!(i.kt_alerts().is_empty());
            let e = i.kt_gossip(CONTACT, head.clone()).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::Forbidden);
            let alerts = i.kt_alerts();
            assert_eq!(alerts.len(), 1);
            assert_eq!(alerts[0].kind, "split_view");
            assert_eq!(alerts[0].account_id.as_deref(), Some(CONTACT));
            assert_eq!(alerts[0].evidence.as_ref().unwrap()["theirs"]["tree_size"], 9);
            // Once a day for one contact, not once a message.
            assert!(i.kt_gossip(CONTACT, head).await.is_err());
            assert_eq!(i.kt_alerts().len(), 1);
            Ok(())
        })
        .await
        .unwrap();
    }
}
