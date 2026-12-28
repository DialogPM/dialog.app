//! Direct file transfers: files of any size sent from one device straight to another.
//!
//! The bytes never reach the server and are never stored by it: they travel over a WebRTC data
//! channel (DTLS) that the two UIs open between themselves, like the media of a call. The core
//! carries the signaling end-to-end encrypted over the Signal sessions (as call signals whose
//! kind starts with `file_`, which apps from before this drop without a trace), checks what the
//! UI hands to WebRTC and keeps the transfer's entry in the conversation.
//!
//! * `file_offer`: to every device of the peer; each shows the entry with accept / decline.
//! * `file_accept` / `file_decline`: from the device that answered to the offering device.
//! * `file_sdp` / `file_ice`: the connection, between those two devices only.
//! * `file_resume`: the receiver asks the sender for a new connection after one dropped, or
//!   after either app was restarted. It is only delivered to a sender that is connected.
//! * `file_cancel`: either side stops; `file_done`: the receiver has every file. The one who
//!   offered tells every device of the peer, so the offer closes on all of them, also on those
//!   that never answered; the receiver tells the offering device.
//!
//! The offer carries a key drawn for this transfer. The UIs seal every piece of a file with it
//! (transfer_crypto.rs), so the bytes are protected by what protects the offer, the Signal
//! sessions, and not only by the channel's own encryption. The key and what the device needs to
//! pick the transfer up after a restart (which files, which folder) stay on this device, apart
//! from the entry: they are never part of the conversation's history or of its backup.
//!
//! Direct means the two devices learn each other's IP address, so a transfer is only possible
//! in an accepted direct conversation, and never through our relay: relay candidates are dropped
//! on the way out and on the way in. With relay-only calls turned on (engine/call_settings.rs)
//! the user chose to hide that address, so each transfer needs their yes of its own (`direct_ok`,
//! asked by the UI where they send or accept); the setting itself stays as it is.
//!
//! The entry is a system message (`file_transfer`) kept on this device only; its value is the
//! JSON of [`TransferEntry`]. Like a call entry it follows the chat's disappearing timer.

use std::rc::Rc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::attachments::sanitize_file_name;
use super::{call_checks, Inner};
use crate::content::{CallSignal, Content};
use crate::error::{CoreError, ErrorCode, Result};
use crate::transfer_crypto;
use crate::util::{is_id, new_id, now_ms};

/// Kinds a UI may send with `file_transfer_signal` (the offer has its own command).
const SIGNALS: &[&str] = &["file_accept", "file_resume", "file_decline", "file_cancel", "file_done", "file_sdp", "file_ice"];
/// Where the device keeps what only it knows about its open transfers: id -> [`TransferLocal`].
const LOCAL_KEY: &str = "file_transfers";
/// Where an entry can stand. "offered" and "active" are open; the others are final.
const STATUSES: &[&str] = &["offered", "active", "done", "declined", "cancelled", "failed"];
pub const MAX_FILES: usize = 200;
/// An offer older than this is not shown anymore.
const OFFER_MAX_AGE_MS: i64 = 7 * 24 * 3600 * 1000;
/// Connection signals older than this belong to an attempt that is over.
const SIGNAL_MAX_AGE_MS: i64 = 120_000;
/// Sizes stay exact in the UIs' numbers (2^53 - 1).
const MAX_SIZE: u64 = 9_007_199_254_740_991;
/// Most the app may keep about one transfer (200 files with long paths fit).
const MAX_LOCAL: usize = 1 << 20;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TransferFile {
    pub name: String,
    pub size: u64,
}

/// What the conversation keeps about a transfer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferEntry {
    pub id: String,
    pub files: Vec<TransferFile>,
    pub status: String,
    /// We are the one sending the files.
    pub from_me: bool,
    /// The other side's device: who offered (incoming), who accepted (outgoing, once known).
    #[serde(default)]
    pub device: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct TransferOfferRequest {
    pub conversation_id: String,
    pub files: Vec<TransferFile>,
    /// With relay-only calls on: the user agreed that this transfer shows their IP address.
    #[serde(default)]
    pub direct_ok: bool,
}

#[derive(Debug, Serialize)]
pub struct TransferOffered {
    pub transfer_id: String,
    pub message_id: String,
}

