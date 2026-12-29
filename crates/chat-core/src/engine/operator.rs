//! Statements signed by the operator of the server: the badge of an official account and the
//! notices shown in the app.
//!
//! The server stores and delivers them, but the app does not take its word for either: each
//! carries an Ed25519 signature made in the operator's admin app, and it is checked against
//! the operator keys pinned from `/v1/info` at first contact (like the sealed sender trust
//! root, the zkgroup parameters and the key transparency key). A server that later announces
//! other keys does not get them adopted; a server that never announced any gets no badge and
//! no notice accepted.
//!
//! The signed strings are those of the server (server-rs/src/operator.rs) byte for byte:
//!
//! * badge:  `dialog-operator-badge-v1`, account id, base64(identity key), issued_at, label
//! * notice: `dialog-operator-notice-v1`, target (`*` or an account id), created_at,
//!   hex(sha256(title)), hex(sha256(body))
//! * media of a notice: `dialog-operator-notice-media-v1`, the four fields of the notice,
//!   hex(sha256(file)), size in bytes, mime
//!
//! A badge covers the identity key: it is checked against the key this device holds for the
//! account (the pinned Signal identity when there is one), so a badge does not pass to whoever
//! the server gives the account's key to. A notice covers its target: one for another account
//! is not shown to us. Both are derived data of this device: never put in the vault.
//!
//! The video of a notice has a signature of its own, by the same key. When it does not verify
//! the notice is shown without it. The file is fetched only when the user asks to see it (it
//! may be hundreds of megabytes on mobile data), written encrypted as it arrives (never whole in
//! memory, except in the browser, whose files are; platform/web/fs.rs) and kept only if it has
//! the signed size and hash. A connection that breaks goes on from the last byte.

use std::collections::HashSet;
use std::io::BufWriter;
use std::path::PathBuf;
use std::time::Duration;

use ed25519_dalek::{Signature, VerifyingKey};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use serde_json::json;

use super::Inner;
use crate::crypto::{b64, sha256, unb64};
use crate::error::{CoreError, ErrorCode, Result};
use crate::media_crypto::Encryptor;
use crate::model::{Notice, NoticeMedia};
use crate::util::now_ms;

pub const BADGE_CONTEXT: &str = "dialog-operator-badge-v1";
pub const NOTICE_CONTEXT: &str = "dialog-operator-notice-v1";
pub const NOTICE_MEDIA_CONTEXT: &str = "dialog-operator-notice-media-v1";
/// Target of a notice for every account.
pub const EVERYONE: &str = "*";
pub const MAX_LABEL: usize = 40;
pub const MAX_TITLE: usize = 120;
pub const MAX_BODY: usize = 2000;
/// The only kind of file shown with a notice.
const MEDIA_MIME: &str = "video/mp4";
/// Largest file accepted, whatever was signed: the most a server can be set to
/// (CHATAPP_NOTICE_MEDIA_MAX_MB).
const MAX_MEDIA_BYTES: i64 = 1024 * 1024 * 1024;
/// How much of a download is hashed, encrypted and written at a time.
const PIECE: usize = 1 << 20;
/// Tries in a row that bring nothing before a download is given up.
const MAX_IDLE_TRIES: u32 = 4;
/// A connection that sends nothing for this long is given up.
const STALLED: Duration = Duration::from_secs(45);
/// Files of notices in the media directory: `notice-<id>.mp4`.
pub(super) const MEDIA_PREFIX: &str = "notice-";
/// Notices one report of what was read may name (the server's limit).
const REPORT_PAGE: usize = 100;
/// Notices kept on this device (the newest).
const KEEP_NOTICES: i64 = 200;

/// The operator keys pinned at first contact (base64, JSON array).
const KEYS_KEY: &str = "operator_keys";
/// The last set of keys the server announced that differs from the pinned one (to log it once).
const REFUSED_KEY: &str = "operator_keys_refused";
/// Id of the newest notice fetched from the server.
const CURSOR_KEY: &str = "notices_after";
/// Set once the notices stored by a version that ignored videos were looked at again.
const MEDIA_CHECKED_KEY: &str = "notices_media_checked";

/// The badge of an official account, as directory entries and profiles carry it.
#[derive(Debug, Clone, Deserialize)]
pub struct BadgeDto {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub issued_at: i64,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub signature: String,
}

