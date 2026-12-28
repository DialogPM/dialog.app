//! Local backups: the account's history written to a folder the user chose, on request or on
//! a schedule, and restored on a new install after signing in.
//!
//! A backup holds what the server vault holds (settings, contacts, groups, chats, messages)
//! and, if the user wants, the media this device has, all encrypted with the account's backup
//! key (format: backup_format.rs). It never holds a protocol session, a prekey or any key of
//! this device: a restored device keeps its own fresh sessions, the way a newly linked device
//! does. Disappearing and view-once messages are never written, and nothing is written while
//! temporary mode is on. Restoring reads the whole file once to check it before it applies
//! anything, so a damaged or altered file changes nothing.
//!
//! The folder keeps the last `keep` backups of this account (older ones are deleted), except
//! that a backup of an account that lost its history does not push out the ones that still have
//! it ([`outdated`]). The file names carry a tag of the account (from its backup key, so it says nothing to others)
//! so that two accounts sharing a folder never delete each other's backups. With the user's
//! consent, the emergency password deletes them too (`purge_for_guard`, engine/sensitive.rs),
//! and so does the destruction of the account's profile (crate::profiles).
//!
//! That deletion must work without the account's key (the account may be locked, or its
//! profile destroyed without ever being opened), while the settings live in its encrypted
//! database. So, only while the user has that option on, the account's data directory holds a
//! small file in the clear ([`PURGE_FILE`]): the folder, the tag of the file names and, on
//! Android, the address of the folder the user picked. It tells whoever reads the disk that
//! this account makes backups and where they are (the files themselves already sit in that
//! folder under the same tag); nothing else, and nothing at all with the option off.
//!
//! On Android the folder is the app's own; the app copies each new backup to the folder the
//! user picked through the system (mobile/lib/services/backup_folder.dart), and deletes them
//! there when the core says so (the `local_backup_purge` event, mobile/lib/services/
//! backup_purge.dart): the core cannot reach that folder itself.

use std::cell::Cell;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::vault::RestoredRecord;
use super::Inner;
use crate::backup_format::{self as fmt, End, MediaStart, Summary};
use crate::error::{CoreError, Result};
use crate::media_crypto;
use crate::util::now_ms;

const SETTINGS_KEY: &str = "local_backup";
const PREFIX: &str = "dialog-backup-";
pub const EXTENSION: &str = "dlgbackup";
const DAY_MS: i64 = 86_400_000;
/// After a failed automatic backup, the next try waits this long.
const RETRY_MS: i64 = 3_600_000;
/// Records (or media chunks) between two progress events, and between two pauses that let
/// the engine handle messages meanwhile.
const STEP: u64 = 200;
/// Largest media file a backup holds.
const MAX_MEDIA: u64 = 4 * 1024 * 1024 * 1024;

/// What the guard reads without the account's key (see the module documentation), in the
/// account's data directory. There only while "the emergency password deletes the backups"
/// is on.
pub const PURGE_FILE: &str = "backup.purge";
/// Event for the app: backups it must delete itself ([`PlatformPurge`]).
pub const PURGE_EVENT: &str = "local_backup_purge";

/// State of this run of the engine (not stored).
#[derive(Default)]
pub struct Runtime {
    running: Cell<bool>,
    last_attempt: Cell<i64>,
    /// How many times the backups were purged in this run: a backup being written when that
    /// happens stops and leaves nothing ([`Inner::purge_backups_for_guard`]).
    purges: Cell<u64>,
}

/// Held while a backup or a restore runs. Whatever ends it (the end, an error, the engine
/// stopping midway), the next one can start.
struct Running<'a>(&'a Runtime);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.running.set(false);
    }
}

/// A file being written under a temporary name: removed when dropped, unless it was moved
/// into place. So an error, a purge or the engine stopping midway leaves no half file.
struct PartFile {
    path: PathBuf,
    keep: bool,
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if !self.keep {
            let _ = crate::platform::fs::remove_file(&self.path);
        }
    }
}

/// Accounts with fewer messages than this in every backup rotate as they always did.
const HISTORY_MIN: u64 = 50;
/// A backup is shrunken when an older one has more than this many times its messages.
const SHRUNKEN: u64 = 4;
/// After this long, a history that stayed small is what the account has.
const ACCEPT_MS: i64 = 30 * DAY_MS;

/// A backup in the folder, for the choice of which ones go.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Kept {
    created_at: i64,
    /// None: the file could not be read.
    messages: Option<u64>,
}

/// Which backups of `files` (oldest first) are deleted so that `keep` stay: their places.
///
/// Normally all but the last `keep`. But after a reinstall, a wiped profile or a loss of data
/// the account has next to nothing, and its backups would soon have replaced the only ones that
/// hold the history. So a backup is *shrunken* when an older one in the folder has at least
/// [`HISTORY_MIN`] messages and more than [`SHRUNKEN`] times its own, and while the newest
/// backups are shrunken:
///
/// - the last `keep` of the others stay, however many shrunken ones follow;
/// - of the shrunken ones stay the last `keep`, and the first, which says since when.
///
/// So never more than `2 * keep + 1` files. It ends in one of two ways: the history is back
/// (restored, or grown again) and a backup is not shrunken any more, or it stayed small for
/// [`ACCEPT_MS`] and is taken for what the user wants (they deleted it, and old backups must
/// not keep it for ever). Then the last `keep` stay, the shrunken ones leaving first when the
/// history is back.
///
/// Backups made by hand follow the same rule: one is always written and kept, and it does not
/// push out the history either. A file that cannot be read may be the one that matters: while
/// there is one, nothing goes until there are more than `2 * keep + 1`.
fn outdated(files: &[Kept], keep: usize) -> Vec<usize> {
    let keep = keep.max(1);
    let all_but_last = |v: &[usize], n: usize| v[..v.len().saturating_sub(n)].to_vec();
    let every: Vec<usize> = (0..files.len()).collect();
    if files.iter().any(|f| f.messages.is_none()) {
        return all_but_last(&every, 2 * keep + 1);
    }
    let mut most = 0;
    let shrunken: Vec<bool> = files
        .iter()
        .map(|f| {
            let n = f.messages.unwrap_or(0);
            let lost = most >= HISTORY_MIN && n.saturating_mul(SHRUNKEN) < most;
            most = most.max(n);
            lost
        })
        .collect();
    // The first file is never shrunken, so there is a last one that is not.
    let Some(last) = shrunken.iter().rposition(|s| !s) else { return Vec::new() };
    let since = &every[last + 1..];
    if let (Some(first), Some(newest)) = (since.first(), since.last()) {
        if files[*newest].created_at.saturating_sub(files[*first].created_at) >= ACCEPT_MS {
            return all_but_last(&every, keep);
        }
    }
    let (small, full): (Vec<usize>, Vec<usize>) = every[..=last].iter().partition(|i| shrunken[**i]);
    let order: Vec<usize> = small.into_iter().chain(full).collect();
    let mut gone = all_but_last(&order, keep);
    gone.extend(all_but_last(since, keep).into_iter().skip(1));
    gone
}

/// The content of [`PURGE_FILE`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct PurgeRecord {
    #[serde(default)]
    folder: Option<String>,
    tag: String,
    #[serde(default)]
    platform_folder: Option<String>,
}

/// Backups the core cannot reach (Android: the folder picked through the system): the app
/// deletes every file there whose name starts with `prefix`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PlatformPurge {
    pub platform_folder: String,
    pub prefix: String,
}

fn is_tag(tag: &str) -> bool {
    tag.len() == 8 && tag.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The files of the account `tag` in `folder`: its backups and, with `parts`, those still
/// being written (or left by a run that was cut short).
fn account_files(folder: &Path, tag: &str, parts: bool) -> Vec<PathBuf> {
    let prefix = format!("{PREFIX}{tag}-");
    let (done, part) = (format!(".{EXTENSION}"), format!(".{EXTENSION}.part"));
    let Ok(entries) = crate::platform::fs::read_dir(folder) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&prefix) && (n.ends_with(&done) || (parts && n.ends_with(&part)))))
        .collect();
    files.sort();
    files
}

