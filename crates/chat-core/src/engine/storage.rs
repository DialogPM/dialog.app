//! Storage usage: how much room this account takes on this device, by chat and by kind, and
//! freeing it without deleting messages.
//!
//! Only this device is concerned: nothing is sent, the messages stay, and so do the copies on
//! our other devices and on the server.
//!
//! What clearing means for a file: the message keeps its attachment (preview thumbnail, name,
//! size, key and server id) and goes back to "not downloaded" (`download_state` "pending"), so
//! a tap downloads it again, as long as the server has it: attachments live there 30 days, the
//! longest retention period here too (engine/retention.rs). For a forwarded file the 30 days
//! started when it was first uploaded, so it may be gone earlier; another device of ours that
//! still has it can then be asked for it (engine/attachment_backfill.rs). A file with no copy
//! on the server is "permanent": deleting it here cannot be undone on this device. It is kept
//! unless `include_permanent` asks for it (its `download_state` becomes "failed").
//!
//! Never cleared: the media of messages not sent yet, of scheduled and of view-once messages,
//! files written in the last two minutes, avatars, the operator's notices and call recordings
//! (deleted where they are listed, engine/recordings.rs). A file several messages share
//! (forwarded copies) goes only when all of them are chosen: clearing one chat does not take
//! files away from another.
//!
//! In the browser the same numbers come from the core's own file store (platform/web/fs.rs).
//! The apps' temporary copies (a video opened in another app...) are not known here.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::params;
use serde::{Deserialize, Serialize};

use super::Inner;
use crate::error::{Context, CoreError, Result};
use crate::model::StoredAttachment;

/// The kinds of message media, in the order they are listed.
const MEDIA: [&str; 4] = ["photos", "videos", "voice", "files"];

/// Room taken by one kind of data.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StorageCategory {
    /// "photos" | "videos" | "voice" | "files" (documents and any other attachment) |
    /// "recordings" (calls recorded here) | "other" (avatars, notices, scheduled messages'
    /// files, leftovers) | "database" (messages, contacts, keys).
    pub category: String,
    /// Bytes on disk.
    pub size: u64,
    pub files: u64,
    /// Bytes `storage_clear` frees and that can be downloaded again (leftovers in "other").
    pub clearable: u64,
    /// Bytes it frees only with `include_permanent`: no copy to download again.
    pub permanent: u64,
}

/// Room taken by the media of one chat.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StorageConversation {
    pub conversation_id: String,
    pub size: u64,
    pub files: u64,
    /// As in [`StorageCategory`], for clearing this chat alone.
    pub clearable: u64,
    pub permanent: u64,
    /// The kinds of media it has.
    pub categories: Vec<StorageCategory>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StorageUsage {
    /// Everything: the sum of `categories`.
    pub total: u64,
    pub clearable: u64,
    pub permanent: u64,
    /// Every category, also the empty ones.
    pub categories: Vec<StorageCategory>,
    /// Chats with media here, the largest first. A file forwarded to several chats counts in
    /// each of them, and once in the totals.
    pub conversations: Vec<StorageConversation>,
}

/// What to clear; the filters add up (all of them must match). No filter at all: every file
/// that can be downloaded again ("clear cache").
#[derive(Debug, Clone, Default, Deserialize)]
pub struct StorageClearRequest {
    /// Only these chats (an empty list: none).
    #[serde(default)]
    pub conversation_ids: Option<Vec<String>>,
    /// Only these: "photos" | "videos" | "voice" | "files" | "other" (leftovers).
    #[serde(default)]
    pub categories: Option<Vec<String>>,
    /// Only media of messages from before this moment (ms).
    #[serde(default)]
    pub before: Option<i64>,
    /// Also files that cannot be downloaded again. The user must have been told.
    #[serde(default)]
    pub include_permanent: bool,
    /// Only tells what would be freed.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StorageCleared {
    /// Bytes freed.
    pub freed: u64,
    pub files: u64,
    /// Messages whose media is no longer on this device.
    pub messages: u64,
    /// Bytes that matched but were kept because they cannot be downloaded again.
    pub kept_permanent: u64,
}