#[derive(Debug, Deserialize)]
pub struct TransferSignalRequest {
    pub account_id: String,
    pub transfer_id: String,
    pub kind: String,
    #[serde(default)]
    pub data: Value,
    /// The other side's device. Only taking back our own offer (`file_cancel`) needs none.
    #[serde(default)]
    pub target_device: Option<u32>,
    /// With relay-only calls on: the user agreed that this transfer shows their IP address
    /// (with `file_accept`; kept for the rest of the transfer).
    #[serde(default)]
    pub direct_ok: bool,
}

#[derive(Debug, Deserialize)]
pub struct TransferStatusRequest {
    pub transfer_id: String,
    pub status: String,
    /// The other side's device, once it is known.
    #[serde(default)]
    pub device: Option<u32>,
}

/// What this device alone keeps about an open transfer.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct TransferLocal {
    /// The transfer's key (base64 of 32 bytes).
    key: String,
    /// Whatever the app needs to go on after a restart (its files, its folder); opaque here.
    #[serde(default)]
    local: Option<String>,
    /// The user agreed to this transfer going direct while their calls are relay-only.
    #[serde(default)]
    direct_ok: bool,
}

#[derive(Debug, Deserialize)]
pub struct TransferIdRequest {
    pub transfer_id: String,
}

#[derive(Debug, Serialize)]
pub struct TransferKey {
    pub key: String,
}

#[derive(Debug, Deserialize)]
pub struct TransferLocalRequest {
    pub transfer_id: String,
    #[serde(default)]
    pub local: Option<String>,
}

/// An open transfer the app can pick up again.
#[derive(Debug, Serialize)]
pub struct ResumableTransfer {
    pub conversation_id: String,
    /// The other account.
    pub account_id: String,
    pub entry: TransferEntry,
    pub local: String,
}

/// Payload of the `file_transfer_signal` event.
#[derive(Debug, Serialize)]
pub struct TransferSignalEvent {
    pub account_id: String,
    pub device_id: u32,
    pub conversation_id: String,
    pub transfer_id: String,
    pub kind: String,
    pub data: Value,
}

fn message_id(transfer_id: &str) -> String {
    format!("sys-ft-{transfer_id}")
}

/// The files of an offer with names safe to show and to save under; `None` if it is not one.
fn clean_files(files: &[TransferFile]) -> Option<Vec<TransferFile>> {
    if files.is_empty() || files.len() > MAX_FILES || files.iter().any(|f| f.size > MAX_SIZE) {
        return None;
    }
    Some(files.iter().map(|f| TransferFile { name: sanitize_file_name(&f.name), size: f.size }).collect())
}

fn relay_only_error() -> CoreError {
    CoreError::new(ErrorCode::Forbidden, "relay_only: with relay-only calls a direct transfer needs the user's yes")
}

fn is_final(status: &str) -> bool {
    !matches!(status, "offered" | "active")
}

impl Inner {
    /// This transfer may open a direct connection from here: always, unless the user's own
    /// relay-only setting is on (whatever the server's policy for calls) and they did not agree
    /// for this transfer.
    pub(super) fn transfer_may_go_direct(&self, transfer_id: &str) -> bool {
        !self.relay_only() || self.transfer_locals().ok().and_then(|mut l| l.remove(transfer_id)).is_some_and(|l| l.direct_ok)
    }

    fn direct_transfer_refused(&self, transfer_id: &str) -> Result<()> {
        if self.transfer_may_go_direct(transfer_id) {
            return Ok(());
        }
        Err(relay_only_error())
    }