#[derive(Debug, Clone, Deserialize)]
struct NoticeDto {
    id: i64,
    #[serde(default)]
    target: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    created_at: i64,
    #[serde(default)]
    key: String,
    #[serde(default)]
    signature: String,
    #[serde(default)]
    media: Option<MediaDto>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct MediaDto {
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    mime: String,
    #[serde(default)]
    signature: String,
}

#[derive(Deserialize)]
struct NoticesPage {
    #[serde(default)]
    notices: Vec<NoticeDto>,
    #[serde(default)]
    more: bool,
}

/// The reply of `list_notices`.
#[derive(Debug, Clone, Serialize)]
pub struct NoticeList {
    pub notices: Vec<Notice>,
    pub unread: i64,
}

pub fn badge_string(account_id: &str, identity_key: &[u8], issued_at: i64, label: &str) -> String {
    format!("{BADGE_CONTEXT}\n{account_id}\n{}\n{issued_at}\n{label}", b64(identity_key))
}

pub fn notice_string(target: &str, created_at: i64, title: &str, body: &str) -> String {
    format!(
        "{NOTICE_CONTEXT}\n{target}\n{created_at}\n{}\n{}",
        hex::encode(sha256(title.as_bytes())),
        hex::encode(sha256(body.as_bytes()))
    )
}

pub fn notice_media_string(target: &str, created_at: i64, title: &str, body: &str, sha256_hex: &str, size: i64, mime: &str) -> String {
    format!(
        "{NOTICE_MEDIA_CONTEXT}\n{target}\n{created_at}\n{}\n{}\n{sha256_hex}\n{size}\n{mime}",
        hex::encode(sha256(title.as_bytes())),
        hex::encode(sha256(body.as_bytes()))
    )
}

/// Whether `signature` (base64) by `key` (base64), one of the pinned keys, verifies `message`.
fn signed_by_pinned(pinned: &[[u8; 32]], key: &str, signature: &str, message: &str) -> bool {
    let Some(key) = unb64(key).ok().and_then(|k| <[u8; 32]>::try_from(k).ok()) else { return false };
    if !pinned.contains(&key) {
        return false;
    }
    let (Ok(vk), Some(sig)) = (VerifyingKey::from_bytes(&key), unb64(signature).ok().and_then(|s| Signature::from_slice(&s).ok()))
    else {
        return false;
    };
    vk.verify_strict(message.as_bytes(), &sig).is_ok()
}

/// One line of visible text exactly as signed: no control characters, no spaces around it,
/// 1..=max characters.
fn is_clean_line(s: &str, max: usize) -> bool {
    let n = s.chars().count();
    n >= 1 && n <= max && s.trim() == s && !s.chars().any(char::is_control)
}

/// Text of several lines exactly as signed: no control characters but `\n`, 1..=max characters.
fn is_clean_text(s: &str, max: usize) -> bool {
    let n = s.chars().count();
    n >= 1 && n <= max && s.trim() == s && !s.chars().any(|c| c.is_control() && c != '\n')
}

/// The label of a valid badge of `account_id`, whose identity key (as this device knows it) is
/// `identity_key`. None for anything else.
pub fn verify_badge(pinned: &[[u8; 32]], account_id: &str, identity_key: &[u8], badge: &BadgeDto) -> Option<String> {
    if !is_clean_line(&badge.label, MAX_LABEL) {
        return None;
    }
    let message = badge_string(account_id, identity_key, badge.issued_at, &badge.label);
    signed_by_pinned(pinned, &badge.key, &badge.signature, &message).then(|| badge.label.clone())
}

/// Whether a notice the server delivered to `me` was signed by the operator for `me` (or for
/// everyone), with text within the limits.
fn verify_notice(pinned: &[[u8; 32]], me: &str, n: &NoticeDto) -> bool {
    let for_us = n.target == EVERYONE || super::sealed::same_account(&n.target, me);
    for_us
        && is_clean_line(&n.title, MAX_TITLE)
        && is_clean_text(&n.body, MAX_BODY)
        && signed_by_pinned(pinned, &n.key, &n.signature, &notice_string(&n.target, n.created_at, &n.title, &n.body))
}

/// The media of a notice that verified, when the operator signed it for this very notice and it
/// is a kind this app shows. None: the notice is shown as text.
fn verified_media<'a>(pinned: &[[u8; 32]], n: &'a NoticeDto) -> Option<&'a MediaDto> {
    let m = n.media.as_ref()?;
    let message = notice_media_string(&n.target, n.created_at, &n.title, &n.body, &m.sha256, m.size, &m.mime);
    let ok = m.mime == MEDIA_MIME
        && (1..=MAX_MEDIA_BYTES).contains(&m.size)
        && m.sha256.len() == 64
        && m.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && signed_by_pinned(pinned, &n.key, &m.signature, &message);
    if !ok {
        log::warn!("the media of notice {} does not verify or is of an unknown kind: shown without it", n.id);
    }
    ok.then_some(m)
}

/// A file on its way to the disk: hashed and encrypted piece by piece.
struct Incoming<W: std::io::Write> {
    out: Encryptor<W>,
    hash: Sha256,
}

impl<W: std::io::Write> Incoming<W> {
    fn new(key: &[u8; 32], size: u64, out: W) -> Result<Self> {
        Ok(Self { out: Encryptor::new(key, size, out)?, hash: Sha256::new() })
    }

    /// Fails when there is more than the signed size.
    fn write(&mut self, data: &[u8]) -> Result<()> {
        self.hash.update(data);
        self.out.write(data)
    }

    /// Whether the whole of it is the file that was signed (fails when it is shorter).
    fn finish(self, sha256_hex: &str) -> Result<bool> {
        self.out.finish()?;
        Ok(hex::encode(self.hash.finalize()) == sha256_hex)
    }
}

/// A failure after which asking again can help: the network's, or a passing one of the server.
fn may_pass(e: &CoreError) -> bool {
    e.is_network() || matches!(e.code, ErrorCode::RateLimited | ErrorCode::Internal)
}