/// Deletes the backups named by the [`PURGE_FILE`] of the account in `data_dir`, finished
/// or not, without opening the account. Returns what is left for the app to delete. Nothing
/// happens without that file (the user did not choose it).
pub fn purge_recorded(data_dir: &Path) -> Option<PlatformPurge> {
    let raw = crate::platform::fs::read(data_dir.join(PURGE_FILE)).ok()?;
    let rec: PurgeRecord = serde_json::from_slice(&raw).ok()?;
    // Only ever this app's backup files: the tag is part of the names matched.
    if !is_tag(&rec.tag) {
        return None;
    }
    if let Some(folder) = rec.folder.as_deref().map(Path::new) {
        if folder.is_absolute() && !folder.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
            for f in account_files(folder, &rec.tag, true) {
                if let Err(e) = crate::platform::fs::remove_file(&f) {
                    log::warn!("backup purge: a file could not be deleted: {e}");
                }
            }
        }
    }
    rec.platform_folder.filter(|f| !f.is_empty()).map(|platform_folder| PlatformPurge { platform_folder, prefix: format!("{PREFIX}{}-", rec.tag) })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocalBackupSettings {
    /// Where backups are written; `None`: not chosen yet.
    #[serde(default)]
    pub folder: Option<String>,
    /// "off" | "daily" | "weekly"
    #[serde(default = "off")]
    pub schedule: String,
    /// Backups kept in the folder (older ones are deleted).
    #[serde(default = "default_keep")]
    pub keep: u32,
    #[serde(default = "yes")]
    pub include_media: bool,
    /// The emergency password deletes this account's backups in the folder.
    #[serde(default)]
    pub purge_on_emergency: bool,
    /// Kept for the app, never used here: where the app copies each backup (Android: the
    /// address of the folder the user picked through the system).
    #[serde(default)]
    pub platform_folder: Option<String>,
    #[serde(default)]
    pub last_backup_at: Option<i64>,
    #[serde(default)]
    pub last_file: Option<String>,
    #[serde(default)]
    pub last_size: Option<u64>,
    /// Error code of the last failed backup (cleared by a successful one).
    #[serde(default)]
    pub last_error: Option<String>,
}

fn off() -> String {
    "off".into()
}
fn default_keep() -> u32 {
    2
}
fn yes() -> bool {
    true
}