    /// Offers files to the peer of a direct conversation and records the entry.
    pub async fn file_transfer_offer(self: &Rc<Self>, req: TransferOfferRequest) -> Result<TransferOffered> {
        let row = self.conversation_row(&req.conversation_id)?;
        let peer = match (row.kind.as_str(), row.peer_account_id) {
            ("direct", Some(peer)) => peer,
            _ => return Err(CoreError::invalid("direct transfers are for one-to-one chats")),
        };
        if peer == self.me()? || self.is_blocked(&peer) {
            return Err(CoreError::invalid("cannot send files to this account"));
        }
        if self.relay_only() && !req.direct_ok {
            return Err(relay_only_error());
        }
        let files = clean_files(&req.files).ok_or_else(|| CoreError::invalid("invalid file list"))?;
        // Offering files accepts their message request, like sending a message.
        self.accept_on_send(&req.conversation_id)?;
        let id = new_id();
        let key = transfer_crypto::new_key();
        let entry = TransferEntry { id: id.clone(), files: files.clone(), status: "offered".into(), from_me: true, device: None };
        self.record_transfer(&req.conversation_id, &self.me()?, &entry, now_ms())?;
        self.put_transfer_local(&id, Some(TransferLocal { key: key.clone(), local: None, direct_ok: req.direct_ok }))?;
        self.report_transfer("offered", &entry);
        let signal = CallSignal {
            call_id: id.clone(),
            kind: "file_offer".into(),
            data: serde_json::json!({ "files": files, "key": key }),
            target_device: None,
            group_id: None,
        };
        // Stored by the server: a peer that is offline finds the offer when it comes back.
        if let Err(e) = self.send_to_account(&peer, &Content::Call(signal), false).await {
            self.set_transfer_status(&id, "failed", None)?;
            return Err(e);
        }
        Ok(TransferOffered { message_id: message_id(&id), transfer_id: id })
    }

    /// Sends an answer or a connection signal of a transfer to the one device it is with.
    pub async fn file_transfer_signal(self: &Rc<Self>, req: TransferSignalRequest) -> Result<()> {
        if !is_id(&req.transfer_id) || !SIGNALS.contains(&req.kind.as_str()) {
            return Err(CoreError::invalid("invalid transfer signal"));
        }
        if req.account_id == self.me()? || self.is_blocked(&req.account_id) {
            return Err(CoreError::invalid("cannot send files to this account"));
        }
        // Taking back what we offered is for every device of the peer: the offer went to all of
        // them, and each still shows it until told.
        let ours = self.transfer_entry(&req.transfer_id)?.is_some_and(|e| e.from_me);
        let target = if req.kind == "file_cancel" && ours { None } else { req.target_device };
        if target.is_none() && !(req.kind == "file_cancel" && ours) {
            return Err(CoreError::invalid("invalid transfer signal"));
        }
        let mut data = req.data;
        match req.kind.as_str() {
            "file_accept" | "file_resume" => {
                if req.direct_ok {
                    if let Some(mut l) = self.transfer_locals()?.remove(&req.transfer_id).filter(|l| !l.direct_ok) {
                        l.direct_ok = true;
                        self.put_transfer_local(&req.transfer_id, Some(l))?;
                    }
                }
                self.direct_transfer_refused(&req.transfer_id)?;
                if let Some(conv) = self.conversation_id_for_peer(&req.account_id)? {
                    self.accept_on_send(&conv)?;
                }
            }
            "file_sdp" => {
                self.direct_transfer_refused(&req.transfer_id)?;
                if !call_checks::valid_data_sdp_signal(&data) {
                    let outline = data.get("sdp").and_then(Value::as_str).map(call_checks::sdp_outline).unwrap_or_else(|| "no sdp".into());
                    log::warn!("file transfer: our own description did not pass the check: {outline}");
                    return Err(CoreError::invalid("invalid transfer signal"));
                }
            }
            "file_ice" => {
                self.direct_transfer_refused(&req.transfer_id)?;
                match call_checks::direct_only_ice_signal(&data) {
                    Some(d) => data = d,
                    None => return Ok(()),
                }
            }
            _ => {}
        }
        // Asking again for a connection is for a sender that is there now: the server does not
        // keep it for later (the receiver asks again by itself).
        let online = req.kind == "file_resume";
        let signal = CallSignal { call_id: req.transfer_id, kind: req.kind, data, target_device: target, group_id: None };
        self.send_to_account(&req.account_id, &Content::Call(signal), online).await
    }

    /// The transfer's key, while the transfer is open.
    pub fn file_transfer_key(&self, req: TransferIdRequest) -> Result<TransferKey> {
        match self.transfer_locals()?.remove(&req.transfer_id) {
            Some(l) => Ok(TransferKey { key: l.key }),
            None => Err(CoreError::new(ErrorCode::NotFound, "no such transfer")),
        }
    }

