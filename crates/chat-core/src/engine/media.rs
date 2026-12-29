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

    /// Deletes media files nothing references any more (a download that finished after its
    /// message disappeared, replaced avatars, ...).
    pub fn sweep_orphan_media(&self) -> Result<usize> {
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