fn category_of(a: &StoredAttachment) -> usize {
    match a.kind.as_str() {
        "image" => 0,
        "video" => 1,
        "voice" => 2,
        _ => 3,
    }
}

struct MediaMessage {
    table: &'static str,
    id: String,
    conversation_id: String,
    /// When its media started aging (engine/retention.rs).
    at: i64,
    /// Not sent yet, or view-once: its files stay.
    locked: bool,
    /// Past the retention period: not downloaded again.
    past: bool,
    attachments: Vec<StoredAttachment>,
}

/// A file of the media folders used by messages.
struct MediaFile {
    size: u64,
    category: usize,
    /// (message, attachment), as indexes.
    uses: Vec<(usize, usize)>,
    locked: bool,
    /// Every message using it can download it again.
    remote: bool,
}

struct Scan {
    messages: Vec<MediaMessage>,
    files: BTreeMap<PathBuf, MediaFile>,
    /// The other files of the media folders: size, and whether nothing uses them.
    rest: Vec<(PathBuf, u64, bool)>,
}

impl Inner {
    fn scan_media(&self) -> Result<Scan> {
        // What is on disk: (size, written in the last two minutes).
        let now = crate::platform::time::now();
        let mut disk: HashMap<PathBuf, (u64, bool)> = HashMap::new();
        for dir in [self.media_dir(), self.temp_media_dir()] {
            let Ok(entries) = crate::platform::fs::read_dir(&dir) else { continue };
            for e in entries.flatten() {
                let Ok(m) = e.metadata() else { continue };
                if m.is_file() {
                    let fresh = m.modified().map(|t| now.duration_since(t).unwrap_or_default() < super::media::SWEEP_MIN_AGE).unwrap_or(true);
                    disk.insert(e.path(), (m.len(), fresh));
                }
            }
        }
        let mut messages = Vec::new();
        let (now, limit) = (crate::util::now_ms(), self.media_retention_limit_ms());
        {
            let db = self.db.borrow();
            for table in ["main.messages", "temp.messages"] {
                let sql = format!(
                    "SELECT id, conversation_id, sent_at, received_at, view_once != 0 OR (outgoing = 1 AND status IN ('pending', 'failed')), attachments_json
                     FROM {table} WHERE attachments_json IS NOT NULL AND attachments_json != '[]'"
                );
                // No temp table outside the temporary mode.
                let Ok(mut st) = db.conn.prepare(&sql) else { continue };
                let rows = st.query_map([], |r| {
                    let (sent_at, received_at) = (r.get(2)?, r.get(3)?);
                    Ok(MediaMessage {
                        table,
                        id: r.get(0)?,
                        conversation_id: r.get(1)?,
                        at: super::retention::media_age_reference(sent_at, received_at),
                        locked: r.get(4)?,
                        past: super::retention::media_past_retention(sent_at, received_at, now, limit),
                        attachments: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                    })
                })?;
                for m in rows {
                    messages.push(m?);
                }
            }
        }
        let scheduled = self.referenced_scheduled_media()?;
        let mut files: BTreeMap<PathBuf, MediaFile> = BTreeMap::new();
        for (mi, m) in messages.iter().enumerate() {
            for (ai, a) in m.attachments.iter().enumerate() {
                let Some(path) = a.local_path.as_deref().map(PathBuf::from) else { continue };
                let Some((size, fresh)) = disk.get(&path).copied() else { continue };
                let remote = a.cdn_id.is_some() && a.key.is_some() && a.digest.is_some() && !m.past;
                let f = files.entry(path.clone()).or_insert_with(|| MediaFile {
                    size,
                    category: category_of(a),
                    uses: Vec::new(),
                    locked: fresh || scheduled.contains(&path),
                    remote: true,
                });
                f.uses.push((mi, ai));
                f.locked |= m.locked;
                f.remote &= remote;
            }
        }
        let mut used = scheduled;
        used.extend(self.referenced_avatars()?);
        used.extend(self.referenced_notice_media()?);
        used.extend(self.referenced_story_media()?);
        used.extend(self.referenced_partials()?);
        let rest = disk
            .into_iter()
            .filter(|(p, _)| !files.contains_key(p))
            .map(|(p, (size, fresh))| {
                let leftover = !fresh && !used.contains(&p);
                (p, size, leftover)
            })
            .collect();
        Ok(Scan { messages, files, rest })
    }