    /// Keeps (or, with none, forgets) what the app needs to go on with a transfer after a
    /// restart.
    pub fn file_transfer_local_set(&self, req: TransferLocalRequest) -> Result<()> {
        let Some(mut l) = self.transfer_locals()?.remove(&req.transfer_id) else {
            return Err(CoreError::new(ErrorCode::NotFound, "no such transfer"));
        };
        if req.local.as_ref().is_some_and(|l| l.len() > MAX_LOCAL) {
            return Err(CoreError::invalid("too much to keep"));
        }
        l.local = req.local;
        self.put_transfer_local(&req.transfer_id, Some(l))
    }

    /// The open transfers of this device that the app said how to pick up again. What is kept
    /// about transfers that are over or gone (a disappearing entry) is dropped on the way.
    pub fn file_transfers_resumable(&self) -> Result<Vec<ResumableTransfer>> {
        let mut out = Vec::new();
        for (id, l) in self.transfer_locals()? {
            let open = self.transfer_entry(&id)?.filter(|e| !is_final(&e.status));
            let conv = self.transfer_conversation(&id)?;
            let peer = conv.as_deref().and_then(|c| self.conversation_row(c).ok()).and_then(|c| c.peer_account_id);
            match (open, conv, peer) {
                (Some(entry), Some(conversation_id), Some(account_id)) => {
                    if let Some(local) = l.local {
                        out.push(ResumableTransfer { conversation_id, account_id, entry, local });
                    }
                }
                _ => self.put_transfer_local(&id, None)?,
            }
        }
        Ok(out)
    }

    fn transfer_locals(&self) -> Result<std::collections::HashMap<String, TransferLocal>> {
        Ok(self.db.borrow().kv_get_json(LOCAL_KEY)?.unwrap_or_default())
    }

    fn put_transfer_local(&self, transfer_id: &str, local: Option<TransferLocal>) -> Result<()> {
        let mut all = self.transfer_locals()?;
        match local {
            Some(l) => all.insert(transfer_id.to_string(), l),
            None => all.remove(transfer_id),
        };
        self.db.borrow().kv_set_json(LOCAL_KEY, &all)
    }

    /// Moves a transfer's entry to `status` (the UI knows how the bytes went). A final status
    /// stays; `device` names the other side's device once it is known.
    pub fn file_transfer_status(&self, req: TransferStatusRequest) -> Result<()> {
        if !is_id(&req.transfer_id) || !STATUSES.contains(&req.status.as_str()) {
            return Err(CoreError::invalid("invalid transfer status"));
        }
        self.set_transfer_status(&req.transfer_id, &req.status, req.device)
    }

