//! Media files at rest: encrypted with a key kept in the (password-locked) database, read
//! back decrypted for the UI, and removed when nothing references them any more.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::Inner;
use crate::crypto::{self, b64};
use crate::error::{Context, CoreError, Result};
use crate::media_crypto;

/// Files younger than this are never swept (a download or a send may be writing them).
pub(super) const SWEEP_MIN_AGE: Duration = Duration::from_secs(120);

/// The data directory the stored media paths were last written for ([`Inner::adopt_data_dir`]).
const KV_MEDIA_BASE: &str = "media_base";

/// Reads a media file decrypted, from its beginning, in pieces.
pub(super) struct MediaReader {
    file: crate::platform::fs::File,
    master: [u8; 32],
    encrypted: bool,
    len: u64,
    at: u64,
}

impl MediaReader {
    /// Size of the content.
    pub(super) fn len(&self) -> u64 {
        self.len
    }
}

impl std::io::Read for MediaReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = if self.encrypted {
            let end = self.at + out.len() as u64;
            let piece = media_crypto::decrypt_range(&self.master, &mut self.file, self.at, end).map_err(|e| std::io::Error::other(e.to_string()))?;
            out[..piece.len()].copy_from_slice(&piece);
            piece.len()
        } else {
            self.file.read(out)?
        };
        self.at += n as u64;
        Ok(n)
    }
}