impl Default for LocalBackupSettings {
    fn default() -> Self {
        Self {
            folder: None,
            schedule: off(),
            keep: default_keep(),
            include_media: true,
            purge_on_emergency: false,
            platform_folder: None,
            last_backup_at: None,
            last_file: None,
            last_size: None,
            last_error: None,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct LocalBackupSettingsPatch {
    /// An empty string forgets the folder.
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub schedule: Option<String>,
    #[serde(default)]
    pub keep: Option<u32>,
    #[serde(default)]
    pub include_media: Option<bool>,
    #[serde(default)]
    pub purge_on_emergency: Option<bool>,
    /// An empty string forgets it.
    #[serde(default)]
    pub platform_folder: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct LocalBackupResult {
    pub path: String,
    pub file_name: String,
    pub size: u64,
    pub created_at: i64,
    pub messages: u64,
    pub media: u64,
}

#[derive(Debug, Deserialize)]
pub struct BackupPathRequest {
    pub path: String,
}

#[derive(Debug, Serialize)]
pub struct BackupInfo {
    pub created_at: i64,
    pub with_media: bool,
}

#[derive(Debug, Serialize, Default, PartialEq)]
pub struct RestoreResult {
    pub records: u64,
    pub messages: u64,
    pub media: u64,
    /// Media in the file that was not restored (its message is gone, or it is past the
    /// retention period, or this device already has it).
    pub media_skipped: u64,
    /// Records of the file that could not be applied (the others were).
    #[serde(default)]
    pub records_failed: u64,
}

fn schedule_ms(schedule: &str) -> Option<i64> {
    match schedule {
        "daily" => Some(DAY_MS),
        "weekly" => Some(7 * DAY_MS),
        _ => None,
    }
}

fn file_time(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms).map(|t| t.format("%Y%m%d-%H%M%S").to_string()).unwrap_or_else(|| ms.to_string())
}

/// A pause that lets the engine handle other work during a long backup or restore.
async fn breathe() {
    crate::platform::rt::sleep(Duration::from_millis(1)).await;
}

/// Plaintext bytes `start..end` of a media file, encrypted at rest or not (older files).
fn read_plain(key: &[u8; 32], f: &mut crate::platform::fs::File, encrypted: bool, start: u64, end: u64) -> Result<Vec<u8>> {
    if encrypted {
        return media_crypto::decrypt_range(key, f, start, end);
    }
    let mut buf = vec![0u8; (end - start) as usize];
    f.seek(SeekFrom::Start(start))?;
    f.read_exact(&mut buf)?;
    Ok(buf)
}

/// Whether a media file attaches to the attachment `(message_id, attachment_id)` a backup
/// names: ids as the core makes them (they become file names).
fn safe_attachment_id(message_id: &str, attachment_id: &str) -> bool {
    crate::sanitize::is_attachment_of(message_id, attachment_id)
}

impl Inner {
    pub fn local_backup_settings(&self) -> Result<LocalBackupSettings> {
        Ok(self.db.borrow().kv_get_json(SETTINGS_KEY)?.unwrap_or_default())
    }

    fn save_backup_settings(&self, s: &LocalBackupSettings) -> Result<()> {
        self.db.borrow().kv_set_json(SETTINGS_KEY, s)?;
        self.sync_purge_record(s);
        self.emit("local_backup_settings", s);
        Ok(())
    }

    /// Keeps [`PURGE_FILE`] in step with the settings: there while the emergency password
    /// deletes the backups, gone otherwise. Never while locked (the settings cannot be read).
    fn sync_purge_record(&self, s: &LocalBackupSettings) {
        if self.locked.get() {
            return;
        }
        let path = self.data_dir.join(PURGE_FILE);
        let wanted = match self.backup_tag() {
            Ok(tag) if s.purge_on_emergency && (s.folder.is_some() || s.platform_folder.is_some()) => {
                Some(PurgeRecord { folder: s.folder.clone(), tag, platform_folder: s.platform_folder.clone() })
            }
            _ => None,
        };
        let stored: Option<PurgeRecord> = crate::platform::fs::read(&path).ok().and_then(|raw| serde_json::from_slice(&raw).ok());
        if wanted == stored {
            return;
        }
        let written = match &wanted {
            Some(rec) => serde_json::to_vec(rec).map_err(std::io::Error::other).and_then(|data| crate::platform::fs::write(&path, data)),
            None if crate::platform::fs::exists(&path) => crate::platform::fs::remove_file(&path),
            None => Ok(()),
        };
        if let Err(e) = written {
            log::warn!("local backup: the purge record could not be updated: {e}");
        }
    }

    pub fn local_backup_set_settings(&self, patch: LocalBackupSettingsPatch) -> Result<LocalBackupSettings> {
        let mut s = self.local_backup_settings()?;
        if let Some(folder) = patch.folder {
            if folder.is_empty() {
                s.folder = None;
            } else {
                let p = Path::new(&folder);
                if !p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
                    return Err(CoreError::invalid("backup_folder_invalid"));
                }
                crate::platform::fs::create_dir_all(p).map_err(|_| CoreError::invalid("backup_folder_invalid"))?;
                // Never inside the app's own data (a reset of it would take the backups along).
                if !crate::platform::fs::is_dir(p) || p.starts_with(&self.data_dir) {
                    return Err(CoreError::invalid("backup_folder_invalid"));
                }
                s.folder = Some(folder);
            }
        }
        if let Some(schedule) = patch.schedule {
            if !matches!(schedule.as_str(), "off" | "daily" | "weekly") {
                return Err(CoreError::invalid("invalid schedule"));
            }
            s.schedule = schedule;
        }
        if let Some(keep) = patch.keep {
            s.keep = keep.clamp(1, 10);
        }
        if let Some(m) = patch.include_media {
            s.include_media = m;
        }
        if let Some(p) = patch.purge_on_emergency {
            s.purge_on_emergency = p;
        }
        if let Some(f) = patch.platform_folder {
            if f.len() > 2048 {
                return Err(CoreError::invalid("backup_folder_invalid"));
            }
            s.platform_folder = (!f.is_empty()).then_some(f);
        }
        self.save_backup_settings(&s)?;
        Ok(s)
    }

    /// Part of every file name of this account's backups: from its backup key, so it is the
    /// same on all its devices and tells nothing about the account.
    fn backup_tag(&self) -> Result<String> {
        let key = self.session()?.keys.backup_key;
        let h = crate::crypto::sha256(&[b"chatapp/local-backup/name".as_slice(), &key].concat());
        Ok(h[..4].iter().map(|b| format!("{b:02x}")).collect())
    }

    /// This account's backups in `folder`, oldest first.
    fn backup_files(&self, folder: &Path) -> Result<Vec<PathBuf>> {
        crate::platform::fs::read_dir(folder)?;
        Ok(account_files(folder, &self.backup_tag()?, false))
    }

    /// What a run that was cut short (the app killed, the device turned off) left behind: this
    /// account's unfinished backups in `folder`, and unfinished restored media. Only called
    /// by the one backup or restore that runs.
    fn sweep_unfinished(&self, folder: Option<&Path>) {
        if let (Some(folder), Ok(tag)) = (folder, self.backup_tag()) {
            for f in account_files(folder, &tag, true).into_iter().filter(|f| f.extension().is_some_and(|e| e == "part")) {
                let _ = crate::platform::fs::remove_file(f);
            }
        }
        for dir in [self.media_dir(), self.temp_media_dir()] {
            let Ok(entries) = crate::platform::fs::read_dir(&dir) else { continue };
            for p in entries.filter_map(|e| e.ok()).map(|e| e.path()) {
                if p.extension().is_some_and(|e| e == "restore-part") {
                    let _ = crate::platform::fs::remove_file(p);
                }
            }
        }
    }

    /// Whether the backups were purged since `since` (the count when a backup started).
    fn purged_since(&self, since: u64) -> Result<()> {
        if self.backup_rt.purges.get() != since {
            return Err(CoreError::invalid("backup_cancelled"));
        }
        Ok(())
    }

    pub async fn local_backup_run(&self) -> Result<LocalBackupResult> {
        if self.temporary_mode() {
            return Err(CoreError::invalid("backup_temporary_mode"));
        }
        let settings = self.local_backup_settings()?;
        let folder = PathBuf::from(settings.folder.clone().ok_or_else(|| CoreError::invalid("backup_no_folder"))?);
        if self.backup_rt.running.replace(true) {
            return Err(CoreError::invalid("backup_running"));
        }
        let running = Running(&self.backup_rt);
        self.backup_rt.last_attempt.set(now_ms());
        self.sweep_unfinished(Some(&folder));
        let result = self.write_backup(&folder, settings.include_media).await;
        drop(running);
        if matches!(&result, Err(e) if e.message == "backup_cancelled") {
            // Stopped by a purge: nothing is recorded of it either.
            return result;
        }
        let mut s = self.local_backup_settings()?;
        match &result {
            Ok(r) => {
                s.last_backup_at = Some(r.created_at);
                s.last_file = Some(r.file_name.clone());
                s.last_size = Some(r.size);
                s.last_error = None;
                // Only after a good backup: never down to none because the new one failed.
                if let Err(e) = self.prune_backups(&folder, s.keep as usize) {
                    log::warn!("local backup: old backups not cleared: {e}");
                }
                self.emit("local_backup_done", r);
            }
            Err(e) => {
                s.last_error = Some(e.message.clone());
                log::warn!("local backup: {e}");
            }
        }
        self.save_backup_settings(&s)?;
        result
    }

    /// Deletes the backups of this account that are not to be kept any more ([`outdated`]).
    fn prune_backups(&self, folder: &Path, keep: usize) -> Result<()> {
        let key = self.session()?.keys.backup_key;
        let files = self.backup_files(folder)?;
        if files.len() <= keep.max(1) {
            return Ok(());
        }
        let kept: Vec<Kept> = files
            .iter()
            .map(|f| match crate::platform::fs::File::open(f).map_err(Into::into).and_then(|f| fmt::read_end(&key, f)) {
                Ok((h, end)) => Kept { created_at: h.created_at, messages: Some(end.messages) },
                Err(_) => Kept { created_at: 0, messages: None },
            })
            .collect();
        for i in outdated(&kept, keep) {
            let _ = crate::platform::fs::remove_file(&files[i]);
        }
        Ok(())
    }

    async fn write_backup(&self, folder: &Path, with_media: bool) -> Result<LocalBackupResult> {
        crate::platform::fs::create_dir_all(folder).map_err(|_| CoreError::invalid("backup_folder_invalid"))?;
        let created_at = now_ms();
        let file_name = format!("{PREFIX}{}-{}.{EXTENSION}", self.backup_tag()?, file_time(created_at));
        let path = folder.join(&file_name);
        let purges = self.backup_rt.purges.get();
        let mut part = PartFile { path: folder.join(format!("{file_name}.part")), keep: false };
        let end = self.write_backup_to(&part.path, created_at, with_media, purges).await?;
        // Nothing awaits between this check and the rename: a purge cannot fall in between.
        self.purged_since(purges)?;
        crate::platform::fs::rename(&part.path, &path)?;
        part.keep = true;
        let size = crate::platform::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Ok(LocalBackupResult { path: path.to_string_lossy().to_string(), file_name, size, created_at, messages: end.messages, media: end.media })
    }

    async fn write_backup_to(&self, part: &Path, created_at: i64, with_media: bool, purges: u64) -> Result<End> {
        let session = self.session()?;
        let file = crate::platform::fs::File::create(part).map_err(|_| CoreError::invalid("backup_folder_invalid"))?;
        let mut w = fmt::Writer::new(&session.keys.backup_key, created_at, BufWriter::with_capacity(1 << 20, file))?;
        w.json(fmt::KIND_SUMMARY, &Summary { account_id: session.account.account_id.clone(), created_at, with_media })?;
        let lids = self.backup_lids()?;
        let ids = self.backup_message_ids()?;
        let total = (lids.len() + ids.len()) as u64;
        let mut end = End::default();
        let progress = |done: u64| self.emit("local_backup_progress", &json!({ "phase": "backup", "done": done, "total": total }));
        for lid in &lids {
            if let Some(rec) = self.backup_record(lid)? {
                w.raw(fmt::KIND_RECORD, &rec)?;
                end.records += 1;
            }
        }
        let media_key = self.media_key()?;
        for (n, id) in ids.iter().enumerate() {
            if (n as u64) % STEP == 0 {
                progress(lids.len() as u64 + n as u64);
                breathe().await;
            }
            // Purged meanwhile: stop, and the unfinished file goes.
            self.purged_since(purges)?;
            // Back to the temporary mode midway: stop, nothing more of the history is written.
            if self.temporary_mode() {
                return Err(CoreError::invalid("backup_temporary_mode"));
            }
            let Some(rec) = self.backup_record(&format!("msg:{id}"))? else { continue };
            w.raw(fmt::KIND_RECORD, &rec)?;
            end.records += 1;
            end.messages += 1;
            if !with_media {
                continue;
            }
            let Some(row) = self.message_row(id)? else { continue };
            if row.deleted || self.message_media_expired(&row) {
                continue;
            }
            // Only attachments the record keeps (those with a server pointer: the restored
            // message has a place for them).
            for a in row.attachments.iter().filter(|a| a.cdn_id.is_some() && !super::retention::is_expired(a)) {
                let Some(path) = a.local_path.as_deref().map(Path::new).filter(|p| self.is_own_media(p) && crate::platform::fs::is_file(p)) else {
                    continue;
                };
                // Read through before the start frame: a file that cannot be read (damaged,
                // cut short) is left out whole, and the backup goes on without it.
                let (mut f, encrypted, size, first) = match self.readable_media(&media_key, path).await {
                    Ok(m) => m,
                    Err(e) => {
                        log::info!("backup: media left out: {e}");
                        continue;
                    }
                };
                self.purged_since(purges)?;
                w.json(fmt::KIND_MEDIA_START, &MediaStart { message_id: id.clone(), attachment_id: a.id.clone(), size })?;
                w.raw(fmt::KIND_MEDIA_CHUNK, &first)?;
                let mut at = first.len() as u64;
                while at < size {
                    let next = (at + fmt::MEDIA_CHUNK as u64).min(size);
                    let chunk = read_plain(&media_key, &mut f, encrypted, at, next)?;
                    w.raw(fmt::KIND_MEDIA_CHUNK, &chunk)?;
                    at = next;
                    breathe().await;
                    self.purged_since(purges)?;
                }
                end.media += 1;
            }
        }
        progress(total);
        #[allow(unused_mut)]
        let mut file = w.finish(&end)?.into_inner().map_err(|e| CoreError::internal(e.to_string()))?;
        file.sync_all()?;
        Ok(end)
    }

    /// Opens a media file for a backup and reads all of it once, so that a file that cannot
    /// be read is found before anything of it is written: the open file, whether it is
    /// encrypted at rest, its plaintext size and its first chunk. The file stays open, so it
    /// is the same one that is read again for the backup.
    async fn readable_media(&self, key: &[u8; 32], path: &Path) -> Result<(crate::platform::fs::File, bool, u64, Vec<u8>)> {
        let mut f = crate::platform::fs::File::open(path)?;
        let mut head = [0u8; media_crypto::HEADER_LEN];
        let mut got = 0;
        while got < head.len() {
            match f.read(&mut head[got..])? {
                0 => break,
                n => got += n,
            }
        }
        let encrypted = media_crypto::is_encrypted(&head[..got]);
        let size = if encrypted { media_crypto::plain_len(&head)? } else { f.metadata()?.len() };
        if size > MAX_MEDIA {
            return Err(CoreError::invalid("media too large for a backup"));
        }
        let first = read_plain(key, &mut f, encrypted, 0, size.min(fmt::MEDIA_CHUNK as u64))?;
        let mut at = first.len() as u64;
        while at < size {
            let next = (at + fmt::MEDIA_CHUNK as u64).min(size);
            read_plain(key, &mut f, encrypted, at, next)?;
            at = next;
            breathe().await;
        }
        Ok((f, encrypted, size, first))
    }

    /// When a backup was made (from the file's header: no key needed) and whether it opens
    /// with this account's key.
    pub fn local_backup_inspect(&self, path: &str) -> Result<BackupInfo> {
        let key = self.session()?.keys.backup_key;
        let file = crate::platform::fs::File::open(path).map_err(|_| CoreError::invalid("not_a_backup"))?;
        let mut r = fmt::Reader::new(&key, BufReader::new(file))?;
        let summary = match r.next()? {
            Some(f) if f.kind == fmt::KIND_SUMMARY => serde_json::from_slice::<Summary>(&f.body).map_err(|_| CoreError::invalid("backup_corrupt"))?,
            _ => return Err(CoreError::invalid("backup_corrupt")),
        };
        if summary.account_id != self.me()? {
            return Err(CoreError::invalid("backup_wrong_account"));
        }
        Ok(BackupInfo { created_at: summary.created_at, with_media: summary.with_media })
    }

    /// Reads the whole file and checks it: every frame opens, in order, up to the end frame,
    /// and the counts agree. Returns the end frame.
    async fn verify_backup(&self, path: &str) -> Result<End> {
        let key = self.session()?.keys.backup_key;
        let me = self.me()?;
        let file = crate::platform::fs::File::open(path).map_err(|_| CoreError::invalid("not_a_backup"))?;
        let total = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mut r = fmt::Reader::new(&key, BufReader::with_capacity(1 << 20, file))?;
        let mut seen = End::default();
        let mut media_left: Option<u64> = None;
        let mut first = true;
        let mut frames = 0u64;
        // Bytes read so far (a frame: its length, its body, kind byte and tag).
        let mut read = fmt::HEADER_LEN as u64;
        loop {
            let Some(f) = r.next()? else { return Err(CoreError::invalid("backup_corrupt")) };
            frames += 1;
            read += f.body.len() as u64 + 4 + 1 + 16;
            if frames % STEP == 0 {
                self.emit("local_backup_progress", &json!({ "phase": "verify", "done": read.min(total), "total": total }));
                breathe().await;
            }
            if first {
                let s: Summary = serde_json::from_slice(&f.body).map_err(|_| CoreError::invalid("backup_corrupt"))?;
                if f.kind != fmt::KIND_SUMMARY || s.account_id != me {
                    return Err(CoreError::invalid("backup_wrong_account"));
                }
                first = false;
                continue;
            }
            if f.kind != fmt::KIND_MEDIA_CHUNK && media_left.is_some_and(|l| l > 0) {
                return Err(CoreError::invalid("backup_corrupt"));
            }
            match f.kind {
                fmt::KIND_RECORD => seen.records += 1,
                fmt::KIND_MEDIA_START => {
                    let m: MediaStart = serde_json::from_slice(&f.body).map_err(|_| CoreError::invalid("backup_corrupt"))?;
                    media_left = Some(m.size);
                    seen.media += 1;
                    // An empty file has one empty chunk.
                    if m.size == 0 {
                        media_left = Some(u64::MAX);
                    }
                }
                fmt::KIND_MEDIA_CHUNK => {
                    let left = media_left.ok_or_else(|| CoreError::invalid("backup_corrupt"))?;
                    if left == u64::MAX && f.body.is_empty() {
                        media_left = Some(0);
                    } else if (f.body.len() as u64) > left || f.body.is_empty() {
                        return Err(CoreError::invalid("backup_corrupt"));
                    } else {
                        media_left = Some(left - f.body.len() as u64);
                    }
                }
                fmt::KIND_END => {
                    let end: End = serde_json::from_slice(&f.body).map_err(|_| CoreError::invalid("backup_corrupt"))?;
                    if end.records != seen.records || end.media != seen.media {
                        return Err(CoreError::invalid("backup_corrupt"));
                    }
                    return Ok(end);
                }
                // Kinds of later versions: skipped.
                _ => {}
            }
        }
    }

    pub async fn local_backup_restore(&self, path: &str) -> Result<RestoreResult> {
        if self.temporary_mode() {
            return Err(CoreError::invalid("backup_temporary_mode"));
        }
        if self.backup_rt.running.replace(true) {
            return Err(CoreError::invalid("backup_running"));
        }
        let _running = Running(&self.backup_rt);
        self.sweep_unfinished(None);
        let end = self.verify_backup(path).await?;
        self.apply_backup(path, &end).await
    }

    async fn apply_backup(&self, path: &str, end: &End) -> Result<RestoreResult> {
        let key = self.session()?.keys.backup_key;
        let media_key = self.media_key()?;
        let file = crate::platform::fs::File::open(path).map_err(|_| CoreError::invalid("not_a_backup"))?;
        let mut r = fmt::Reader::new(&key, BufReader::with_capacity(1 << 20, file))?;
        let mut out = RestoreResult::default();
        let total = end.records + end.media;
        // The chats this device had before the restore: their settings are not the backup's
        // to change (engine/vault.rs `restore_backup_record`).
        let existing = self.conversation_lids()?;
        // The media file being written: (message id, attachment id, path, its .part, writer).
        type Target = (String, String, PathBuf, PartFile, media_crypto::Encryptor<BufWriter<crate::platform::fs::File>>);
        let mut current: Option<Target> = None;
        let mut skipping = false;
        let mut done = 0u64;
        while let Some(f) = r.next()? {
            if f.kind != fmt::KIND_MEDIA_CHUNK {
                if let Some((mid, aid, dest, part, enc)) = current.take() {
                    self.finish_restored_media(&mid, &aid, &dest, part, enc, &mut out)?;
                }
                skipping = false;
            }
            match f.kind {
                fmt::KIND_RECORD => {
                    done += 1;
                    // One record that cannot be applied does not stop the others.
                    match self.restore_backup_record(&f.body, &existing).await {
                        Ok(RestoredRecord::Message) => {
                            out.messages += 1;
                            out.records += 1;
                        }
                        Ok(RestoredRecord::Other) => out.records += 1,
                        Ok(RestoredRecord::Skipped) => {}
                        Err(e) => {
                            log::warn!("restore: a record could not be applied: {e}");
                            out.records_failed += 1;
                        }
                    }
                }
                fmt::KIND_MEDIA_START => {
                    done += 1;
                    let m: MediaStart = serde_json::from_slice(&f.body).map_err(|_| CoreError::invalid("backup_corrupt"))?;
                    match self.restored_media_target(&m)? {
                        Some((dest, part)) => {
                            let part = PartFile { path: part, keep: false };
                            let file = crate::platform::fs::File::create(&part.path)?;
                            let enc = media_crypto::Encryptor::new(&media_key, m.size, BufWriter::with_capacity(1 << 20, file))?;
                            current = Some((m.message_id, m.attachment_id, dest, part, enc));
                        }
                        None => {
                            out.media_skipped += 1;
                            skipping = true;
                        }
                    }
                }
                fmt::KIND_MEDIA_CHUNK => {
                    if skipping {
                        continue;
                    }
                    if let Some((_, _, _, _, enc)) = current.as_mut() {
                        enc.write(&f.body)?;
                    }
                }
                _ => {}
            }
            if done % STEP == 0 {
                self.emit("local_backup_progress", &json!({ "phase": "restore", "done": done, "total": total }));
                breathe().await;
            }
        }
        if let Some((mid, aid, dest, part, enc)) = current.take() {
            self.finish_restored_media(&mid, &aid, &dest, part, enc, &mut out)?;
        }
        self.emit("local_backup_progress", &json!({ "phase": "restore", "done": total, "total": total }));
        Ok(out)
    }

    /// Where a media file of the backup goes, `None` when it is not wanted: its message or
    /// attachment is not here, this device has the file already, or it is past the retention.
    fn restored_media_target(&self, m: &MediaStart) -> Result<Option<(PathBuf, PathBuf)>> {
        if !safe_attachment_id(&m.message_id, &m.attachment_id) || m.size > MAX_MEDIA {
            return Ok(None);
        }
        let Some(row) = self.message_row(&m.message_id)? else { return Ok(None) };
        if row.deleted || row.view_once != 0 || self.message_media_expired(&row) {
            return Ok(None);
        }
        let Some(a) = row.attachments.iter().find(|a| a.id == m.attachment_id) else { return Ok(None) };
        // The size is the one recorded when the backup was made (`m.size`, checked against
        // the bytes that follow by `verify_backup`), not the one the sender claimed.
        if super::retention::is_expired(a) {
            return Ok(None);
        }
        if a.download_state == "done" && a.local_path.as_deref().is_some_and(crate::platform::fs::exists) {
            return Ok(None);
        }
        let ext = super::attachments::safe_extension(&a.file_name, &a.mime);
        let dest = self.attachment_dir().join(format!("{}.{ext}", m.attachment_id));
        let part = dest.with_extension("restore-part");
        Ok(Some((dest, part)))
    }

    fn finish_restored_media(
        &self,
        message_id: &str,
        attachment_id: &str,
        dest: &Path,
        mut part: PartFile,
        enc: media_crypto::Encryptor<BufWriter<crate::platform::fs::File>>,
        out: &mut RestoreResult,
    ) -> Result<()> {
        let written = enc.finish().and_then(|w| w.into_inner().map_err(|e| CoreError::internal(e.to_string())).map(|_| ()));
        if let Err(e) = written.and_then(|_| crate::platform::fs::rename(&part.path, dest).map_err(Into::into)) {
            log::info!("restore: media not written: {e}");
            out.media_skipped += 1;
            return Ok(());
        }
        part.keep = true;
        self.set_attachment_state(message_id, attachment_id, "done", Some(dest.to_string_lossy().to_string()))?;
        out.media += 1;
        Ok(())
    }

    /// The emergency password (crate::profiles): this account's backups go too when the user
    /// chose so, finished or not, and a backup being written stops and leaves nothing. Works
    /// while the account is locked too (from [`PURGE_FILE`]). What the core cannot reach
    /// (Android: the folder picked through the system) is left to the app, told by an event.
    pub(super) fn purge_backups_for_guard(&self) {
        // First, and whatever the settings say: the writer checks it before it finishes.
        self.backup_rt.purges.set(self.backup_rt.purges.get().wrapping_add(1));
        if !self.locked.get() {
            // Settings saved before the record existed, or a record that was lost.
            if let Ok(s) = self.local_backup_settings() {
                self.sync_purge_record(&s);
            }
        }
        if let Some(p) = purge_recorded(&self.data_dir) {
            self.emit(PURGE_EVENT, &p);
        }
    }

    /// Makes the scheduled backups (checked every half hour and soon after the start).
    pub(super) async fn local_backup_loop(self: Rc<Self>) {
        // What the guard reads is brought in step with the settings at every start.
        if self.session().is_ok() {
            if let Ok(s) = self.local_backup_settings() {
                self.sync_purge_record(&s);
            }
        }
        self.local_backup_schedule().await
    }

    async fn local_backup_schedule(self: Rc<Self>) {
        crate::platform::rt::sleep(Duration::from_secs(120)).await;
        loop {
            if let Ok(s) = self.local_backup_settings() {
                let now = now_ms();
                let due = schedule_ms(&s.schedule).is_some_and(|every| s.last_backup_at.is_none_or(|t| now - t >= every || t > now));
                let retry_ok = now - self.backup_rt.last_attempt.get() >= RETRY_MS;
                if due && retry_ok && s.folder.is_some() && !self.temporary_mode() && !self.locked.get() {
                    let _ = self.local_backup_run().await;
                }
            }
            crate::platform::rt::sleep(Duration::from_secs(1800)).await;
        }
    }
}

/// What the tests of backups, of the guard and of the vault share: a core in a folder, with an
/// account that needs no server (enough for everything that only needs the account's keys).
#[cfg(test)]
pub(crate) mod test_support {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use serde_json::Value;

    use super::{PurgeRecord, PURGE_FILE};
    use crate::engine::messages::NewMessage;
    use crate::engine::{Core, CoreConfig, EventSink, Inner};
    use crate::error::Result;
    use crate::model::{AccountInfo, StoredAttachment};

    pub const ME: &str = "0a000000-0000-4000-8000-000000000001";

    /// Keeps the events of a core, for a test to read.
    #[derive(Default)]
    pub struct Events(pub Mutex<Vec<(String, Value)>>);

    impl EventSink for Events {
        fn emit(&self, event: &str, payload: Value) {
            self.0.lock().unwrap().push((event.to_string(), payload));
        }
    }

    impl Events {
        pub fn named(&self, name: &str) -> Vec<Value> {
            self.0.lock().unwrap().iter().filter(|(n, _)| n == name).map(|(_, v)| v.clone()).collect()
        }
    }

    pub fn core(data_dir: &Path) -> (Core, Arc<Events>) {
        std::fs::create_dir_all(data_dir).unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: data_dir.to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: events.clone(),
        })
        .unwrap();
        (core, events)
    }