    pub(super) async fn handle_file_signal(&self, from: &str, device: u32, sent_at: i64, s: CallSignal) -> Result<()> {
        let session = self.session()?;
        if s.target_device.is_some_and(|d| d != session.account.device_id) || !is_id(&s.call_id) || s.group_id.is_some() {
            return Ok(());
        }
        // Transfers are between two people; our own other devices take no part.
        if from == session.account.account_id || self.is_blocked(from) {
            return Ok(());
        }
        // Only in a conversation we accepted: a stranger neither fills the chat with offers nor
        // gets to open a connection to this device.
        let Some(conv) = self.conversation_id_for_peer(from)? else { return Ok(()) };
        if !self.conversation_accepted_id(&conv) {
            return Ok(());
        }
        let Some(age) = call_checks::signal_age(now_ms(), sent_at) else { return Ok(()) };
        let mut data = s.data;
        match s.kind.as_str() {
            "file_offer" => {
                if s.target_device.is_some() || age > OFFER_MAX_AGE_MS {
                    return Ok(());
                }
                let files: Option<Vec<TransferFile>> = data.get("files").cloned().and_then(|f| serde_json::from_value(f).ok());
                let Some(files) = files.as_deref().and_then(clean_files) else { return Ok(()) };
                // No key, no transfer: nothing travels protected by the channel alone.
                let Some(key) = data.get("key").and_then(Value::as_str).filter(|k| transfer_crypto::parse_key(k).is_some()) else { return Ok(()) };
                if self.transfer_entry(&s.call_id)?.is_none() {
                    self.put_transfer_local(&s.call_id, Some(TransferLocal { key: key.to_string(), local: None, direct_ok: false }))?;
                }
                let entry = TransferEntry { id: s.call_id.clone(), files, status: "offered".into(), from_me: false, device: Some(device) };
                // A repeated offer changes nothing (the entry is inserted once).
                self.record_transfer(&conv, from, &entry, sent_at)?;
                data = Value::Null;
            }
            kind if SIGNALS.contains(&kind) => {
                // Answers and connection signals name the device they are for, and the transfer
                // must be one this device knows, still open, with that account.
                let Some(entry) = self.transfer_entry(&s.call_id)? else {
                    log::warn!("file transfer: {kind} for a transfer this device does not know");
                    return Ok(());
                };
                log::info!("file transfer: {kind} arrived (entry {}, from its device: {})", entry.status, entry.device.is_none_or(|d| d == device));
                // Only the one who offered may speak to all our devices, and only to take it back.
                if (s.target_device.is_none() && (kind != "file_cancel" || entry.from_me)) || self.transfer_conversation(&s.call_id)?.as_deref() != Some(conv.as_str()) {
                    return Ok(());
                }
                if is_final(&entry.status) {
                    // Accepting an offer we took back (or that failed here): that device is
                    // told, so its entry closes instead of waiting for a connection.
                    if matches!(kind, "file_accept" | "file_resume") && entry.from_me && entry.status != "done" && age <= SIGNAL_MAX_AGE_MS {
                        let cancel = CallSignal { call_id: s.call_id.clone(), kind: "file_cancel".into(), data: Value::Null, target_device: Some(device), group_id: None };
                        if let Err(e) = self.send_to_account(from, &Content::Call(cancel), false).await {
                            log::warn!("file transfer: could not tell the peer the offer is over: {}", e.message);
                        }
                    }
                    return Ok(());
                }
                // Once a device of the peer is in, only that device speaks for the transfer.
                if entry.device.is_some_and(|d| d != device) {
                    return Ok(());
                }
                match kind {
                    // Only the receiver answers; only the sender is answered.
                    "file_accept" | "file_resume" | "file_decline" | "file_done" if !entry.from_me => return Ok(()),
                    "file_accept" | "file_resume" if age > SIGNAL_MAX_AGE_MS => return Ok(()),
                    "file_decline" => self.set_transfer_status(&s.call_id, "declined", Some(device))?,
                    "file_cancel" => self.set_transfer_status(&s.call_id, "cancelled", None)?,
                    "file_done" => self.set_transfer_status(&s.call_id, "done", Some(device))?,
                    "file_sdp" => {
                        if age > SIGNAL_MAX_AGE_MS || !self.transfer_may_go_direct(&s.call_id) {
                            log::warn!("file transfer: a description is dropped (age {age} ms, direct allowed: {})", self.transfer_may_go_direct(&s.call_id));
                            return Ok(());
                        }
                        if !call_checks::valid_data_sdp_signal(&data) {
                            let outline = data.get("sdp").and_then(Value::as_str).map(call_checks::sdp_outline).unwrap_or_else(|| "no sdp".into());
                            log::warn!("file transfer: a description did not pass the check (type {:?}): {outline}", data.get("type"));
                            return Ok(());
                        }
                    }
                    "file_ice" => {
                        if age > SIGNAL_MAX_AGE_MS || !self.transfer_may_go_direct(&s.call_id) {
                            log::warn!("file transfer: candidates are dropped (age {age} ms)");
                            return Ok(());
                        }
                        match call_checks::clean_ice_signal(&data).and_then(|d| call_checks::direct_only_ice_signal(&d)) {
                            Some(d) => data = d,
                            None => return Ok(()),
                        }
                    }
                    _ => {}
                }
            }
            _ => return Ok(()),
        }
        self.emit(
            "file_transfer_signal",
            &TransferSignalEvent {
                account_id: from.to_string(),
                device_id: device,
                conversation_id: conv,
                transfer_id: s.call_id,
                kind: s.kind,
                data,
            },
        );
        Ok(())
    }

    fn record_transfer(&self, conv: &str, actor: &str, entry: &TransferEntry, at: i64) -> Result<()> {
        let value = serde_json::to_string(entry).map_err(|e| CoreError::invalid(e.to_string()))?;
        let timer = self.conversation_row(conv).map(|c| c.disappearing_seconds).unwrap_or(0);
        self.insert_system_message_expiring(conv, "file_transfer", Some(actor.to_string()), vec![], Some(value), Some(format!("ft-{}", entry.id)), at, timer)
    }