impl Inner {
    /// Opens a media file to be read from the beginning to the end (as `read_media_file`: one
    /// that is not encrypted is read as it is).
    pub(super) fn open_media(&self, path: &Path) -> Result<MediaReader> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = crate::platform::fs::File::open(path)?;
        let mut head = Vec::new();
        (&mut file).take(media_crypto::HEADER_LEN as u64).read_to_end(&mut head)?;
        let encrypted = media_crypto::is_encrypted(&head);
        let len = if encrypted { media_crypto::plain_len(&head)? } else { file.seek(SeekFrom::End(0))? };
        file.seek(SeekFrom::Start(0))?;
        Ok(MediaReader { file, master: self.media_key()?, encrypted, len, at: 0 })
    }

    /// The media master key (random, created on first use, stored in the database).
    pub fn media_key(&self) -> Result<[u8; 32]> {
        let db = self.db.borrow();
        if let Some(k) = db.kv_get("media_key")? {
            return crypto::key32(&k);
        }
        let k = crypto::random_bytes::<32>();
        db.kv_set("media_key", &k)?;
        Ok(k)
    }

    /// True for paths inside our media directories (the only files we encrypt and delete).
    pub fn is_own_media(&self, path: &Path) -> bool {
        // `starts_with` compares components without resolving "..": "media/../db.key" would
        // pass. Refuse such paths, and compare resolved paths when the file exists.
        if path.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir)) {
            return false;
        }
        let inside = |base: PathBuf| {
            match (path.canonicalize(), base.canonicalize()) {
                (Ok(p), Ok(b)) => p.starts_with(b),
                _ => path.starts_with(&base),
            }
        };
        inside(self.media_dir()) || inside(self.temp_media_dir()) || inside(self.recordings_dir())
    }

    /// Encrypts `plain` into `path` (atomically).
    pub async fn write_media_file(&self, path: &Path, plain: Vec<u8>) -> Result<()> {
        let key = self.media_key()?;
        let path = path.to_path_buf();
        crate::platform::rt::spawn_blocking(move || -> Result<()> {
            let enc = media_crypto::encrypt(&key, &plain);
            let part = path.with_extension("part");
            crate::platform::fs::write(&part, enc)?;
            crate::platform::fs::rename(&part, &path)?;
            Ok(())
        })
        .await
        .ctx("media write task")?
    }

    /// Reads a media file decrypted. Files that are not encrypted (outside our directories, or
    /// not migrated yet) are returned as they are.
    pub async fn read_media_file(&self, path: &Path) -> Result<Vec<u8>> {
        let data = crate::platform::afs::read(path).await?;
        if !media_crypto::is_encrypted(&data) {
            return Ok(data);
        }
        let key = self.media_key()?;
        crate::platform::rt::spawn_blocking(move || media_crypto::decrypt(&key, &data)).await.ctx("media read task")?
    }

    /// Decrypted bytes `start..end` (end exclusive, clamped) and the total plaintext size.
    pub async fn read_media_range(&self, path: &Path, start: u64, end: Option<u64>) -> Result<(Vec<u8>, u64)> {
        let key = self.media_key()?;
        let path = path.to_path_buf();
        crate::platform::rt::spawn_blocking(move || -> Result<(Vec<u8>, u64)> {
            let mut f = crate::platform::fs::File::open(&path)?;
            let mut head = [0u8; media_crypto::HEADER_LEN];
            let n = std::io::Read::read(&mut f, &mut head)?;
            if !media_crypto::is_encrypted(&head[..n]) {
                use std::io::{Read, Seek, SeekFrom};
                let len = f.metadata()?.len();
                let end = end.unwrap_or(len).min(len);
                let mut buf = vec![0u8; end.saturating_sub(start) as usize];
                f.seek(SeekFrom::Start(start))?;
                f.read_exact(&mut buf)?;
                return Ok((buf, len));
            }
            let len = media_crypto::plain_len(&head)?;
            let data = media_crypto::decrypt_range(&key, &mut f, start, end.unwrap_or(len))?;
            Ok((data, len))
        })
        .await
        .ctx("media range task")?
    }

    /// Writes a decrypted copy of one of our media files to `dest` (export, sharing, players
    /// that need a file).
    pub async fn export_media_file(&self, path: &Path, dest: &Path) -> Result<()> {
        if !self.is_own_media(path) {
            return Err(CoreError::invalid("not a media file of this app"));
        }
        // The browser's files are in memory whole anyway (platform/web/fs.rs).
        #[cfg(target_arch = "wasm32")]
        {
            let plain = self.read_media_file(path).await?;
            crate::platform::afs::write(dest, plain).await?;
            Ok(())
        }
        // In pieces: a video may be hundreds of megabytes, more than a phone's memory allows.
        #[cfg(not(target_arch = "wasm32"))]
        {
            use std::io::Write;
            const PIECE: u64 = 4 << 20;
            let mut out = crate::platform::fs::File::create(dest)?;
            let mut at = 0;
            loop {
                let (piece, len) = self.read_media_range(path, at, Some(at + PIECE)).await?;
                out.write_all(&piece)?;
                at += piece.len() as u64;
                if at >= len {
                    break;
                }
                if piece.is_empty() {
                    return Err(CoreError::internal("media file is shorter than it says"));
                }
            }
            out.flush()?;
            Ok(())
        }
    }

    /// Encrypts media files left unencrypted by older versions (once per start).
    pub async fn encrypt_legacy_media(&self) -> Result<usize> {
        let key = self.media_key()?;
        let dirs = [self.media_dir(), self.temp_media_dir()];
        crate::platform::rt::spawn_blocking(move || -> Result<usize> {
            let mut done = 0;
            for dir in dirs {
                let Ok(entries) = crate::platform::fs::read_dir(&dir) else { continue };
                for e in entries.flatten() {
                    let p = e.path();
                    if !crate::platform::fs::is_file(&p) || p.extension().is_some_and(|x| x == "part") {
                        continue;
                    }
                    // Its beginning tells: a video may be hundreds of megabytes, and this runs at
                    // every start.
                    let mut head = Vec::new();
                    std::io::Read::read_to_end(&mut std::io::Read::take(crate::platform::fs::File::open(&p)?, media_crypto::HEADER_LEN as u64), &mut head)?;
                    if media_crypto::is_encrypted(&head) {
                        continue;
                    }
                    let data = crate::platform::fs::read(&p)?;
                    let part = p.with_extension("part");
                    crate::platform::fs::write(&part, media_crypto::encrypt(&key, &data))?;
                    crate::platform::fs::rename(&part, &p)?;
                    done += 1;
                }
            }
            Ok(done)
        })
        .await
        .ctx("media migration task")?
    }

    /// Every media path still referenced by a message, a scheduled message, a contact, a group
    /// or our profile.
    fn referenced_media(&self) -> Result<HashSet<PathBuf>> {
        let mut out = self.referenced_message_media()?;
        out.extend(self.referenced_scheduled_media()?);
        out.extend(self.referenced_avatars()?);
        out.extend(self.referenced_notice_media()?);
        out.extend(self.referenced_story_media()?);
        out.extend(self.referenced_partials()?);
        Ok(out)
    }

    /// Media paths of the attachments of scheduled messages (engine/scheduled.rs): stored when
    /// the message is scheduled, up to a year before it becomes a message. They are in use, and
    /// not message media yet: no retention period runs for them.
    pub(super) fn referenced_scheduled_media(&self) -> Result<HashSet<PathBuf>> {
        let db = self.db.borrow();
        let mut out = HashSet::new();
        let mut attachments: Vec<String> = Vec::new();
        for table in ["main.scheduled_messages", "temp.scheduled_messages"] {
            let sql = format!("SELECT attachments_json FROM {table} WHERE attachments_json IS NOT NULL AND attachments_json != '[]'");
            // No temp table outside the temporary mode.
            if let Ok(mut st) = db.conn.prepare(&sql) {
                let rows: Vec<String> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                attachments.extend(rows);
            }
        }
        for json in attachments {
            // A row that does not parse must not cost the files of the others.
            if let Ok(list) = serde_json::from_str::<Vec<crate::model::StoredAttachment>>(&json) {
                out.extend(list.into_iter().filter_map(|a| a.local_path).map(PathBuf::from));
            }
        }
        Ok(out)
    }

    /// Media paths used by message attachments (erased ones have none).
    pub(super) fn referenced_message_media(&self) -> Result<HashSet<PathBuf>> {
        let db = self.db.borrow();
        let mut out = HashSet::new();
        let mut attachments: Vec<String> = Vec::new();
        for table in ["main.messages", "temp.messages"] {
            let sql = format!("SELECT attachments_json FROM {table} WHERE attachments_json IS NOT NULL AND attachments_json != '[]'");
            if let Ok(mut st) = db.conn.prepare(&sql) {
                let rows: Vec<String> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                attachments.extend(rows);
            }
        }
        for json in attachments {
            if let Ok(list) = serde_json::from_str::<Vec<crate::model::StoredAttachment>>(&json) {
                out.extend(list.into_iter().filter_map(|a| a.local_path).map(PathBuf::from));
            }
        }
        Ok(out)
    }

    /// Avatar files (contacts, groups, our profile): not message media, never expired.
    pub(super) fn referenced_avatars(&self) -> Result<HashSet<PathBuf>> {
        let db = self.db.borrow();
        let mut out = HashSet::new();
        for sql in ["SELECT avatar_path FROM contacts WHERE avatar_path IS NOT NULL", "SELECT avatar_path FROM groups WHERE avatar_path IS NOT NULL"] {
            let mut st = db.conn.prepare(sql)?;
            let rows: Vec<String> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            out.extend(rows.into_iter().map(PathBuf::from));
        }
        if let Some(p) = db.kv_get_json::<crate::model::Profile>("profile")?.and_then(|p| p.avatar_path) {
            out.insert(PathBuf::from(p));
        }
        Ok(out)
    }

    /// The path in the present data directory of a media file stored as `path`, when `path` was
    /// written for another one.
    fn path_here(&self, path: &str) -> Option<String> {
        let p = Path::new(path);
        let name = p.file_name()?;
        let folder = p.parent()?.file_name()?;
        let dir = [self.media_dir(), self.temp_media_dir()].into_iter().find(|d| d.file_name() == Some(folder))?;
        let here = dir.join(name);
        (here != p).then(|| here.to_string_lossy().into_owned())
    }

    /// Media paths are stored whole, and the data directory can move: iOS gives the app a new
    /// container path with every update. When it is not where it was, the stored paths are
    /// rewritten to where the files are now, and attachments whose file is gone go back to "not
    /// downloaded", so that they can be fetched again. Called when the database opens, and
    /// before anything deletes the files no path refers to.
    pub(super) fn adopt_data_dir(&self) -> Result<()> {
        let base = self.data_dir.to_string_lossy().into_owned();
        let db = self.db.borrow();
        if db.kv_get_json::<String>(KV_MEDIA_BASE)?.as_deref() == Some(base.as_str()) {
            return Ok(());
        }
        let tx = db.conn.unchecked_transaction()?;
        let (mut moved, mut gone) = (0, 0);
        for table in ["main.messages", "temp.messages", "main.scheduled_messages", "temp.scheduled_messages"] {
            // No temp tables outside the temporary mode.
            let Ok(mut st) = db.conn.prepare(&format!("SELECT id, attachments_json FROM {table} WHERE instr(attachments_json, '\"local_path\":\"') > 0")) else { continue };
            let rows: Vec<(String, String)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            // A scheduled message has no copy on the server to fetch.
            let fetchable = table.ends_with(".messages");
            for (id, json) in rows {
                let Ok(mut atts) = serde_json::from_str::<Vec<crate::model::StoredAttachment>>(&json) else { continue };
                let mut changed = false;
                for a in atts.iter_mut() {
                    if let Some(here) = a.local_path.as_deref().and_then(|p| self.path_here(p)) {
                        a.local_path = Some(here);
                        (changed, moved) = (true, moved + 1);
                    }
                    let lost = a.download_state == "done" && a.local_path.as_deref().is_some_and(|p| !crate::platform::fs::exists(p));
                    if fetchable && lost && a.cdn_id.is_some() {
                        a.local_path = None;
                        a.download_state = "pending".into();
                        (changed, gone) = (true, gone + 1);
                    }
                }
                if changed {
                    db.conn.execute(&format!("UPDATE {table} SET attachments_json = ?2 WHERE id = ?1"), rusqlite::params![id, serde_json::to_string(&atts)?])?;
                }
            }
        }
        for table in ["contacts", "groups"] {
            let mut st = db.conn.prepare(&format!("SELECT DISTINCT avatar_path FROM {table} WHERE avatar_path IS NOT NULL"))?;
            let paths: Vec<String> = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            for old in paths {
                let here = self.path_here(&old);
                if !crate::platform::fs::exists(here.as_deref().unwrap_or(&old)) {
                    // Without its id too: the next look at the profile fetches it again.
                    db.conn.execute(&format!("UPDATE {table} SET avatar_path = NULL, avatar_id = NULL WHERE avatar_path = ?1"), [&old])?;
                } else if let Some(here) = here {
                    db.conn.execute(&format!("UPDATE {table} SET avatar_path = ?2 WHERE avatar_path = ?1"), [&old, &here])?;
                }
            }
        }
        if let Some(mut profile) = db.kv_get_json::<crate::model::Profile>("profile")? {
            if let Some(old) = profile.avatar_path.take() {
                // Gone: fetched again with the profile (engine/contacts.rs).
                profile.avatar_path = Some(self.path_here(&old).unwrap_or(old)).filter(|p| crate::platform::fs::exists(p));
                db.kv_set_json("profile", &profile)?;
            }
        }
        db.kv_set_json(KV_MEDIA_BASE, &base)?;
        tx.commit()?;
        if moved + gone > 0 {
            log::info!("the data directory moved: {moved} media paths rewritten, {gone} files are gone");
        }
        Ok(())
    }

    /// [`Self::adopt_data_dir`] when the database opens: a failure does not keep the account
    /// closed (it is tried again before files are deleted).
    pub(super) fn adopt_data_dir_at_open(&self) {
        if let Err(e) = self.adopt_data_dir() {
            log::warn!("media paths: {e}");
        }
    }

    /// Deletes media files nothing references any more (a download that finished after its
    /// message disappeared, replaced avatars, ...).
    pub fn sweep_orphan_media(&self) -> Result<usize> {
        self.adopt_data_dir()?;
        let referenced = self.referenced_media()?;
        let now = crate::platform::time::now();
        let mut removed = 0;
        for dir in [self.media_dir(), self.temp_media_dir()] {
            let Ok(entries) = crate::platform::fs::read_dir(&dir) else { continue };
            for e in entries.flatten() {
                let p = e.path();
                let old_enough = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .map(|t| now.duration_since(t).unwrap_or_default() >= SWEEP_MIN_AGE)
                    .unwrap_or(false);
                if crate::platform::fs::is_file(&p) && old_enough && !referenced.contains(&p) {
                    let _ = crate::platform::fs::remove_file(&p);
                    removed += 1;
                }
            }
        }
        if removed > 0 {
            log::info!("removed {removed} unreferenced media files");
        }
        Ok(removed)
    }

    /// Whether another message (than `except`) still uses this file (forwarded copies share it).
    pub(super) fn media_shared(&self, path: &str, except: &str) -> bool {
        let needle = serde_json::to_string(path).unwrap_or_default();
        let needle = needle.trim_matches('"');
        self.db
            .borrow()
            .conn
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE id != ?1 AND instr(attachments_json, ?2) > 0",
                rusqlite::params![except, needle],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .unwrap_or(true)
    }

    /// Base64 of a decrypted media file (for the mobile app and the test bridge).
    pub async fn read_media_base64(&self, path: &str) -> Result<String> {
        let p = Path::new(path);
        if !self.is_own_media(p) {
            return Err(CoreError::invalid("not a media file of this app"));
        }
        Ok(b64(self.read_media_file(p).await?))
    }

    /// Encrypts files left by older versions. Unreferenced and too old files are removed by
    /// the media check (engine/retention.rs), run from the expiry loop.
    pub(super) async fn media_loop(self: std::rc::Rc<Self>) {
        match self.encrypt_legacy_media().await {
            Ok(0) => {}
            Ok(n) => log::info!("encrypted {n} media files left unencrypted by an older version"),
            Err(e) => log::warn!("media migration: {e}"),
        }
        if let Err(e) = self.forget_old_uploads(false) {
            log::warn!("old uploads: {e}");
        }
        // Recordings (engine/recordings.rs): finish interrupted ones, drop expired ones.
        loop {
            if let Err(e) = self.tidy_recordings().await {
                log::warn!("recordings: {e}");
            }
            crate::platform::rt::sleep(Duration::from_secs(600)).await;
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::path::{Path, PathBuf};

    use super::super::backup::test_support::{add_chat, core, message, sign_in, uuid, ME};
    use super::Inner;
    use crate::error::Result;
    use crate::model::{OutgoingAttachment, Profile, StoredAttachment};

    const PASSWORD: &str = "a password of the account";
    const VOICE: &[u8] = b"what was said";

    /// What the voice recorder of the apps sends.
    fn recording() -> OutgoingAttachment {
        let v = serde_json::json!({ "data_base64": crate::crypto::b64(VOICE), "file_name": "voice.m4a", "mime": "audio/mp4", "kind": "voice" });
        serde_json::from_value(v).unwrap()
    }

    /// A voice message sent from this device.
    async fn send_voice(i: &Inner, id: &str) -> Result<StoredAttachment> {
        let mut a = i.prepare_outgoing_attachment(id, 0, recording()).await?;
        (a.cdn_id, a.key, a.digest) = (Some("cdn".into()), Some("key".into()), Some("digest".into()));
        let mut m = message(id, "a", ME, "", vec![a.clone()]);
        m.outgoing = true;
        m.status = "sent".into();
        i.insert_message(m)?;
        Ok(a)
    }

    /// Makes every media file older than what the media check leaves alone.
    fn age(dir: &Path) {
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        for e in std::fs::read_dir(dir.join("media")).unwrap() {
            std::fs::File::options().write(true).open(e.unwrap().path()).unwrap().set_modified(old).unwrap();
        }
    }

    /// An account with two voice messages it sent, a scheduled one and avatars, closed.
    async fn account(dir: &Path) {
        let (core, _) = core(dir);
        core.run(|i| async move {
            sign_in(&i)?;
            i.lock_with_password(PASSWORD).await?;
            add_chat(&i, &uuid(9), "a")?;
            send_voice(&i, &uuid(1)).await?;
            send_voice(&i, &uuid(2)).await?;
            let kept = i.prepare_outgoing_attachment(&uuid(3), 0, recording()).await?;
            let (his, mine) = (i.media_dir().join("avatar-his.jpg"), i.media_dir().join("avatar-self.jpg"));
            i.write_media_file(&his, b"his".to_vec()).await?;
            i.write_media_file(&mine, b"mine".to_vec()).await?;
            let db = i.db.borrow();
            db.conn.execute(
                "INSERT INTO scheduled_messages (id, conversation_id, send_at, payload_json, attachments_json, created_at) VALUES ('s', 'a', 9000000000000, '{}', ?1, 0)",
                [serde_json::to_string(&vec![kept])?],
            )?;
            db.conn.execute("UPDATE contacts SET avatar_id = 'cdn', avatar_path = ?1", [his.to_string_lossy()])?;
            db.kv_set_json("profile", &Profile { avatar_path: Some(mine.to_string_lossy().into_owned()), ..Default::default() })?;
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
        age(dir);
    }

    fn voice(i: &Inner, id: &str) -> Result<StoredAttachment> {
        Ok(i.message_row(id)?.unwrap().attachments.remove(0))
    }

    /// An app update on iOS: the same files under another container path. A voice message sent
    /// before it still plays, and the media check does not take the files for unused ones.
    #[tokio::test]
    async fn media_stays_playable_when_the_data_directory_moves() {
        let root = tempfile::tempdir().unwrap();
        let (before, after) = (root.path().join("container-1"), root.path().join("container-2"));
        account(&before).await;
        std::fs::rename(&before, &after).unwrap();
        let (core, _) = core(&after);
        let (dest, dir) = (root.path().join("copy.m4a"), after.clone());
        core.run(move |i| async move {
            i.unlock(PASSWORD).await?;
            assert_eq!(i.run_media_check().await?.removed, 0, "files in use are not strays");
            for n in [1, 2] {
                let a = voice(&i, &uuid(n))?;
                assert_eq!(a.download_state, "done");
                i.export_media_file(Path::new(&a.local_path.unwrap()), &dest).await?;
                assert_eq!(std::fs::read(&dest).unwrap(), VOICE);
            }
            let mut others: Vec<PathBuf> = i.referenced_scheduled_media()?.into_iter().chain(i.referenced_avatars()?).collect();
            others.sort();
            assert_eq!(others.len(), 3);
            assert!(others.iter().all(|p| p.starts_with(&dir) && p.exists()), "{others:?}");
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// Files an earlier version deleted after such a move: the message offers the download again.
    #[tokio::test]
    async fn media_lost_to_an_earlier_move_can_be_downloaded_again() {
        let root = tempfile::tempdir().unwrap();
        let (before, after) = (root.path().join("container-1"), root.path().join("container-2"));
        account(&before).await;
        std::fs::rename(&before, &after).unwrap();
        for f in [format!("{}-0.m4a", uuid(1)), "avatar-his.jpg".into(), "avatar-self.jpg".into()] {
            std::fs::remove_file(after.join("media").join(f)).unwrap();
        }
        let (core, _) = core(&after);
        core.run(|i| async move {
            i.unlock(PASSWORD).await?;
            let (lost, kept) = (voice(&i, &uuid(1))?, voice(&i, &uuid(2))?);
            assert_eq!((lost.download_state.as_str(), lost.local_path), ("pending", None));
            assert_eq!((lost.cdn_id.as_deref(), lost.key.as_deref(), lost.digest.as_deref()), (Some("cdn"), Some("key"), Some("digest")));
            assert!(kept.local_path.is_some_and(|p| Path::new(&p).exists()));
            assert!(i.referenced_avatars()?.is_empty());
            let id: Option<String> = i.db.borrow().conn.query_row("SELECT avatar_id FROM contacts", [], |r| r.get(0))?;
            assert_eq!(id, None, "fetched again with the profile");
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }
}