    /// Signs the core in as [`ME`] without a server (nothing is ever sent: no connection starts).
    pub fn sign_in(i: &Inner) -> Result<()> {
        {
            let db = i.db.borrow();
            let account = AccountInfo { account_id: ME.into(), number: "1234567812345678".into(), device_id: 1, server_url: "http://127.0.0.1:9".into() };
            db.kv_set_json("account", &account)?;
            db.kv_set_json("token", &"t")?;
            db.kv_set("account_secret", &[9u8; 32])?;
            db.kv_set_json("registration_id", &7u32)?;
        }
        i.load_session()
    }

    pub fn uuid(n: u32) -> String {
        format!("{n:08x}-1111-4222-8333-944455556666")
    }

    /// A contact and the direct chat with them (`conv`).
    pub fn add_chat(i: &Inner, peer: &str, conv: &str) -> Result<()> {
        let db = i.db.borrow();
        db.conn.execute("INSERT INTO contacts (account_id, number, updated_at) VALUES (?1, '1234567812345678', 0)", [peer])?;
        db.conn.execute(
            "INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES (?1, 'direct', ?2, 0, 0, 1)",
            [conv, peer],
        )?;
        Ok(())
    }

    pub fn message(id: &str, conv: &str, sender: &str, body: &str, attachments: Vec<StoredAttachment>) -> NewMessage {
        NewMessage {
            id: id.into(),
            conversation_id: conv.into(),
            sender_account_id: sender.into(),
            sender_device: 1,
            outgoing: false,
            body: Some(body.into()),
            attachments,
            location: None,
            contacts: vec![],
            mentions: vec![],
            reply_to_id: None,
            forwarded: false,
            status: "received".into(),
            sent_at: crate::util::now_ms(),
            received_at: crate::util::now_ms(),
            expires_in: 0,
            expires_at: None,
            system: None,
            assistant: None,
            wants_human: false,
            assistant_meta: None,
            session_id: None,
        }
    }