    /// Room taken on this device (see the module docs).
    pub fn storage_usage(&self) -> Result<StorageUsage> {
        let scan = self.scan_media()?;
        let category = |name: &str| StorageCategory { category: name.into(), ..Default::default() };
        let add = |c: &mut StorageCategory, f: &MediaFile, clearable: bool| {
            c.size += f.size;
            c.files += 1;
            match (clearable && !f.locked, f.remote) {
                (true, true) => c.clearable += f.size,
                (true, false) => c.permanent += f.size,
                _ => {}
            }
        };
        let mut media: Vec<StorageCategory> = MEDIA.iter().map(|n| category(n)).collect();
        let mut chats: HashMap<&str, Vec<StorageCategory>> = HashMap::new();
        for f in scan.files.values() {
            add(&mut media[f.category], f, true);
            let users: HashSet<&str> = f.uses.iter().map(|(m, _)| scan.messages[*m].conversation_id.as_str()).collect();
            for c in &users {
                let list = chats.entry(*c).or_insert_with(|| MEDIA.iter().map(|n| category(n)).collect());
                add(&mut list[f.category], f, users.len() == 1);
            }
        }
        let mut conversations: Vec<StorageConversation> = chats
            .into_iter()
            .map(|(id, list)| StorageConversation {
                conversation_id: id.to_string(),
                size: list.iter().map(|c| c.size).sum(),
                files: list.iter().map(|c| c.files).sum(),
                clearable: list.iter().map(|c| c.clearable).sum(),
                permanent: list.iter().map(|c| c.permanent).sum(),
                categories: list.into_iter().filter(|c| c.files > 0).collect(),
            })
            .collect();
        conversations.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.conversation_id.cmp(&b.conversation_id)));

        let mut recordings = category("recordings");
        if let Ok(entries) = crate::platform::fs::read_dir(self.recordings_dir()) {
            for m in entries.flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()) {
                recordings.size += m.len();
                recordings.files += 1;
            }
        }
        let mut other = category("other");
        for (_, size, leftover) in &scan.rest {
            other.size += size;
            other.files += 1;
            other.clearable += if *leftover { *size } else { 0 };
        }
        let mut database = category("database");
        database.files = 1;
        database.size = self.database_size()?;

        let mut categories = media;
        categories.extend([recordings, other, database]);
        Ok(StorageUsage {
            total: categories.iter().map(|c| c.size).sum(),
            clearable: categories.iter().map(|c| c.clearable).sum(),
            permanent: categories.iter().map(|c| c.permanent).sum(),
            categories,
            conversations,
        })
    }

    /// The database and its write-ahead log. Asked of SQLite: in the browser the database is
    /// not one of the core's files.
    fn database_size(&self) -> Result<u64> {
        let db = self.db.borrow();
        // On an encrypted database SQLCipher answers `page_size` itself, as text.
        let number = |sql: &str| -> Result<i64> {
            Ok(db.conn.query_row(sql, [], |r| {
                Ok(match r.get_ref(0)? {
                    rusqlite::types::ValueRef::Integer(n) => n,
                    rusqlite::types::ValueRef::Text(t) => std::str::from_utf8(t).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0),
                    _ => 0,
                })
            })?)
        };
        let (pages, page) = (number("PRAGMA main.page_count")?, number("PRAGMA main.page_size")?);
        let wal = crate::platform::fs::metadata(self.data_dir.join("chat.db-wal")).map(|m| m.len()).unwrap_or(0);
        Ok((pages * page).max(0) as u64 + wal)
    }

    /// Frees room (see the module docs): the files go, the messages stay.
    pub async fn storage_clear(&self, req: StorageClearRequest) -> Result<StorageCleared> {
        let known = |c: &String| MEDIA.contains(&c.as_str()) || c == "other";
        if req.categories.as_ref().is_some_and(|l| !l.iter().all(known)) {
            return Err(CoreError::invalid("a category to clear is photos, videos, voice, files or other"));
        }
        let wants = |c: &str| req.categories.as_ref().is_none_or(|l| l.iter().any(|x| x == c));
        let mut scan = self.scan_media()?;
        let mut out = StorageCleared::default();
        let mut gone: Vec<PathBuf> = Vec::new();
        let mut changed: HashSet<usize> = HashSet::new();
        for (path, f) in &scan.files {
            let chosen = !f.locked
                && wants(MEDIA[f.category])
                && f.uses.iter().all(|(m, _)| {
                    let m = &scan.messages[*m];
                    req.conversation_ids.as_ref().is_none_or(|l| l.contains(&m.conversation_id)) && req.before.is_none_or(|t| m.at < t)
                });
            if !chosen || !self.is_own_media(path) {
                continue;
            }
            if !f.remote && !req.include_permanent {
                out.kept_permanent += f.size;
                continue;
            }
            out.freed += f.size;
            out.files += 1;
            for (m, a) in &f.uses {
                let m_row = &mut scan.messages[*m];
                let remote = m_row.attachments[*a].cdn_id.is_some() && !m_row.past;
                m_row.attachments[*a].local_path = None;
                m_row.attachments[*a].download_state = if remote { "pending" } else { "failed" }.into();
                changed.insert(*m);
            }
            gone.push(path.clone());
        }
        // Leftovers belong to no chat and have no date.
        if req.conversation_ids.is_none() && req.before.is_none() && wants("other") {
            for (path, size, _) in scan.rest.iter().filter(|(p, _, leftover)| *leftover && self.is_own_media(p)) {
                out.freed += size;
                out.files += 1;
                gone.push(path.clone());
            }
        }
        out.messages = changed.len() as u64;
        if req.dry_run || gone.is_empty() {
            return Ok(out);
        }
        // The messages first: one never points at a file that is being removed.
        {
            let db = self.db.borrow();
            let tx = db.conn.unchecked_transaction()?;
            for m in changed.iter().map(|i| &scan.messages[*i]) {
                tx.execute(
                    &format!("UPDATE {} SET attachments_json = ?2 WHERE id = ?1", m.table),
                    params![m.id, serde_json::to_string(&m.attachments)?],
                )?;
            }
            tx.commit()?;
        }
        crate::platform::rt::spawn_blocking(move || {
            for f in &gone {
                super::view_once::secure_remove(Path::new(f));
            }
        })
        .await
        .ctx("storage clear task")?;
        for i in &changed {
            self.emit_message(&scan.messages[*i].id, false);
        }
        log::info!("storage: freed {} bytes in {} files", out.freed, out.files);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::backup::test_support::{add_chat, core, message, sign_in, uuid, ME};
    use crate::util::now_ms;

    const A: &str = "11111111-1111-4111-8111-111111111111";
    const B: &str = "22222222-2222-4222-8222-222222222222";
    const DAY: i64 = 24 * 3600 * 1000;

    /// A file in the media folder, written long enough ago.
    fn plant(media: &Path, name: &str, size: usize) -> PathBuf {
        let p = media.join(name);
        std::fs::write(&p, vec![1u8; size]).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(old).unwrap();
        p
    }

    fn att(n: u32, kind: &str, path: &Path, remote: bool) -> StoredAttachment {
        StoredAttachment {
            id: format!("{}-0", uuid(n)),
            kind: kind.into(),
            size: 1,
            local_path: Some(path.to_string_lossy().into_owned()),
            download_state: "done".into(),
            thumbnail: Some("t".into()),
            cdn_id: remote.then(|| "cdn".into()),
            key: remote.then(|| "key".into()),
            digest: remote.then(|| "digest".into()),
            ..Default::default()
        }
    }

    fn cat<'a>(l: &'a [StorageCategory], name: &str) -> &'a StorageCategory {
        l.iter().find(|c| c.category == name).unwrap()
    }

    #[tokio::test]
    async fn usage_and_clearing() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        let media = dir.path().join("media");
        core.run(move |i| async move {
            sign_in(&i)?;
            add_chat(&i, A, "a")?;
            i.db.borrow().conn.execute("INSERT INTO conversations (id, kind, group_id, created_at, updated_at, accepted) VALUES ('b', 'group', ?1, 0, 0, 1)", [B])?;
            let add = |n: u32, conv: &str, days: i64, atts: Vec<StoredAttachment>, f: &dyn Fn(&mut crate::engine::messages::NewMessage)| {
                let mut m = message(&uuid(n), conv, A, "x", atts);
                m.sent_at = now_ms() - days * DAY;
                m.received_at = m.sent_at;
                f(&mut m);
                i.insert_message(m).unwrap();
            };
            let photo = plant(&media, "photo.jpg", 1_000);
            let old_video = plant(&media, "video.mp4", 20_000);
            let shared = plant(&media, "shared.pdf", 300);
            let voice = plant(&media, "voice.ogg", 40);
            let unsent = plant(&media, "unsent.jpg", 5);
            let once = plant(&media, "once.jpg", 6);
            let leftover = plant(&media, "half.part", 7);
            let fresh = media.join("fresh.jpg");
            std::fs::write(&fresh, b"12345678").unwrap();
            add(1, "a", 0, vec![att(1, "image", &photo, true)], &|_| {});
            add(2, "a", 9, vec![att(2, "video", &old_video, true)], &|_| {});
            add(3, "a", 1, vec![att(3, "file", &shared, true)], &|_| {});
            add(4, "b", 1, vec![att(4, "file", &shared, true)], &|_| {});
            // No copy on the server.
            add(5, "b", 1, vec![att(5, "voice", &voice, false)], &|_| {});
            let mine = |m: &mut crate::engine::messages::NewMessage| {
                m.sender_account_id = ME.into();
                m.outgoing = true;
                m.status = "pending".into();
            };
            add(6, "a", 0, vec![att(6, "image", &unsent, true)], &mine);
            add(7, "a", 0, vec![att(7, "image", &once, true)], &|_| {});
            i.mark_view_once(&uuid(7), 0)?;
            add(8, "b", 0, vec![att(8, "image", &fresh, true)], &|_| {});

            let u = i.storage_usage()?;
            let names: Vec<&str> = u.categories.iter().map(|c| c.category.as_str()).collect();
            assert_eq!(names, ["photos", "videos", "voice", "files", "recordings", "other", "database"]);
            assert_eq!((cat(&u.categories, "photos").size, cat(&u.categories, "photos").clearable), (1_000 + 5 + 6 + 8, 1_000));
            assert_eq!(cat(&u.categories, "files").size, 300, "a shared file counts once");
            assert_eq!((cat(&u.categories, "voice").clearable, cat(&u.categories, "voice").permanent), (0, 40));
            assert_eq!((cat(&u.categories, "other").size, cat(&u.categories, "other").clearable), (7, 7));
            assert!(cat(&u.categories, "database").size > 0);
            assert_eq!(u.total, u.categories.iter().map(|c| c.size).sum::<u64>());
            let chats: Vec<(&str, u64, u64)> = u.conversations.iter().map(|c| (c.conversation_id.as_str(), c.size, c.clearable)).collect();
            assert_eq!(chats, [("a", 21_311, 21_000), ("b", 348, 0)], "the shared file is not freed by clearing one chat");

            // Older than a week, in one chat; first only asked.
            let old = StorageClearRequest { conversation_ids: Some(vec!["a".into()]), before: Some(now_ms() - 7 * DAY), ..Default::default() };
            let asked = i.storage_clear(StorageClearRequest { dry_run: true, ..old.clone() }).await?;
            assert!(old_video.exists());
            let done = i.storage_clear(old).await?;
            assert_eq!(done, asked);
            assert_eq!(done, StorageCleared { freed: 20_000, files: 1, messages: 1, kept_permanent: 0 });
            assert!(!old_video.exists() && photo.exists());
            let m = i.get_message(&uuid(2))?;
            assert_eq!(m.text.as_deref(), Some("x"), "the message stays");
            assert_eq!((m.attachments[0].download_state.as_str(), m.attachments[0].local_path.as_deref()), ("pending", None));
            assert!(m.attachments[0].thumbnail.is_some());
            let row = i.message_row(&uuid(2))?.unwrap();
            assert!(row.attachments[0].cdn_id.is_some() && row.attachments[0].key.is_some(), "it can be downloaded again");

            // By kind; nothing chosen; kinds that are not cleared here.
            let none = i.storage_clear(StorageClearRequest { conversation_ids: Some(vec![]), ..Default::default() }).await?;
            assert_eq!(none, StorageCleared::default());
            let files = StorageClearRequest { conversation_ids: Some(vec!["b".into()]), categories: Some(vec!["files".into()]), ..Default::default() };
            assert_eq!(i.storage_clear(files).await?.files, 0, "the other chat still uses it");
            let bad = StorageClearRequest { categories: Some(vec!["database".into()]), ..Default::default() };
            assert!(i.storage_clear(bad).await.is_err());

            // Clear cache: everything that can come back, and nothing else.
            let done = i.storage_clear(StorageClearRequest::default()).await?;
            assert_eq!(done, StorageCleared { freed: 1_000 + 300 + 7, files: 3, messages: 3, kept_permanent: 40 });
            assert!(!photo.exists() && !shared.exists() && !leftover.exists());
            assert!(voice.exists() && unsent.exists() && once.exists() && fresh.exists());
            assert_eq!(i.storage_usage()?.clearable, 0);

            // The rest only when asked for by name.
            let all = StorageClearRequest { include_permanent: true, ..Default::default() };
            assert_eq!(i.storage_clear(all).await?.freed, 40);
            assert!(!voice.exists());
            assert_eq!(i.get_message(&uuid(5))?.attachments[0].download_state, "failed");
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// The files of scheduled messages and avatars are counted, and stay.
    #[tokio::test]
    async fn files_in_use_elsewhere_stay() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        let media = dir.path().join("media");
        core.run(move |i| async move {
            sign_in(&i)?;
            add_chat(&i, A, "a")?;
            let scheduled = plant(&media, "scheduled.jpg", 10);
            let avatar = plant(&media, "avatar-x.jpg", 20);
            i.db.borrow().conn.execute("UPDATE contacts SET avatar_path = ?1", [avatar.to_string_lossy()])?;
            i.db.borrow().conn.execute(
                "INSERT INTO scheduled_messages (id, conversation_id, send_at, payload_json, attachments_json, created_at) VALUES ('s', 'a', ?1, '{}', ?2, 0)",
                params![now_ms() + DAY, serde_json::to_string(&vec![att(1, "image", &scheduled, false)])?],
            )?;
            let u = i.storage_usage()?;
            assert_eq!((cat(&u.categories, "other").size, cat(&u.categories, "other").clearable), (30, 0));
            let done = i.storage_clear(StorageClearRequest { include_permanent: true, ..Default::default() }).await?;
            assert_eq!(done, StorageCleared::default());
            assert!(scheduled.exists() && avatar.exists());
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }
}