/// The valid 32-byte Ed25519 keys of a list in base64, without duplicates.
fn parse_keys(keys: &[String]) -> Vec<[u8; 32]> {
    let mut out: Vec<[u8; 32]> = Vec::new();
    for k in keys {
        let Some(key) = unb64(k).ok().and_then(|k| <[u8; 32]>::try_from(k).ok()) else { continue };
        if VerifyingKey::from_bytes(&key).is_ok() && !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

impl Inner {
    /// The pinned operator keys (empty: none pinned, nothing is accepted).
    pub(super) fn operator_keys(&self) -> Vec<[u8; 32]> {
        let keys: Vec<String> = self.db.borrow().kv_get_json(KEYS_KEY).ok().flatten().unwrap_or_default();
        parse_keys(&keys)
    }

    /// Pins the operator keys (each time the connection starts), then catches up on our own
    /// badge and the notices. The first non-empty set is pinned; a different set announced
    /// later is not adopted (and logged once).
    pub(super) async fn operator_setup(&self) -> Result<()> {
        let info = self.session()?.api.info().await?;
        let announced = parse_keys(&info.operator_keys);
        let pinned = self.operator_keys();
        if pinned.is_empty() {
            if !announced.is_empty() {
                let keys: Vec<String> = announced.iter().map(b64).collect();
                self.db.borrow().kv_set_json(KEYS_KEY, &keys)?;
            }
        } else {
            let same = announced.len() == pinned.len() && announced.iter().all(|k| pinned.contains(k));
            if !same {
                let keys: Vec<String> = announced.iter().map(b64).collect();
                let logged: Option<Vec<String>> = self.db.borrow().kv_get_json(REFUSED_KEY)?;
                if logged.as_ref() != Some(&keys) {
                    log::error!("the server announces other operator keys than the pinned ones: keeping the pinned keys");
                    self.db.borrow().kv_set_json(REFUSED_KEY, &keys)?;
                }
            }
        }
        if let Err(e) = self.refresh_own_badge().await {
            log::debug!("own badge: {e}");
        }
        self.fetch_notices().await?;
        self.recheck_notices_for_media().await
    }

    /// The identity key a badge of `account_id` must be signed over: ours for our account, the
    /// pinned Signal identity for anyone else (None when there is none yet).
    pub(super) fn badge_identity(&self, account_id: &str) -> Option<Vec<u8>> {
        let s = self.session().ok()?;
        if super::sealed::same_account(account_id, &s.account.account_id) {
            return Some(s.keys.identity.identity_key().serialize().to_vec());
        }
        self.db
            .borrow()
            .conn
            .query_row("SELECT identity_key FROM identities WHERE account_id = ?1", [account_id], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// What a fresh directory entry or profile says about `account_id`'s badge: `Some(label)`
    /// for a valid one, `Some(None)` for none (absent or not valid), and None when it cannot
    /// be judged because this device knows no identity key for the account
    /// (`entry_identity_key`: the key of the same directory entry, used only when this device
    /// has not pinned one).
    pub(super) fn judge_badge(&self, account_id: &str, entry_identity_key: Option<&str>, badge: Option<&BadgeDto>) -> Option<Option<String>> {
        let Some(badge) = badge else { return Some(None) };
        let pinned = self.operator_keys();
        if pinned.is_empty() {
            return Some(None);
        }
        let identity = self.badge_identity(account_id).or_else(|| entry_identity_key.and_then(|k| unb64(k).ok()))?;
        let label = verify_badge(&pinned, account_id, &identity, badge);
        if label.is_none() {
            log::warn!("a badge served for {account_id} does not verify: not shown");
        }
        Some(label)
    }

    /// `judge_badge` of a directory entry, which always carries the account's key.
    pub(super) fn entry_badge(&self, entry: &crate::api::DirectoryEntryDto) -> Option<String> {
        self.judge_badge(&entry.account_id, Some(&entry.identity_key), entry.badge.as_ref()).flatten()
    }

    /// Stores what a fresh directory entry or profile says about `account_id`'s badge (`label`:
    /// the verified label, None: no valid badge). Returns whether it changed; the caller
    /// announces the contact.
    pub(super) fn store_badge(&self, account_id: &str, label: Option<&str>) -> Result<bool> {
        let changed = self.db.borrow().conn.execute(
            "UPDATE contacts SET official = ?2 WHERE account_id = ?1 AND official IS NOT ?2",
            params![account_id, label],
        )?;
        Ok(changed > 0)
    }

    /// `store_badge`, announcing the contact (and its conversation) when it changed.
    pub(super) fn apply_badge(&self, account_id: &str, label: Option<&str>) -> Result<()> {
        if self.store_badge(account_id, label)? {
            self.emit_contact(account_id);
        }
        Ok(())
    }

    /// Our own badge, as the profile shows it. Announces the profile when it changed.
    pub(super) fn set_own_badge(&self, label: Option<String>) -> Result<()> {
        let mut p = self.get_profile()?;
        if p.official != label {
            p.official = label;
            self.db.borrow().kv_set_json("profile", &p)?;
            self.emit("profile_updated", &p);
        }
        Ok(())
    }

    /// Reads our own directory entry for our badge.
    async fn refresh_own_badge(&self) -> Result<()> {
        let s = self.session()?;
        let me = s.account.account_id.clone();
        let entry: crate::api::DirectoryEntryDto = s.api.get(&format!("/v1/directory/account/{me}")).await?;
        // Checked against our own identity key, whatever key the entry carries.
        let label = self.judge_badge(&me, None, entry.badge.as_ref()).flatten();
        self.set_own_badge(label)
    }

    // --- notices ----------------------------------------------------------------------

    /// Fetches the notices the server has for us after the last one fetched. Notices that do
    /// not verify are skipped (the cursor still moves past them: asking again gives the same
    /// bytes). Without pinned operator keys nothing is fetched, so nothing is skipped either.
    pub(super) async fn fetch_notices(&self) -> Result<()> {
        let pinned = self.operator_keys();
        if pinned.is_empty() {
            return Ok(());
        }
        let s = self.session()?;
        let me = s.account.account_id.clone();
        let mut added = 0;
        // Bounded: a server that always answers "more" cannot keep us here.
        for _ in 0..50 {
            let after: i64 = self.db.borrow().kv_get_json(CURSOR_KEY)?.unwrap_or(0);
            let page: NoticesPage = s.api.get(&format!("/v1/notices?after={after}")).await?;
            let mut last = after;
            for n in &page.notices {
                if n.id <= last {
                    // Out of order or repeated: the server must answer in id order.
                    continue;
                }
                last = n.id;
                if !verify_notice(&pinned, &me, n) {
                    log::warn!("notice {} does not verify against the pinned operator keys: skipped", n.id);
                    continue;
                }
                let m = verified_media(&pinned, n);
                let inserted = self.db.borrow().conn.execute(
                    "INSERT OR IGNORE INTO notices (id, title, body, created_at, received_at, read, media_sha256, media_size, media_mime)
                     VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8)",
                    params![n.id, n.title, n.body, n.created_at, now_ms(), m.map(|m| &m.sha256), m.map(|m| m.size), m.map(|m| &m.mime)],
                )?;
                if inserted > 0 {
                    added += 1;
                    if let Some(notice) = self.notice(n.id)? {
                        self.emit("notice", &notice);
                    }
                }
            }
            if last > after {
                // Never back: a concurrent fetch may have gone further.
                let current: i64 = self.db.borrow().kv_get_json(CURSOR_KEY)?.unwrap_or(0);
                self.db.borrow().kv_set_json(CURSOR_KEY, &last.max(current))?;
            }
            if !page.more || last == after {
                break;
            }
        }
        if added > 0 {
            self.prune_notices()?;
            self.emit_notices_changed()?;
        }
        Ok(())
    }

    /// Keeps the newest notices; the files of the others go with them.
    fn prune_notices(&self) -> Result<()> {
        let gone: Vec<i64> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("DELETE FROM notices WHERE id NOT IN (SELECT id FROM notices ORDER BY id DESC LIMIT ?1) RETURNING id")?;
            let ids = st.query_map([KEEP_NOTICES], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            ids
        };
        for id in gone {
            let _ = crate::platform::fs::remove_file(self.notice_media_path(id));
        }
        Ok(())
    }

    /// Once per device: a version that knew nothing of videos stored the text of a notice and
    /// moved on, so the video of the notice that announced the new version would never show.
    /// Asks for the notices again and adds the media to those still kept here. (The others were
    /// deleted by the user: they do not come back.)
    async fn recheck_notices_for_media(&self) -> Result<()> {
        if self.db.borrow().kv_get_json::<bool>(MEDIA_CHECKED_KEY)?.unwrap_or(false) {
            return Ok(());
        }
        let pinned = self.operator_keys();
        let oldest: Option<i64> = self.db.borrow().conn.query_row("SELECT MIN(id) FROM notices WHERE media_sha256 IS NULL", [], |r| r.get(0))?;
        if let (Some(oldest), false) = (oldest, pinned.is_empty()) {
            let s = self.session()?;
            let me = s.account.account_id.clone();
            let mut after = oldest - 1;
            for _ in 0..50 {
                let page: NoticesPage = s.api.get(&format!("/v1/notices?after={after}")).await?;
                for n in page.notices.iter().filter(|n| n.media.is_some() && verify_notice(&pinned, &me, n)) {
                    let Some(m) = verified_media(&pinned, n) else { continue };
                    // The same statement as the one stored, not another one under its id.
                    self.db.borrow().conn.execute(
                        "UPDATE notices SET media_sha256 = ?5, media_size = ?6, media_mime = ?7
                         WHERE id = ?1 AND title = ?2 AND body = ?3 AND created_at = ?4 AND media_sha256 IS NULL",
                        params![n.id, n.title, n.body, n.created_at, m.sha256, m.size, m.mime],
                    )?;
                }
                let last = page.notices.iter().map(|n| n.id).max().unwrap_or(after);
                if !page.more || last <= after {
                    break;
                }
                after = last;
            }
        }
        self.db.borrow().kv_set_json(MEDIA_CHECKED_KEY, &true)
    }

    // --- the video of a notice ------------------------------------------------------------

    /// Where the file of a notice is kept, encrypted like every media file. Not in the
    /// directory of temporary conversations: a notice is not a chat.
    fn notice_media_path(&self, id: i64) -> PathBuf {
        self.media_dir().join(format!("{MEDIA_PREFIX}{id}.mp4"))
    }

    /// Files that belong to notices kept here (the media checks leave them alone).
    pub(super) fn referenced_notice_media(&self) -> Result<HashSet<PathBuf>> {
        let db = self.db.borrow();
        let mut st = db.conn.prepare("SELECT id FROM notices WHERE media_sha256 IS NOT NULL")?;
        let ids = st.query_map([], |r| r.get::<_, i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids.into_iter().map(|id| self.notice_media_path(id)).collect())
    }

    /// Downloads the file into `part`, encrypted, and checks that it is the signed one. Tells
    /// the UI how far it is (`notice_media_progress`).
    async fn fetch_notice_media(&self, id: i64, size: u64, hash: &str, part: &std::path::Path) -> Result<()> {
        let api = self.session()?.api.clone();
        let file = BufWriter::with_capacity(PIECE, crate::platform::fs::File::create(part)?);
        let mut incoming = Incoming::new(&self.media_key()?, size, file)?;
        let mut written = 0u64;
        let mut idle = 0;
        // Set when this device could not write (the disk is full): asking again is no use, and
        // the encrypted file is no longer in step with the hash.
        let mut unwritable = false;
        let progress = |done: u64| self.emit("notice_media_progress", &serde_json::json!({ "id": id, "done": done, "total": size }));
        progress(0);
        while written < size {
            let before = written;
            let attempt: Result<()> = async {
                let (mut body, start) = api.notice_media(id, written).await?;
                // What we have already, when the server sent the file from its beginning.
                let mut skip = written - start.min(written);
                let mut buf = Vec::with_capacity(PIECE);
                loop {
                    let next = crate::platform::rt::timeout(STALLED, body.next()).await;
                    let chunk = match next {
                        Ok(Ok(chunk)) => chunk,
                        // What arrived before the break counts.
                        broken => {
                            incoming.write(&buf).inspect_err(|_| unwritable = true)?;
                            written += buf.len() as u64;
                            return Err(match broken {
                                Ok(Err(e)) => e.into(),
                                _ => CoreError::new(ErrorCode::Network, "the download stalled"),
                            });
                        }
                    };
                    let last = chunk.is_none();
                    if let Some(chunk) = chunk {
                        let from = skip.min(chunk.len() as u64);
                        skip -= from;
                        buf.extend_from_slice(&chunk[from as usize..]);
                    }
                    if buf.len() >= PIECE || last {
                        incoming.write(&buf).inspect_err(|_| unwritable = true)?;
                        written += buf.len() as u64;
                        buf.clear();
                        progress(written);
                        // Lets the rest of the engine run between pieces.
                        crate::platform::rt::sleep(Duration::ZERO).await;
                    }
                    if last {
                        return Ok(());
                    }
                }
            }
            .await;
            idle = if written > before { 0 } else { idle + 1 };
            match attempt {
                // Ended early without an error: the rest is asked for like after a break.
                Ok(()) if idle < MAX_IDLE_TRIES => {}
                Err(e) if idle < MAX_IDLE_TRIES && !unwritable && may_pass(&e) => {
                    log::info!("the video of notice {id} broke off at {written} of {size} bytes: {e}");
                }
                Ok(()) => return Err(CoreError::new(ErrorCode::Network, "the server does not send the whole video")),
                Err(e) => return Err(e),
            }
            if written < size {
                crate::platform::rt::sleep(Duration::from_secs(1 << idle)).await;
            }
        }
        if !incoming.finish(hash)? {
            log::warn!("the file served for notice {id} is not the one the operator signed: refused");
            return Err(CoreError::internal("the video is not the one the operator signed"));
        }
        Ok(())
    }

    /// Downloads the video of a notice (the user pressed play) and returns the notice with its
    /// `local_path`. A file that is not the one the operator signed is not kept.
    pub async fn download_notice_media(&self, id: i64) -> Result<Notice> {
        let signed: Option<(Option<String>, Option<i64>)> = self
            .db
            .borrow()
            .conn
            .query_row("SELECT media_sha256, media_size FROM notices WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let (Some(hash), Some(size)) = signed.ok_or_else(|| CoreError::not_found("notice not found"))? else {
            return Err(CoreError::not_found("the notice has no media"));
        };
        let path = self.notice_media_path(id);
        // Pressed twice (or in two windows): the second waits, then finds the file.
        let lock = self.notice_media_lock.clone();
        let _one = lock.lock().await;
        if !crate::platform::fs::exists(&path) {
            let part = path.with_extension("part");
            let done = self.fetch_notice_media(id, size as u64, &hash, &part).await;
            if done.is_err() {
                let _ = crate::platform::fs::remove_file(&part);
            }
            done?;
            crate::platform::fs::rename(&part, &path)?;
        }
        match self.notice(id)? {
            Some(n) => Ok(n),
            None => {
                // Deleted while it was downloading.
                let _ = crate::platform::fs::remove_file(&path);
                Err(CoreError::not_found("notice not found"))
            }
        }
    }

    /// Tells the server which notices were read here, so that the operator sees how many accounts
    /// read each one. Best effort: what fails stays unreported and goes with the next report
    /// (after the next fetch, at the latest at the next connection).
    async fn report_notices_read(&self) {
        while !self.notice_reads_refused.get() {
            match self.report_some_notices_read().await {
                Ok(true) => {}
                Ok(false) => return,
                Err(e) => {
                    log::debug!("the notices read here were not reported: {e}");
                    // An older server has no such request: asking again is no use.
                    if !may_pass(&e) {
                        self.notice_reads_refused.set(true);
                    }
                    return;
                }
            }
        }
    }

    /// Reports up to `REPORT_PAGE` notices. Returns whether there may be more.
    async fn report_some_notices_read(&self) -> Result<bool> {
        let ids: Vec<i64> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT id FROM notices WHERE read = 1 AND read_reported = 0 ORDER BY id DESC LIMIT ?1")?;
            let ids = st.query_map([REPORT_PAGE as i64], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            ids
        };
        if ids.is_empty() {
            return Ok(false);
        }
        let api = self.session()?.api.clone();
        let _: serde_json::Value = api.post("/v1/notices/read", &json!({ "ids": ids })).await?;
        let db = self.db.borrow();
        for id in &ids {
            db.conn.execute("UPDATE notices SET read_reported = 1 WHERE id = ?1", [id])?;
        }
        Ok(ids.len() == REPORT_PAGE)
    }

    /// Fetches the notices in the background (we connected, or a server event said there is a
    /// new one), then reports those read here that the server does not know of.
    pub(super) fn spawn_notices_fetch(self: &std::rc::Rc<Self>) {
        let me = self.clone();
        crate::platform::rt::spawn_local(async move {
            if let Err(e) = me.fetch_notices().await {
                log::warn!("notices: {e}");
            }
            me.report_notices_read().await;
        });
    }

    fn notice(&self, id: i64) -> Result<Option<Notice>> {
        Ok(self
            .db
            .borrow()
            .conn
            .query_row(&format!("SELECT {NOTICE_COLUMNS} FROM notices WHERE id = ?1"), [id], notice_from_row)
            .optional()?
            .map(|n| self.with_local_path(n)))
    }

    /// The path is not stored: a file removed by anything else is simply offered again.
    fn with_local_path(&self, mut n: Notice) -> Notice {
        if let Some(m) = n.media.as_mut() {
            let path = self.notice_media_path(n.id);
            m.local_path = crate::platform::fs::exists(&path).then(|| path.to_string_lossy().into_owned());
        }
        n
    }

    fn unread_notices(&self) -> Result<i64> {
        Ok(self.db.borrow().conn.query_row("SELECT COUNT(*) FROM notices WHERE read = 0", [], |r| r.get(0))?)
    }

    fn emit_notices_changed(&self) -> Result<()> {
        let unread = self.unread_notices()?;
        self.emit("notices_changed", &json!({ "unread": unread }));
        Ok(())
    }

    /// The notices on this device, newest first, and how many are unread.
    pub fn list_notices(&self) -> Result<NoticeList> {
        let notices = self
            .db
            .borrow()
            .conn
            .prepare(&format!("SELECT {NOTICE_COLUMNS} FROM notices ORDER BY id DESC"))?
            .query_map([], notice_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let notices = notices.into_iter().map(|n| self.with_local_path(n)).collect();
        Ok(NoticeList { notices, unread: self.unread_notices()? })
    }

    /// Marks every notice as read; the server is told in the background.
    pub fn mark_notices_read(self: &std::rc::Rc<Self>) -> Result<serde_json::Value> {
        let changed = self.db.borrow().conn.execute("UPDATE notices SET read = 1 WHERE read = 0", [])?;
        if changed > 0 {
            self.emit_notices_changed()?;
            let me = self.clone();
            crate::platform::rt::spawn_local(async move { me.report_notices_read().await });
        }
        Ok(json!({ "unread": 0 }))
    }

    pub fn delete_notice(&self, id: i64) -> Result<serde_json::Value> {
        let unread_before = self.unread_notices()?;
        self.db.borrow().conn.execute("DELETE FROM notices WHERE id = ?1", [id])?;
        let _ = crate::platform::fs::remove_file(self.notice_media_path(id));
        if self.unread_notices()? != unread_before {
            self.emit_notices_changed()?;
        }
        Ok(json!({}))
    }
}

const NOTICE_COLUMNS: &str = "id, title, body, created_at, received_at, read, media_size, media_mime";

fn notice_from_row(r: &rusqlite::Row) -> rusqlite::Result<Notice> {
    let media = match (r.get::<_, Option<i64>>(6)?, r.get::<_, Option<String>>(7)?) {
        (Some(size), Some(mime)) => Some(NoticeMedia { mime, size, local_path: None }),
        _ => None,
    };
    Ok(Notice {
        id: r.get(0)?,
        title: r.get(1)?,
        body: r.get(2)?,
        created_at: r.get(3)?,
        received_at: r.get(4)?,
        read: r.get::<_, i64>(5)? != 0,
        media,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    const ACCOUNT: &str = "0b6c8a52-3c1e-4f0e-9a43-2d4f7d1e8b11";
    const OTHER: &str = "1b6c8a52-3c1e-4f0e-9a43-2d4f7d1e8b11";
    const T: i64 = 1_790_000_000_000;

    fn signer() -> (SigningKey, [u8; 32]) {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        (sk, pk)
    }

    fn badge(sk: &SigningKey, account: &str, identity: &[u8], issued_at: i64, label: &str) -> BadgeDto {
        let sig = sk.sign(badge_string(account, identity, issued_at, label).as_bytes()).to_bytes();
        BadgeDto { label: label.into(), issued_at, key: b64(sk.verifying_key().to_bytes()), signature: b64(sig) }
    }

    fn notice(sk: &SigningKey, target: &str, title: &str, body: &str) -> NoticeDto {
        let sig = sk.sign(notice_string(target, T, title, body).as_bytes()).to_bytes();
        NoticeDto {
            id: 1,
            target: target.into(),
            title: title.into(),
            body: body.into(),
            created_at: T,
            key: b64(sk.verifying_key().to_bytes()),
            signature: b64(sig),
            media: None,
        }
    }

    /// `n` with `file` attached, signed by `sk` for it.
    fn with_media(sk: &SigningKey, n: &NoticeDto, file: &[u8], mime: &str) -> NoticeDto {
        let (hash, size) = (hex::encode(sha256(file)), file.len() as i64);
        let sig = sk.sign(notice_media_string(&n.target, n.created_at, &n.title, &n.body, &hash, size, mime).as_bytes()).to_bytes();
        NoticeDto { media: Some(MediaDto { sha256: hash, size, mime: mime.into(), signature: b64(sig) }), ..n.clone() }
    }

    #[test]
    fn the_signed_strings_are_those_of_the_server() {
        assert_eq!(
            badge_string("0b6c8a52-3c1e-4f0e-9a43-2d4f7d1e8b11", &[5, 1, 2], 1790000000000, "Dialog Support"),
            "dialog-operator-badge-v1\n0b6c8a52-3c1e-4f0e-9a43-2d4f7d1e8b11\nBQEC\n1790000000000\nDialog Support"
        );
        assert_eq!(
            notice_string("*", 1790000000000, "Hi", "there"),
            "dialog-operator-notice-v1\n*\n1790000000000\n3639efcd08abb273b1619e82e78c29a7df02c1051b1820e99fc395dcaa3326b8\ne244f187f696561d5fd7e00f618e7ba641dc52e3c137380f6fa23a854b773aac"
        );
    }

    #[test]
    fn a_badge_verifies_only_for_what_it_was_signed_about() {
        let (sk, pk) = signer();
        let pinned = [pk];
        let identity = [5u8; 33];
        let good = badge(&sk, ACCOUNT, &identity, T, "Dialog Support");
        assert_eq!(verify_badge(&pinned, ACCOUNT, &identity, &good).as_deref(), Some("Dialog Support"));

        // Signed by a key that is not pinned.
        let other_signer = SigningKey::from_bytes(&[8u8; 32]);
        assert!(verify_badge(&pinned, ACCOUNT, &identity, &badge(&other_signer, ACCOUNT, &identity, T, "Dialog Support")).is_none());
        // Signed by a pinned key, but presented with another key's name.
        let mut renamed = good.clone();
        renamed.key = b64(other_signer.verifying_key().to_bytes());
        assert!(verify_badge(&[pk, other_signer.verifying_key().to_bytes()], ACCOUNT, &identity, &renamed).is_none());
        // Nothing pinned.
        assert!(verify_badge(&[], ACCOUNT, &identity, &good).is_none());
        // Copied to another account, or the account's identity key replaced.
        assert!(verify_badge(&pinned, OTHER, &identity, &good).is_none());
        assert!(verify_badge(&pinned, ACCOUNT, &[6u8; 33], &good).is_none());
        // Altered label or time.
        let mut b = good.clone();
        b.label = "Dialog Admin".into();
        assert!(verify_badge(&pinned, ACCOUNT, &identity, &b).is_none());
        let mut b = good.clone();
        b.issued_at += 1;
        assert!(verify_badge(&pinned, ACCOUNT, &identity, &b).is_none());
        // Malformed signature or key.
        for (key, sig) in [
            (good.key.clone(), good.signature[..40].to_string()),
            (good.key.clone(), "not base64!".to_string()),
            (good.key.clone(), String::new()),
            (b64([1u8; 31]), good.signature.clone()),
            ("%%%".to_string(), good.signature.clone()),
        ] {
            let b = BadgeDto { key, signature: sig, ..good.clone() };
            assert!(verify_badge(&pinned, ACCOUNT, &identity, &b).is_none());
        }
        // A label that is not one clean line, even when signed.
        for label in ["Dialog\nSupport", "", " Dialog", "Dialog\u{7}", &"x".repeat(MAX_LABEL + 1)] {
            assert!(verify_badge(&pinned, ACCOUNT, &identity, &badge(&sk, ACCOUNT, &identity, T, label)).is_none(), "{label:?}");
        }
        assert!(verify_badge(&pinned, ACCOUNT, &identity, &badge(&sk, ACCOUNT, &identity, T, &"x".repeat(MAX_LABEL))).is_some());
    }

    #[test]
    fn a_notice_verifies_only_for_its_target_and_text() {
        let (sk, pk) = signer();
        let pinned = [pk];
        let everyone = notice(&sk, EVERYONE, "Maintenance", "Tonight at 23:00.\nAbout an hour.");
        assert!(verify_notice(&pinned, ACCOUNT, &everyone));
        let ours = notice(&sk, ACCOUNT, "Hello", "Only for you.");
        assert!(verify_notice(&pinned, ACCOUNT, &ours));
        // The same id in capitals is the same account.
        assert!(verify_notice(&pinned, &ACCOUNT.to_uppercase(), &ours));

        // Another account's notice, served to us as is or relabeled as ours or as everyone's.
        let theirs = notice(&sk, OTHER, "Hello", "Only for you.");
        assert!(!verify_notice(&pinned, ACCOUNT, &theirs));
        assert!(!verify_notice(&pinned, ACCOUNT, &NoticeDto { target: ACCOUNT.into(), ..theirs.clone() }));
        assert!(!verify_notice(&pinned, ACCOUNT, &NoticeDto { target: EVERYONE.into(), ..theirs }));
        // Altered title, body or time.
        assert!(!verify_notice(&pinned, ACCOUNT, &NoticeDto { title: "Maintenance!".into(), ..everyone.clone() }));
        assert!(!verify_notice(&pinned, ACCOUNT, &NoticeDto { body: "Tonight at 22:00.\nAbout an hour.".into(), ..everyone.clone() }));
        assert!(!verify_notice(&pinned, ACCOUNT, &NoticeDto { created_at: T + 1, ..everyone.clone() }));
        // Signed by a key that is not pinned; nothing pinned.
        let other_signer = SigningKey::from_bytes(&[8u8; 32]);
        assert!(!verify_notice(&pinned, ACCOUNT, &notice(&other_signer, EVERYONE, "Maintenance", "Tonight.")));
        assert!(!verify_notice(&[], ACCOUNT, &everyone));
        // Malformed signature.
        assert!(!verify_notice(&pinned, ACCOUNT, &NoticeDto { signature: everyone.signature[..20].into(), ..everyone.clone() }));
        // Text over the limits or with control characters, even when signed.
        assert!(!verify_notice(&pinned, ACCOUNT, &notice(&sk, EVERYONE, &"t".repeat(MAX_TITLE + 1), "body")));
        assert!(!verify_notice(&pinned, ACCOUNT, &notice(&sk, EVERYONE, "two\nlines", "body")));
        assert!(!verify_notice(&pinned, ACCOUNT, &notice(&sk, EVERYONE, "title", &"b".repeat(MAX_BODY + 1))));
        assert!(!verify_notice(&pinned, ACCOUNT, &notice(&sk, EVERYONE, "title", "bell\u{7}")));
        assert!(verify_notice(&pinned, ACCOUNT, &notice(&sk, EVERYONE, &"t".repeat(MAX_TITLE), &"b".repeat(MAX_BODY))));
    }

    #[test]
    fn the_media_string_is_that_of_the_server() {
        assert_eq!(
            notice_media_string("*", 1790000000000, "Hi", "there", &"ab".repeat(32), 734003, "video/mp4"),
            format!(
                "dialog-operator-notice-media-v1\n*\n1790000000000\n3639efcd08abb273b1619e82e78c29a7df02c1051b1820e99fc395dcaa3326b8\ne244f187f696561d5fd7e00f618e7ba641dc52e3c137380f6fa23a854b773aac\n{}\n734003\nvideo/mp4",
                "ab".repeat(32)
            )
        );
    }

    #[test]
    fn media_verifies_only_for_its_notice_and_file() {
        let (sk, pk) = signer();
        let pinned = [pk];
        let plain = notice(&sk, EVERYONE, "New", "Look.");
        let good = with_media(&sk, &plain, b"the video", MEDIA_MIME);
        assert!(verified_media(&pinned, &good).is_some());
        assert!(verified_media(&pinned, &plain).is_none(), "no media");
        let media = good.media.clone().unwrap();
        let altered = |m: MediaDto| NoticeDto { media: Some(m), ..good.clone() };
        for bad in [
            // Another file, size or signature; the notice's own signature.
            altered(MediaDto { sha256: hex::encode(sha256(b"another")), ..media.clone() }),
            altered(MediaDto { size: media.size + 1, ..media.clone() }),
            altered(MediaDto { signature: media.signature[..20].into(), ..media.clone() }),
            altered(MediaDto { signature: good.signature.clone(), ..media.clone() }),
            // The media of another notice.
            NoticeDto { media: Some(media.clone()), ..notice(&sk, EVERYONE, "New", "Look here.") },
            // By a key that is not pinned.
            with_media(&SigningKey::from_bytes(&[8u8; 32]), &plain, b"the video", MEDIA_MIME),
            // Signed, but not something this app shows.
            with_media(&sk, &plain, b"the video", "image/svg+xml"),
            with_media(&sk, &plain, b"", MEDIA_MIME),
        ] {
            assert!(verified_media(&pinned, &bad).is_none(), "{:?}", bad.media);
            // The text stands on its own signature.
            assert!(verify_notice(&pinned, ACCOUNT, &bad));
        }
    }

    #[test]
    fn a_file_must_be_the_signed_one() {
        let key = [7u8; 32];
        let hash = hex::encode(sha256(b"the video"));
        let receive = |pieces: &[&[u8]], size: u64| -> Result<bool> {
            let mut i = Incoming::new(&key, size, Vec::new())?;
            for p in pieces {
                i.write(p)?;
            }
            i.finish(&hash)
        };
        assert!(receive(&[b"the ", b"", b"video"], 9).unwrap());
        assert!(!receive(&[b"the vide0"], 9).unwrap());
        assert!(receive(&[b"the video"], 8).is_err(), "longer than signed");
        assert!(receive(&[b"the vide"], 9).is_err(), "shorter than signed");
    }

    #[test]
    fn malformed_operator_keys_are_ignored() {
        let (_, pk) = signer();
        let keys = vec![b64(pk), b64(pk), b64([1u8; 31]), "nope".into(), String::new()];
        assert_eq!(parse_keys(&keys), vec![pk]);
    }
}