    /// The record an account with "the emergency password deletes the backups" keeps in its
    /// directory, as the core writes it.
    pub fn write_purge_record(data_dir: &Path, folder: Option<&Path>, tag: &str, platform_folder: Option<&str>) {
        let rec = PurgeRecord { folder: folder.map(|f| f.to_string_lossy().to_string()), tag: tag.into(), platform_folder: platform_folder.map(Into::into) };
        std::fs::write(data_dir.join(PURGE_FILE), serde_json::to_vec(&rec).unwrap()).unwrap();
    }

    /// The names in a folder, sorted.
    pub fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        v.sort();
        v
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::model::StoredAttachment;

    const OTHER: &str = "dialog-backup-ffffffff-20200101-000000.dlgbackup";

    fn patch(v: serde_json::Value) -> LocalBackupSettingsPatch {
        serde_json::from_value(v).unwrap()
    }

    /// An account with one chat of `messages` messages, backing up to `folder`.
    fn account(i: &Inner, folder: &Path, messages: u32) -> Result<String> {
        sign_in(i)?;
        add_chat(i, &uuid(1), "a")?;
        for n in 0..messages {
            i.insert_message(message(&uuid(1000 + n), "a", &uuid(1), &format!("message {n}"), vec![]))?;
        }
        i.local_backup_set_settings(patch(json!({ "folder": folder.to_string_lossy(), "purge_on_emergency": true })))?;
        i.backup_tag()
    }