    fn transfer_entry(&self, transfer_id: &str) -> Result<Option<TransferEntry>> {
        Ok(self
            .message_row(&message_id(transfer_id))?
            .and_then(|m| m.system)
            .filter(|s| s.kind == "file_transfer")
            .and_then(|s| s.value)
            .and_then(|v| serde_json::from_str(&v).ok()))
    }

    fn transfer_conversation(&self, transfer_id: &str) -> Result<Option<String>> {
        Ok(self.message_row(&message_id(transfer_id))?.map(|m| m.conversation_id))
    }

    /// Tells the server that a transfer we offered started or how it ended, for its daily
    /// totals (`POST /v1/transfers/report`): the event and the files' total size, which the
    /// server counts as a range. Nothing names the transfer, the conversation or the files,
    /// and the server keeps no account with it. Best effort: an older server has no such
    /// address, and a report that does not arrive is not sent again.
    fn report_transfer(&self, event: &'static str, entry: &TransferEntry) {
        let Ok(session) = self.session() else { return };
        let size = entry.files.iter().fold(0u64, |a, f| a.saturating_add(f.size));
        crate::platform::rt::spawn_local(async move {
            let body = serde_json::json!({ "event": event, "size": size });
            if let Err(e) = session.api.post::<_, Value>("/v1/transfers/report", &body).await {
                log::debug!("file transfer: the {event} report was not sent: {}", e.message);
            }
        });
    }

    fn set_transfer_status(&self, transfer_id: &str, status: &str, device: Option<u32>) -> Result<()> {
        let id = message_id(transfer_id);
        let Some(row) = self.message_row(&id)? else { return Err(CoreError::new(ErrorCode::NotFound, "no such transfer")) };
        let Some(mut system) = row.system.filter(|s| s.kind == "file_transfer") else {
            return Err(CoreError::new(ErrorCode::NotFound, "no such transfer"));
        };
        let Some(mut entry) = system.value.as_deref().and_then(|v| serde_json::from_str::<TransferEntry>(v).ok()) else {
            return Err(CoreError::new(ErrorCode::NotFound, "no such transfer"));
        };
        if is_final(&entry.status) || (entry.status == status && (device.is_none() || device == entry.device)) {
            return Ok(());
        }
        if is_final(status) {
            // Over: the key and what was kept to pick it up again are of no more use.
            self.put_transfer_local(transfer_id, None)?;
        }
        let before = std::mem::replace(&mut entry.status, status.to_string());
        if device.is_some() {
            entry.device = device;
        }
        // Only the side that offered reports, so a transfer counts once.
        if entry.from_me {
            let event = match status {
                "active" if before == "offered" => Some("accepted"),
                "done" => Some("done"),
                "declined" => Some("declined"),
                "cancelled" => Some("cancelled"),
                "failed" => Some("failed"),
                _ => None,
            };
            if let Some(event) = event {
                self.report_transfer(event, &entry);
            }
        }
        system.value = Some(serde_json::to_string(&entry).map_err(|e| CoreError::invalid(e.to_string()))?);
        let json = serde_json::to_string(&system).map_err(|e| CoreError::invalid(e.to_string()))?;
        self.db.borrow().conn.execute("UPDATE messages SET system_json = ?2 WHERE id = ?1", rusqlite::params![id, json])?;
        self.emit_message(&id, false);
        self.vault_put_message(&id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_are_cleaned() {
        let f = |name: &str, size: u64| TransferFile { name: name.into(), size };
        assert!(clean_files(&[]).is_none());
        assert!(clean_files(&[f("a", MAX_SIZE + 1)]).is_none());
        assert!(clean_files(&vec![f("a", 1); MAX_FILES + 1]).is_none());
        let out = clean_files(&[f("../../etc/passwd", 5), f("a\\b:c.txt", 0), f("film.mkv", 100 << 30)]).unwrap();
        assert_eq!(out[0].name, "passwd");
        assert!(!out[1].name.contains(['\\', ':', '/']));
        assert_eq!(out[2], f("film.mkv", 100 << 30));
    }

    #[test]
    fn open_and_final_statuses() {
        assert!(!is_final("offered") && !is_final("active"));
        for s in ["done", "declined", "cancelled", "failed"] {
            assert!(is_final(s) && STATUSES.contains(&s));
        }
    }
}