    fn old_files(folder: &Path, tag: &str) -> (String, String) {
        let done = format!("{PREFIX}{tag}-20200101-000000.{EXTENSION}");
        let part = format!("{PREFIX}{tag}-20200102-000000.{EXTENSION}.part");
        for name in [done.as_str(), part.as_str(), OTHER] {
            std::fs::write(folder.join(name), b"x").unwrap();
        }
        (done, part)
    }

    /// The emergency password: the account's backups go, those cut short too (never those of
    /// another account in the same folder); a backup being written at that moment stops,
    /// leaves nothing and records nothing; what only the app can reach is named in an event.
    #[tokio::test]
    async fn a_purge_deletes_backups_and_parts_and_stops_a_running_backup() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("out");
        std::fs::create_dir_all(&folder).unwrap();
        let (core, events) = core(&dir.path().join("data"));
        let f = folder.clone();
        core.run(move |i| async move {
            let tag = account(&i, &f, 450)?;
            old_files(&f, &tag);
            assert_eq!(i.purge_for_guard(false)?, 0);
            assert_eq!(names(&f), [OTHER], "the finished and the unfinished one are gone");

            // A backup is being written (it pauses to let the engine work): the purge runs.
            old_files(&f, &tag);
            let (run, purged) = tokio::join!(i.local_backup_run(), async { i.purge_for_guard(false) });
            purged?;
            assert_eq!(run.unwrap_err().message, "backup_cancelled");
            assert_eq!(names(&f), [OTHER], "nothing of the backup that was being written");
            let s = i.local_backup_settings()?;
            assert_eq!((s.last_error, s.last_file), (None, None), "and no trace of it in the settings");
            assert!(!i.backup_rt.running.get());

            // Afterwards backups work as before.
            let r = i.local_backup_run().await?;
            assert_eq!(names(&f), [r.file_name.clone(), OTHER.to_string()]);
            assert_eq!(r.messages, 450);
            Ok(())
        })
        .await
        .unwrap();
        assert!(events.named(PURGE_EVENT).is_empty(), "nothing for the app without a folder of its own");
        core.shutdown().await;
    }

    /// What the guard reads without the account's key: there only while the option is on,
    /// names nothing but the folders and the tag, and is enough to delete the backups while
    /// the account is locked. Android's own folder is left to the app.
    #[tokio::test]
    async fn the_purge_record_follows_the_option_and_needs_no_key() {
        let dir = tempfile::tempdir().unwrap();
        let (folder, data) = (dir.path().join("out"), dir.path().join("data"));
        std::fs::create_dir_all(&folder).unwrap();
        let (core, events) = core(&data);
        let (f, d) = (folder.clone(), data.clone());
        core.run(move |i| async move {
            let tag = account(&i, &f, 1)?;
            let record = d.join(PURGE_FILE);
            let raw = std::fs::read_to_string(&record).unwrap();
            assert!(raw.contains(&tag) && raw.contains("out"), "{raw}");
            assert!(!raw.contains(ME) && !raw.contains("1234567812345678"), "nothing of the account: {raw}");
            // Off: no record, and nothing is deleted for the guard.
            i.local_backup_set_settings(patch(json!({ "purge_on_emergency": false })))?;
            assert!(!record.exists());
            let (done, part) = old_files(&f, &tag);
            i.purge_for_guard(false)?;
            assert!(purge_recorded(&d).is_none());
            assert_eq!(names(&f), [done, part, OTHER.to_string()]);

            // On, with a folder only the app reaches. Locked: the settings cannot be read (the
            // database is closed), the record still says what goes.
            i.local_backup_set_settings(patch(json!({ "purge_on_emergency": true, "platform_folder": "content://tree/1" })))?;
            i.locked.set(true);
            i.purge_for_guard(false)?;
            i.locked.set(false);
            assert_eq!(names(&f), [OTHER]);
            assert!(record.exists(), "kept: later backups are covered too");
            Ok(())
        })
        .await
        .unwrap();
        let asked = events.named(PURGE_EVENT);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0]["platform_folder"], "content://tree/1");
        assert!(asked[0]["prefix"].as_str().unwrap().starts_with(PREFIX) && asked[0]["prefix"].as_str().unwrap().len() == PREFIX.len() + 9);
        // A record that was tampered with never reaches other files.
        write_purge_record(&data, Some(&folder), "../../x", None);
        assert!(purge_recorded(&data).is_none());
        write_purge_record(&data, Some(&folder), "ffffffff", None);
        std::fs::write(folder.join("notes.txt"), b"x").unwrap();
        assert!(purge_recorded(&data).is_none());
        assert_eq!(names(&folder), ["notes.txt"]);
        core.shutdown().await;
    }

    /// A backup cut short (here: its task is dropped, as when the engine stops) leaves no
    /// half file and does not block the next one, which also clears what an earlier run
    /// that was killed left behind.
    #[tokio::test]
    async fn an_interrupted_backup_leaves_nothing_and_the_next_one_runs() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("out");
        std::fs::create_dir_all(&folder).unwrap();
        let (core, _) = core(&dir.path().join("data"));
        let f = folder.clone();
        core.run(move |i| async move {
            let tag = account(&i, &f, 450)?;
            tokio::select! {
                biased;
                r = i.local_backup_run() => panic!("the backup should still be running: {:?}", r.map(|r| r.file_name)),
                _ = tokio::task::yield_now() => {}
            }
            assert!(names(&f).is_empty(), "the unfinished file went with the task: {:?}", names(&f));
            assert!(!i.backup_rt.running.get(), "and the next backup can start");

            // Left by a run that was killed: an unfinished backup, an unfinished restored file.
            let (_, part) = old_files(&f, &tag);
            let restored = i.media_dir().join("x.restore-part");
            std::fs::write(&restored, b"x").unwrap();
            let r = i.local_backup_run().await?;
            assert!(!names(&f).contains(&part) && names(&f).contains(&r.file_name), "{:?}", names(&f));
            assert!(names(&f).contains(&OTHER.to_string()), "another account's files are not ours to clear");
            assert!(!restored.exists());
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// The places that stay, for backups made a day apart.
    fn stay(messages: &[u64], keep: usize) -> Vec<usize> {
        let files: Vec<Kept> = messages.iter().enumerate().map(|(d, n)| Kept { created_at: d as i64 * DAY_MS, messages: Some(*n) }).collect();
        let gone = outdated(&files, keep);
        (0..files.len()).filter(|i| !gone.contains(i)).collect()
    }

    /// The message counts in the folder after a backup a day, each run clearing what it should.
    fn after_runs(runs: impl IntoIterator<Item = u64>, keep: usize) -> Vec<u64> {
        let mut files: Vec<Kept> = Vec::new();
        for (day, n) in runs.into_iter().enumerate() {
            files.push(Kept { created_at: day as i64 * DAY_MS, messages: Some(n) });
            let gone = outdated(&files, keep);
            files = files.iter().enumerate().filter(|(i, _)| !gone.contains(i)).map(|(_, f)| *f).collect();
            assert!(files.len() <= 2 * keep + 1, "{files:?}");
            assert_eq!(files.last().unwrap().messages, Some(n), "the backup just made always stays");
        }
        files.iter().map(|f| f.messages.unwrap()).collect()
    }

    #[test]
    fn backups_rotate_as_before_while_the_history_is_there() {
        assert_eq!(stay(&[100, 110, 120, 130], 2), [2, 3]);
        assert_eq!(stay(&[100, 110], 5), [0, 1]);
        assert_eq!(stay(&[100, 110], 0), [1], "never none");
        // Growing fast, and losing part of it.
        assert_eq!(stay(&[1, 60, 5000, 90_000], 1), [3]);
        assert_eq!(stay(&[1000, 900, 500, 300], 2), [2, 3]);
        // A small account, whatever happens to it.
        assert_eq!(stay(&[49, 0, 3, 0], 2), [2, 3]);
        assert_eq!(after_runs([0; 40], 2), [0, 0]);
    }

    #[test]
    fn a_shrunken_backup_does_not_push_out_the_history() {
        assert_eq!(stay(&[1000, 1010, 3], 2), [0, 1, 2]);
        assert_eq!(stay(&[1000, 1010, 3], 1), [1, 2]);
        // Day after day: the history stays, and the number of files has a limit.
        assert_eq!(after_runs([1000, 1010, 1, 2, 3, 4, 5, 6, 7, 8], 2), [1000, 1010, 1, 7, 8]);
        assert_eq!(after_runs([1000, 1010, 1, 2, 3, 4, 5, 6, 7, 8], 1), [1010, 1, 8]);
        // Restored: the small ones leave first, then it goes on as before.
        assert_eq!(after_runs([1000, 1010, 1, 2, 3, 1020], 2), [1010, 1020]);
        assert_eq!(after_runs([1000, 1, 2, 1020], 3), [1000, 2, 1020]);
        assert_eq!(after_runs([1000, 1010, 1, 2, 3, 1020, 1030], 2), [1020, 1030]);
    }

    #[test]
    fn a_history_that_stays_small_is_accepted_in_the_end() {
        let runs = |days: u64| [1000, 1010].into_iter().chain(1..=days);
        assert_eq!(after_runs(runs(30), 2), [1000, 1010, 1, 29, 30]);
        assert_eq!(after_runs(runs(31), 2), [30, 31]);
        assert_eq!(after_runs(runs(90), 2), [89, 90]);
    }

    #[test]
    fn a_backup_that_cannot_be_read_is_not_taken_for_an_empty_one() {
        let f = |messages| Kept { created_at: 0, messages };
        assert!(outdated(&[f(None), f(Some(1)), f(Some(2))], 1).is_empty());
        assert_eq!(outdated(&[f(None), f(Some(1)), f(Some(2)), f(Some(3))], 1), [0]);
    }

    /// The whole way: the counts are read from the files, scheduled or by hand.
    #[tokio::test]
    async fn after_a_loss_of_data_the_good_backups_stay_in_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("out");
        std::fs::create_dir_all(&folder).unwrap();
        let (core, _) = core(&dir.path().join("data"));
        let f = folder.clone();
        core.run(move |i| async move {
            let tag = account(&i, &f, 450)?;
            i.local_backup_set_settings(patch(json!({ "keep": 1 })))?;
            // Named as if made on day `n` (names go by the second).
            let run = |n: u32| {
                let (i, f, tag) = (i.clone(), f.clone(), tag.clone());
                async move {
                    let r = i.local_backup_run().await.unwrap();
                    let name = format!("{PREFIX}{tag}-202001{n:02}-000000.{EXTENSION}");
                    std::fs::rename(&r.path, f.join(&name)).unwrap();
                    (name, r.messages)
                }
            };
            let (good, n) = run(1).await;
            assert_eq!(n, 450);
            let key = i.session()?.keys.backup_key;
            let (_, end) = fmt::read_end(&key, std::fs::File::open(f.join(&good))?)?;
            assert_eq!(end.messages, 450);

            i.db.borrow().conn.execute("DELETE FROM messages WHERE rowid > (SELECT MIN(rowid) + 1 FROM messages)", [])?;
            let (first, n) = run(2).await;
            assert_eq!(n, 2);
            for day in 3..8 {
                run(day).await;
            }
            let left = names(&f);
            assert_eq!(left.len(), 3, "{left:?}");
            assert!(left.contains(&good) && left.contains(&first), "{left:?}");

            // The history is back: one backup again.
            i.local_backup_restore(&f.join(&good).to_string_lossy()).await?;
            let r = i.local_backup_run().await?;
            assert_eq!((r.messages, names(&f)), (450, vec![r.file_name]));
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    fn attachment(message_id: &str, path: &Path, size: i64) -> StoredAttachment {
        StoredAttachment {
            id: format!("{message_id}-0"),
            mime: "application/octet-stream".into(),
            file_name: "f.bin".into(),
            size,
            local_path: Some(path.to_string_lossy().to_string()),
            download_state: "done".into(),
            cdn_id: Some("cdn".into()),
            kind: "file".into(),
            ..Default::default()
        }
    }

    /// One media file that cannot be read (here: cut short on disk) is left out and the backup
    /// is made without it. A restored file is taken at the size recorded in the backup, also
    /// when the sender had claimed another.
    #[tokio::test]
    async fn unreadable_media_is_left_out_and_restored_media_goes_by_the_recorded_size() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("out");
        std::fs::create_dir_all(&folder).unwrap();
        let (core, _) = core(&dir.path().join("data"));
        let f = folder.clone();
        core.run(move |i| async move {
            account(&i, &f, 1)?;
            let key = i.media_key()?;
            let good: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
            let (good_id, bad_id) = (uuid(1), uuid(2));
            let good_path = i.media_dir().join(format!("{good_id}-0.bin"));
            std::fs::write(&good_path, media_crypto::encrypt(&key, &good)).unwrap();
            // More than two chunks, cut in the second: the first chunk still reads.
            let bad_path = i.media_dir().join(format!("{bad_id}-0.bin"));
            let whole = media_crypto::encrypt(&key, &vec![7u8; 2 * fmt::MEDIA_CHUNK + 1000]);
            std::fs::write(&bad_path, &whole[..fmt::MEDIA_CHUNK + 5000]).unwrap();
            // The sender said 999 bytes; the file has 300 000.
            i.insert_message(message(&good_id, "a", &uuid(1), "good", vec![attachment(&good_id, &good_path, 999)]))?;
            i.insert_message(message(&bad_id, "a", &uuid(1), "bad", vec![attachment(&bad_id, &bad_path, whole.len() as i64)]))?;

            let r = i.local_backup_run().await?;
            assert_eq!((r.messages, r.media), (3, 1), "the unreadable file is left out, the rest is there");

            // The file is lost; the backup brings it back.
            std::fs::remove_file(&good_path).unwrap();
            i.set_attachment_state(&good_id, &format!("{good_id}-0"), "pending", None)?;
            let restored = i.local_backup_restore(&r.path).await?;
            assert_eq!((restored.media, restored.media_skipped, restored.records_failed), (1, 0, 0), "{restored:?}");
            let a = i.message_row(&good_id)?.unwrap().attachments.remove(0);
            assert_eq!(a.download_state, "done");
            assert_eq!(media_crypto::decrypt(&key, &std::fs::read(a.local_path.unwrap()).unwrap())?, good);
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// One record of a backup that cannot be applied is counted and the others are restored.
    #[tokio::test]
    async fn a_record_that_fails_does_not_stop_the_restore() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(&dir.path().join("data"));
        let file = dir.path().join("crafted.dlgbackup");
        core.run(move |i| async move {
            sign_in(&i)?;
            let key = i.session()?.keys.backup_key;
            let mut w = fmt::Writer::new(&key, 5, std::fs::File::create(&file).unwrap())?;
            w.json(fmt::KIND_SUMMARY, &Summary { account_id: ME.into(), created_at: 5, with_media: false })?;
            // A group whose key is not a key, then a contact.
            w.raw(fmt::KIND_RECORD, format!(r#"{{"r":"group","group_id":"{}","group_key":"!!"}}"#, uuid(7)).as_bytes())?;
            let contact = format!(
                r#"{{"r":"contact","account_id":"{}","number":"1234567812345678","local_name":"Ana","phone":null,"blocked":false,"verified":false,"is_contact":true,"profile_key":null,"updated_at":5}}"#,
                uuid(3)
            );
            w.raw(fmt::KIND_RECORD, contact.as_bytes())?;
            w.finish(&End { records: 2, messages: 0, media: 0 })?;
            let r = i.local_backup_restore(&file.to_string_lossy()).await?;
            assert_eq!((r.records, r.records_failed), (1, 1), "{r:?}");
            let name: Option<String> = i.db.borrow().conn.query_row("SELECT local_name FROM contacts WHERE account_id = ?1", [uuid(3)], |r| r.get(0))?;
            assert_eq!(name.as_deref(), Some("Ana"));
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// Restoring a backup on a device whose state is newer: a chat that is here keeps its
    /// mute, archive, pin, timer, screenshot notices and exceptions, and the privacy settings
    /// stay; none of it is uploaded again. A chat the device no longer has comes back as the
    /// backup has it, and that one does go to the other devices.
    #[tokio::test]
    async fn a_restore_does_not_revert_newer_settings() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("out");
        std::fs::create_dir_all(&folder).unwrap();
        let (core, _) = core(&dir.path().join("data"));
        let f = folder.clone();
        core.run(move |i| async move {
            use crate::engine::chat_alerts::ChatNotify;
            use crate::model::PrivacySettings;
            account(&i, &f, 2)?;
            add_chat(&i, &uuid(2), "b")?;
            i.insert_message(message(&uuid(50), "b", &uuid(2), "in the other chat", vec![]))?;
            let old_privacy = PrivacySettings { last_seen: "everyone".into(), read_receipts: true, typing_indicators: true, ..Default::default() };
            i.db.borrow().kv_set_json("privacy", &old_privacy)?;
            i.db.borrow().conn.execute("UPDATE conversations SET archived = 1, muted_until = 5000000000000, disappearing_seconds = 0, pinned = 1 WHERE id = 'b'", [])?;
            let backup = i.local_backup_run().await?;

            // Since the backup: chat "a" was muted, archived, pinned, given a timer, its
            // screenshot notices turned off and its exceptions set; privacy was tightened;
            // chat "b" was deleted.
            let state = |i: &Inner, id: &str| -> Result<(Option<i64>, bool, bool, i64, bool)> {
                Ok(i.db.borrow().conn.query_row(
                    "SELECT muted_until, archived, pinned, disappearing_seconds, screenshot_notices FROM conversations WHERE id = ?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )?)
            };
            i.db.borrow().conn.execute(
                "UPDATE conversations SET muted_until = 9000000000000, archived = 1, pinned = 1, disappearing_seconds = 3600, screenshot_notices = 0 WHERE id = 'a'",
                [],
            )?;
            let newer = state(&i, "a")?;
            let notify = ChatNotify { mentions: false, replies: true, calls: Some(true) };
            i.set_chat_notify("a", notify)?;
            let new_privacy = PrivacySettings { last_seen: "nobody".into(), read_receipts: false, typing_indicators: false, messages_from: "everyone".into() };
            i.db.borrow().kv_set_json("privacy", &new_privacy)?;
            i.db.borrow().conn.execute_batch("DELETE FROM messages WHERE conversation_id = 'b'; DELETE FROM conversations WHERE id = 'b'; DELETE FROM vault_dirty;")?;

            let r = i.local_backup_restore(&backup.path).await?;
            assert_eq!(r.records_failed, 0, "{r:?}");
            assert_eq!(state(&i, "a")?, newer, "the chat that was here keeps its settings");
            assert_eq!(i.chat_notify("a"), notify);
            assert_eq!(serde_json::to_value(i.privacy()?)?, serde_json::to_value(&new_privacy)?);
            // The chat that was gone is back as the backup has it, with its message.
            let b = i.conversation_id_for_peer(&uuid(2))?.expect("restored");
            assert_eq!(state(&i, &b)?, (Some(5_000_000_000_000), true, true, 0, true));
            assert_eq!(i.message_row(&uuid(50))?.map(|m| m.conversation_id), Some(b));
            // Only what the restore changed is uploaded for the other devices.
            let dirty: Vec<String> = {
                let db = i.db.borrow();
                let mut st = db.conn.prepare("SELECT logical_id FROM vault_dirty")?;
                let rows = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                rows
            };
            assert!(dirty.contains(&format!("conv:peer:{}", uuid(2))), "{dirty:?}");
            assert!(!dirty.contains(&format!("conv:peer:{}", uuid(1))) && !dirty.contains(&"settings".to_string()), "{dirty:?}");
            assert!(!dirty.iter().any(|l| l.starts_with("contact:")), "contacts did not change: {dirty:?}");
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    #[test]
    fn attachment_ids_in_a_backup_must_be_the_cores_own() {
        let m = "0b9c1f7e-1111-4222-8333-944455556666";
        assert!(safe_attachment_id(m, &format!("{m}-0")));
        assert!(safe_attachment_id(m, &format!("{m}-12")));
        assert!(!safe_attachment_id(m, &format!("{m}-")));
        assert!(!safe_attachment_id(m, &format!("{m}-0/../x")));
        assert!(!safe_attachment_id(m, "other-0"));
        assert!(!safe_attachment_id("../x", "../x-0"));
    }

    #[test]
    fn schedules_and_names() {
        assert_eq!(schedule_ms("daily"), Some(DAY_MS));
        assert_eq!(schedule_ms("weekly"), Some(7 * DAY_MS));
        assert_eq!(schedule_ms("off"), None);
        assert_eq!(file_time(0), "19700101-000000");
        let s: LocalBackupSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(s, LocalBackupSettings::default());
        assert_eq!((s.keep, s.include_media, s.purge_on_emergency), (2, true, false));
    }
}
