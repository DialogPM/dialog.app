//! Moving attachments to and from the server in a way that survives a broken connection
//! (docs/API.md section 10).
//!
//! Uploads. A large file is sent in pieces; after a break the server is asked how much it holds
//! and the rest follows. No ciphertext is stored: the key, the IV and the upload's id are, and
//! they make the same bytes again (attachment_stream.rs). They are used for one content only
//! and are forgotten when the upload is complete, when the message is deleted, and after a day;
//! in the temporary mode they are only in memory. A server without this (`attachment_resumable`
//! in /v1/info, and no "upload" in its answer) and small files get one PUT, as always.
//!
//! Downloads. What arrived is kept, still encrypted as the server sent it, in the folder of the
//! media as `<attachment id>.down.part`, and the rest is asked for with a Range request. The
//! file begins with what it belongs to: the server's id and digest of the attachment, its size
//! and its ETag, the texts only as MACs. If anything of it is different, the download starts
//! again. Nothing is decrypted before the digest of the whole is right. The file goes when the
//! download ends either way, with its message, with the rest of the media, and otherwise after
//! [`KEEP_PARTIAL`], or when there are more than [`MAX_PARTIALS`] bytes of them (the media check,
//! engine/retention.rs, removes those that [`Inner::referenced_partials`] does not name).
//!
//! In the browser a file being written is in memory (platform/web/fs.rs) and is stored at each
//! break: a download goes on after a lost connection, also in a tab opened later, but one whose
//! tab was closed in the middle goes on from the last break only.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use hmac::Mac;
use serde::{Deserialize, Serialize};

use super::media::MediaReader;
use super::{retention, Inner};
use crate::api::{ApiErrorOrNet, AttachmentBody};
use crate::attachment_stream::{sealed_len, Sealer};
use crate::crypto::{self, b64, unb64, HmacSha256};
use crate::error::{Context, CoreError, ErrorCode, Result};
use crate::platform::fs;
use crate::util::now_ms;

/// Up to this size (encrypted) an attachment is sent whole: a break costs little.
const WHOLE_MAX: u64 = 1 << 20;
const FIRST_PIECE: usize = 1 << 20;
/// A piece that took less than this makes the next one larger.
const QUICK: Duration = Duration::from_secs(4);
/// Tries in a row that bring nothing before the transfer is left for later.
const MAX_IDLE_TRIES: u32 = 5;
/// A download that brings nothing for this long is asked for again.
const STALLED: Duration = Duration::from_secs(45);
/// New uploads for one file in one go, when the server no longer knows the one it had.
const MAX_UPLOAD_STARTS: usize = 3;
const UPLOAD_KEY: &str = "attachment_upload:";
const UPLOAD_KEEP_MS: i64 = 24 * 3600 * 1000;

const PARTIAL_SUFFIX: &str = ".down.part";
const PARTIAL_MAGIC: &[u8; 8] = b"DLGPART1";
/// Magic, MAC of what it is, MAC of the ETag, size (u64 LE).
const PARTIAL_HEADER: u64 = 8 + 32 + 32 + 8;
const KEEP_PARTIAL: Duration = Duration::from_secs(7 * 24 * 3600);
const MAX_PARTIALS: u64 = 300 << 20;
/// Received bytes are written, and the message looked at, this often.
const WRITE_PIECE: usize = 256 << 10;

/// An upload that can be continued.
#[derive(Clone, Serialize, Deserialize)]
struct Upload {
    id: String,
    /// base64
    key: String,
    iv: String,
    /// Length of the content, and with its padding: the same key never encrypts another one.
    len: u64,
    padded: u64,
    created_at: i64,
}

#[derive(Default)]
pub struct Runtime {
    /// Attachments being downloaded, and how far (0 to 1).
    running: RefCell<HashMap<String, f32>>,
    /// (message, attachment) whose download the connection interrupted.
    interrupted: RefCell<HashSet<(String, String)>>,
    resuming: Cell<bool>,
    /// By attachment id, as stored under [`UPLOAD_KEY`].
    uploads: RefCell<HashMap<String, Upload>>,
    /// An upload moved forward (engine/send.rs: the attempt does not count as a failed one).
    pub(super) advanced: Cell<bool>,
}

impl Runtime {
    /// For another account, or none.
    pub(super) fn clear(&self) {
        self.interrupted.borrow_mut().clear();
        self.uploads.borrow_mut().clear();
    }
}

/// Marks a download as running until dropped, also when its task is stopped.
struct Running<'a>(&'a Runtime, &'a str);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.running.borrow_mut().remove(self.1);
    }
}

/// What the message needs to say about an attachment on the server.
pub(super) struct Uploaded {
    pub cdn_id: String,
    pub key: String,
    pub digest: String,
}

enum Sent {
    /// The digest of what the server holds, whole.
    Whole([u8; 32]),
    /// The server no longer has this upload.
    Lost,
    /// The message was deleted meanwhile.
    Unwanted,
}

/// A failure after which asking again can help: the network's, or a passing one of the server.
fn may_pass(e: &CoreError) -> bool {
    e.is_network() || e.code == ErrorCode::RateLimited
}

fn mac(key: &[u8; 32], label: &str, parts: &[&str]) -> [u8; 32] {
    let mut m = <HmacSha256 as Mac>::new_from_slice(key).expect("any key size");
    m.update(label.as_bytes());
    for p in parts {
        m.update(&(p.len() as u64).to_le_bytes());
        m.update(p.as_bytes());
    }
    m.finalize().into_bytes().into()
}

/// A download that is not complete, or not checked yet: ciphertext only.
pub(super) struct Partial {
    path: PathBuf,
    file: fs::File,
    etag: [u8; 32],
    /// Size of the whole; 0 when the server did not say.
    total: u64,
    got: u64,
    /// Some of it is from an earlier answer of the server.
    pub(super) resumed: bool,
}

impl Partial {
    /// The one stored at `path`, if it is of `of`.
    fn find(path: &Path, of: [u8; 32]) -> Option<Self> {
        let mut file = fs::OpenOptions::new().read(true).write(true).open(path).ok()?;
        let mut head = [0u8; PARTIAL_HEADER as usize];
        file.read_exact(&mut head).ok()?;
        let total = u64::from_le_bytes(head[72..80].try_into().expect("8 bytes"));
        let got = file.seek(SeekFrom::End(0)).ok()?.checked_sub(PARTIAL_HEADER)?;
        let good = &head[..8] == PARTIAL_MAGIC && head[8..40] == of && total > 0 && (1..=total).contains(&got);
        good.then(|| Self { path: path.to_path_buf(), file, etag: head[40..72].try_into().expect("32 bytes"), total, got, resumed: true })
    }

    fn create(path: &Path, of: [u8; 32], etag: [u8; 32], total: u64) -> Result<Self> {
        let mut file = fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(path)?;
        crate::platform::restrict_to_owner(path);
        file.write_all(PARTIAL_MAGIC)?;
        file.write_all(&of)?;
        file.write_all(&etag)?;
        file.write_all(&total.to_le_bytes())?;
        Ok(Self { path: path.to_path_buf(), file, etag, total, got: 0, resumed: false })
    }

    fn write(&mut self, data: &[u8]) -> Result<()> {
        if let Err(e) = self.file.write_all(data) {
            // Part of it may be there: `got` has to tell the truth.
            let _ = self.file.set_len(PARTIAL_HEADER + self.got);
            let _ = self.file.seek(SeekFrom::End(0));
            return Err(e.into());
        }
        self.got += data.len() as u64;
        Ok(())
    }

    fn whole(&self) -> bool {
        self.total > 0 && self.got == self.total
    }

    fn fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { (self.got as f64 / self.total as f64).min(1.0) as f32 }
    }

    /// Whether an answer from byte `got` on belongs to the same object.
    fn continued_by(&self, body: &AttachmentBody, etag: &[u8; 32]) -> bool {
        body.start == self.got && body.total == Some(self.total) && *etag == self.etag
    }

    fn remove(self) {
        let path = self.path.clone();
        drop(self);
        let _ = fs::remove_file(path);
    }

    /// All of the ciphertext, not checked.
    pub(super) fn read(&mut self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(self.got as usize);
        self.file.seek(SeekFrom::Start(PARTIAL_HEADER))?;
        self.file.read_to_end(&mut out)?;
        Ok(out)
    }

    /// Checks the whole and writes it decrypted, as media at rest, to `dest`; nothing is there
    /// unless it was right.
    pub(super) fn open_into(&mut self, dest: &Path, key: &[u8], digest: &[u8], size: u64, master: &[u8; 32]) -> Result<()> {
        let part = dest.with_extension("part");
        let done = (|| {
            let out = std::io::BufWriter::with_capacity(1 << 20, fs::File::create(&part)?);
            crate::platform::restrict_to_owner(&part);
            let out = crate::attachment_stream::open(&mut self.file, PARTIAL_HEADER, self.got, key, digest, size, master, out)?;
            drop(out.into_inner().map_err(|e| e.into_error())?);
            fs::rename(&part, dest)?;
            Ok(())
        })();
        if done.is_err() {
            let _ = fs::remove_file(&part);
        }
        done
    }
}

impl Inner {
    // --- uploads --------------------------------------------------------------

    fn kept_upload(&self, att_id: &str) -> Option<Upload> {
        let kept = self.transfers.uploads.borrow().get(att_id).cloned();
        kept.or_else(|| self.db.borrow().kv_get_json(&format!("{UPLOAD_KEY}{att_id}")).ok().flatten())
            .filter(|u| (0..UPLOAD_KEEP_MS).contains(&(now_ms() - u.created_at)))
    }

    /// Whether some of this attachment may be on the server already.
    pub(super) fn upload_begun(&self, att_id: &str) -> bool {
        self.kept_upload(att_id).is_some()
    }

    fn keep_upload(&self, att_id: &str, u: &Upload) -> Result<()> {
        self.transfers.uploads.borrow_mut().insert(att_id.to_string(), u.clone());
        if !self.temporary_mode() {
            self.db.borrow().kv_set_json(&format!("{UPLOAD_KEY}{att_id}"), u)?;
        }
        Ok(())
    }

    fn forget_upload(&self, att_id: &str) {
        self.transfers.uploads.borrow_mut().remove(att_id);
        if let Err(e) = self.db.borrow().kv_delete(&format!("{UPLOAD_KEY}{att_id}")) {
            log::warn!("forget upload: {e}");
        }
    }

    /// Forgets the uploads the server no longer has; all of the stored ones with `all`.
    pub(super) fn forget_old_uploads(&self, all: bool) -> Result<()> {
        let keys: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT key FROM kv WHERE substr(key, 1, ?1) = ?2")?;
            let rows = st.query_map(rusqlite::params![UPLOAD_KEY.len() as i64, UPLOAD_KEY], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for key in keys {
            if all || self.kept_upload(&key[UPLOAD_KEY.len()..]).is_none() {
                self.db.borrow().kv_delete(&key)?;
            }
        }
        Ok(())
    }

    fn message_wanted(&self, message_id: &str) -> Result<bool> {
        Ok(self.message_row(message_id)?.is_some_and(|r| !r.deleted))
    }

    /// Encrypts and uploads a media file (its first `size` bytes, when given). With `of`, the
    /// message and attachment it is for, an interrupted upload goes on the next time; None when
    /// that message was deleted meanwhile.
    pub(super) async fn upload_media(&self, path: &Path, size: Option<u64>, of: Option<(&str, &str)>) -> Result<Option<Uploaded>> {
        self.upload_media_for(path, size, of, None).await
    }

    /// [`Self::upload_media`]; `ttl`: seconds the server keeps the file.
    pub(super) async fn upload_media_for(
        &self,
        path: &Path,
        size: Option<u64>,
        of: Option<(&str, &str)>,
        ttl: Option<i64>,
    ) -> Result<Option<Uploaded>> {
        let len = self.open_media(path)?.len().min(size.unwrap_or(u64::MAX));
        let padded = crypto::padded_attachment_size(len as usize, self.max_attachment_bytes()) as u64;
        let total = sealed_len(padded);
        let known: Option<bool> = self.db.borrow().kv_get_json("attachment_resumable")?;
        let resumable = total > WHOLE_MAX && known.unwrap_or(false);
        let api = self.session()?.api.clone();
        for _ in 0..MAX_UPLOAD_STARTS {
            let kept = of.filter(|_| resumable).and_then(|(_, a)| self.kept_upload(a)).filter(|u| u.len == len && u.padded == padded);
            let begun = kept.is_some();
            let up = match kept {
                Some(u) => u,
                None => {
                    let (id, in_pieces) = api
                        .create_attachment(total, "message", resumable, ttl)
                        .await
                        .map_err(|e| e.context("creating the attachment (POST /v1/attachments)"))?;
                    let up = Upload {
                        id,
                        key: b64(crypto::random_bytes::<64>()),
                        iv: b64(crypto::random_bytes::<16>()),
                        len,
                        padded,
                        created_at: now_ms(),
                    };
                    if !in_pieces {
                        // An older server, or a small file.
                        let digest = self.send_whole(path, &up).await.map_err(|e| e.context("uploading the attachment (PUT /v1/attachments)"))?;
                        return Ok(Some(Uploaded { cdn_id: up.id, key: up.key, digest: b64(digest) }));
                    }
                    // Before the first byte goes: the key must be there to go on.
                    if let Some((_, a)) = of {
                        self.keep_upload(a, &up)?;
                    }
                    up
                }
            };
            let sent = self.send_pieces(path, &up, begun, of).await.map_err(|e| e.context("uploading the attachment (PUT /v1/attachments)"))?;
            match sent {
                // What is kept goes once the message has its pointer (`upload_done`).
                Sent::Whole(digest) => return Ok(Some(Uploaded { cdn_id: up.id, key: up.key, digest: b64(digest) })),
                Sent::Unwanted => {
                    if let Some((_, a)) = of {
                        self.forget_upload(a);
                    }
                    let _ = api.cancel_upload(&up.id).await;
                    return Ok(None);
                }
                Sent::Lost => {
                    log::info!("the server no longer has the upload: starting again");
                    if let Some((_, a)) = of {
                        self.forget_upload(a);
                    }
                }
            }
        }
        // Not progress, whatever arrived: it was for nothing each time.
        self.transfers.advanced.set(false);
        Err(CoreError::internal("the server does not keep the upload"))
    }

    pub(super) fn upload_done(&self, att_id: &str) {
        self.forget_upload(att_id);
    }

    fn sealer(&self, path: &Path, up: &Upload) -> Result<Sealer<MediaReader>> {
        Sealer::new(&unb64(&up.key)?, &unb64(&up.iv)?, self.open_media(path)?, up.len, up.padded)
    }

    /// One PUT, encrypted while it is sent. In the browser the body is made first: its
    /// requests take no stream.
    async fn send_whole(&self, path: &Path, up: &Upload) -> Result<[u8; 32]> {
        let api = self.session()?.api.clone();
        let (total, mut sealer) = (sealed_len(up.padded), self.sealer(path, up)?);
        #[cfg(not(target_arch = "wasm32"))]
        if total > WHOLE_MAX {
            use std::sync::{Arc, Mutex};
            let sealer = Arc::new(Mutex::new(sealer));
            let source = sealer.clone();
            let body = futures_util::stream::try_unfold((), move |()| {
                let source = source.clone();
                async move {
                    let piece = tokio::task::spawn_blocking(move || source.lock().unwrap().next(256 << 10))
                        .await
                        .map_err(std::io::Error::other)?
                        .map_err(|e| std::io::Error::other(e.to_string()))?;
                    Ok::<_, std::io::Error>((!piece.is_empty()).then(|| (bytes::Bytes::from(piece), ())))
                }
            });
            api.put_attachment(&up.id, reqwest::Body::wrap_stream(body), total).await?;
            let digest = sealer.lock().unwrap().digest();
            return digest.ok_or_else(|| CoreError::internal("the server did not take the whole attachment"));
        }
        let (body, digest) = crate::platform::rt::spawn_blocking(move || sealer.next(total as usize).map(|b| (b, sealer.digest()))).await.ctx("encrypt task")??;
        api.put_attachment(&up.id, body.into(), total).await?;
        digest.ok_or_else(|| CoreError::internal("the attachment was not read to its end"))
    }

    async fn send_pieces(&self, path: &Path, up: &Upload, begun: bool, of: Option<(&str, &str)>) -> Result<Sent> {
        let api = self.session()?.api.clone();
        let total = sealed_len(up.padded);
        // The ciphertext from `base` on that was made and is not known to be on the server.
        let mut sealer = self.sealer(path, up)?;
        let (mut base, mut made) = (0u64, Vec::new());
        // How much the server holds; None: to be asked.
        let mut held = (!begun).then_some(0u64);
        let (mut size, mut smallest, mut largest) = (FIRST_PIECE, FIRST_PIECE, FIRST_PIECE);
        let mut idle = 0;
        'pieces: loop {
            if let Some((message, _)) = of {
                if !self.message_wanted(message)? {
                    return Ok(Sent::Unwanted);
                }
            }
            let failed = 'step: {
                if held.is_none() || smallest == largest {
                    match api.upload_status(&up.id).await {
                        Ok(s) if s.piece_min == 0 || s.piece_max < s.piece_min || s.received > total => return Ok(Sent::Lost),
                        Ok(s) => {
                            // At most what is held in memory here anyway.
                            largest = s.piece_max.min(4 << 20).max(s.piece_min) as usize;
                            smallest = s.piece_min as usize;
                            size = size.clamp(smallest, largest);
                            held = Some(if s.complete { total } else { s.received });
                        }
                        Err(e) => break 'step e,
                    }
                }
                let at = held.expect("known now");
                if at < base {
                    sealer = self.sealer(path, up)?;
                    base = 0;
                    made.clear();
                }
                (sealer, made) = crate::platform::rt::spawn_blocking(move || -> Result<_> {
                    let ready = (at - base).min(made.len() as u64);
                    made.drain(..ready as usize);
                    sealer.skip(at - base - ready)?;
                    if made.len() < size {
                        made.extend(sealer.next(size - made.len())?);
                    }
                    Ok((sealer, made))
                })
                .await
                .ctx("encrypt task")??;
                base = at;
                if at == total {
                    let digest = sealer.digest().ok_or_else(|| CoreError::internal("the attachment was not read to its end"))?;
                    match api.complete_upload(&up.id, &digest).await {
                        Ok(()) => return Ok(Sent::Whole(digest)),
                        Err(e) => break 'step e,
                    }
                }
                let n = size.min(made.len());
                let begun = crate::platform::rt::Instant::now();
                match api.upload_piece(&up.id, at, bytes::Bytes::copy_from_slice(&made[..n])).await {
                    Ok(received) if received == at + n as u64 => {
                        held = Some(received);
                        idle = 0;
                        self.transfers.advanced.set(true);
                        if n == size && begun.elapsed() < QUICK {
                            size = (size * 2).min(largest);
                        }
                        continue 'pieces;
                    }
                    Ok(_) => return Ok(Sent::Lost),
                    Err(e) => break 'step e,
                }
            };
            idle += 1;
            let error = match failed {
                // Something else than expected is held: the answer to a piece was lost.
                ApiErrorOrNet::Api(e) if e.code == "offset_mismatch" => {
                    held = None;
                    if idle < MAX_IDLE_TRIES {
                        continue;
                    }
                    CoreError::from(e)
                }
                // Expired, cancelled, not whole or not known.
                ApiErrorOrNet::Api(e) if matches!(e.status.as_u16(), 400 | 403 | 404 | 409 | 410 | 413) => {
                    log::info!("upload refused: {} {}", e.status, e.code);
                    return Ok(Sent::Lost);
                }
                e => e.into(),
            };
            // Offline: the outbox waits for the connection and starts here again.
            let offline = error.is_network() && self.conn_state.get() != super::net::ConnState::Online;
            if offline || idle >= MAX_IDLE_TRIES || !may_pass(&error) {
                return Err(error);
            }
            log::info!("upload broke off after {} of {total} bytes: {error}", held.unwrap_or(base));
            held = None;
            size = (size / 2).max(smallest);
            crate::platform::rt::sleep(Duration::from_secs(1 << idle)).await;
        }
    }

    // --- downloads ------------------------------------------------------------

    fn partial_path(&self, att_id: &str) -> PathBuf {
        self.attachment_dir().join(format!("{att_id}{PARTIAL_SUFFIX}"))
    }

    /// What is left of the transfers of an attachment that is no longer wanted.
    pub(super) fn drop_transfers(&self, att_id: &str) {
        // The id of a received message's attachment is made here (`stored_from_pointer`), but
        // from the message's id.
        if att_id.is_empty() || !att_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return;
        }
        for dir in [self.media_dir(), self.temp_media_dir()] {
            let _ = fs::remove_file(dir.join(format!("{att_id}{PARTIAL_SUFFIX}")));
        }
        self.forget_upload(att_id);
    }

    /// How far the download of an attachment is.
    pub(super) fn download_progress(&self, att_id: &str) -> Option<f32> {
        self.transfers.running.borrow().get(att_id).copied()
    }

    /// Takes note of the progress; it never goes back. Shown in steps of 5%.
    fn note_progress(&self, message_id: &str, att_id: &str, now: f32) {
        let step = |p: f32| (p * 20.0) as u32;
        let shown = {
            let mut running = self.transfers.running.borrow_mut();
            let Some(p) = running.get_mut(att_id) else { return };
            let before = *p;
            *p = p.max(now);
            step(*p) > step(before)
        };
        if shown {
            self.emit_message(message_id, false);
        }
    }

    /// Runs `download` unless this attachment is being downloaded already.
    pub(super) async fn as_download<T>(&self, att_id: &str, download: impl std::future::Future<Output = Result<T>>) -> Option<Result<T>> {
        if self.transfers.running.borrow().contains_key(att_id) {
            return None;
        }
        self.transfers.running.borrow_mut().insert(att_id.to_string(), 0.0);
        let _running = Running(&self.transfers, att_id);
        Some(download.await)
    }

    /// Remembers a download the network interrupted, for [`Self::resume_downloads`].
    pub(super) fn note_interrupted(&self, message_id: &str, att_id: &str, e: &CoreError) {
        if may_pass(e) {
            self.transfers.interrupted.borrow_mut().insert((message_id.to_string(), att_id.to_string()));
        }
    }

    fn partial_of(&self, cdn_id: &str, digest: &str) -> Result<[u8; 32]> {
        Ok(mac(&self.media_key()?, "partial download", &[cdn_id, digest]))
    }

    /// Takes the progress of an earlier try over, so that it does not start from 0 again.
    pub(super) fn show_earlier_progress(&self, att_id: &str, cdn_id: &str, digest: &str) -> Result<()> {
        if let Some(p) = Partial::find(&self.partial_path(att_id), self.partial_of(cdn_id, digest)?) {
            self.transfers.running.borrow_mut().insert(att_id.to_string(), p.fraction());
        }
        Ok(())
    }

    /// Downloads an attachment, or the rest of it: the ciphertext, whole but not checked. On an
    /// error what arrived is kept for the next time, unless the server does not have it.
    pub(super) async fn fetch_attachment(&self, message_id: &str, att_id: &str, cdn_id: &str, digest: &str, max: u64) -> Result<Partial> {
        let path = self.partial_path(att_id);
        let of = self.partial_of(cdn_id, digest)?;
        let mut partial = Partial::find(&path, of);
        let mut idle = 0;
        loop {
            if partial.as_ref().is_some_and(Partial::whole) {
                return Ok(partial.expect("checked"));
            }
            let before = partial.as_ref().map_or(0, |p| p.got);
            let result = self.fetch_more(message_id, att_id, cdn_id, max, &path, of, &mut partial).await;
            let error = match result {
                Ok(true) => return partial.ok_or_else(|| CoreError::internal("empty download")),
                Ok(false) => CoreError::network("the server did not send the whole attachment"),
                Err(e) => e,
            };
            if let Some(p) = &mut partial {
                // Also stores it, in the browser.
                p.file.flush()?;
                p.resumed = true;
            }
            idle = if partial.as_ref().map_or(0, |p| p.got) > before { 0 } else { idle + 1 };
            if !may_pass(&error) || idle >= MAX_IDLE_TRIES {
                // Also when the message, or everything, was deleted meanwhile.
                let gone = matches!(error.code, ErrorCode::NotFound | ErrorCode::Gone | ErrorCode::PayloadTooLarge) || !self.message_wanted(message_id).unwrap_or(false);
                if let Some(p) = partial.filter(|p| gone || p.total == 0) {
                    p.remove();
                }
                return Err(error);
            }
            log::info!("download of {att_id} broke off at {} bytes: {error}", partial.as_ref().map_or(0, |p| p.got));
            crate::platform::rt::sleep(Duration::from_secs(1 << idle)).await;
        }
    }

    /// One request. Ok(true): the server sent all of it.
    #[allow(clippy::too_many_arguments)]
    async fn fetch_more(&self, message_id: &str, att_id: &str, cdn_id: &str, max: u64, path: &Path, of: [u8; 32], partial: &mut Option<Partial>) -> Result<bool> {
        let api = self.session()?.api.clone();
        // Without its size there is no telling whether the rest belongs to it.
        let from = partial.as_ref().filter(|p| p.total > 0).map_or(0, |p| p.got);
        let etag_of = |b: &AttachmentBody| -> Result<[u8; 32]> { Ok(mac(&self.media_key()?, "etag", &[b.etag.as_deref().unwrap_or("")])) };
        let mut body = match api.attachment_from(cdn_id, from).await {
            Ok(b) => b,
            // Nothing there to go on with: another object, or a shorter one.
            Err(ApiErrorOrNet::Api(e)) if from > 0 && e.status.as_u16() == 416 => {
                log::info!("attachment {att_id} changed on the server: from the beginning");
                *partial = None;
                api.attachment_from(cdn_id, 0).await?
            }
            Err(e) => return Err(e.into()),
        };
        let mut etag = etag_of(&body)?;
        if body.start > 0 && !partial.as_ref().is_some_and(|p| p.continued_by(&body, &etag)) {
            log::info!("attachment {att_id} changed on the server: from the beginning");
            body = api.attachment_from(cdn_id, 0).await?;
            etag = etag_of(&body)?;
        }
        if body.total.is_some_and(|t| t > max) {
            return Err(CoreError::new(ErrorCode::PayloadTooLarge, "attachment too large"));
        }
        if body.start == 0 {
            // The first time, or a server that sends it all whatever is asked.
            *partial = None;
            *partial = Some(Partial::create(path, of, etag, body.total.unwrap_or(0))?);
        }
        let p = partial.as_mut().expect("there by now");
        let limit = if p.total > 0 { p.total } else { max };
        let mut buf: Vec<u8> = Vec::with_capacity(WRITE_PIECE);
        loop {
            let next = match crate::platform::rt::timeout(STALLED, body.chunks.next()).await {
                Ok(Ok(chunk)) => Ok(chunk),
                Ok(Err(e)) => Err(CoreError::from(ApiErrorOrNet::from(e))),
                Err(_) => Err(CoreError::network("the download stalled")),
            };
            if let Ok(Some(chunk)) = &next {
                buf.extend_from_slice(chunk);
                if p.got + buf.len() as u64 > limit {
                    return Err(CoreError::new(ErrorCode::PayloadTooLarge, "attachment too large"));
                }
                if buf.len() < WRITE_PIECE {
                    continue;
                }
            }
            // What arrived before a break counts.
            p.write(&buf)?;
            buf.clear();
            match next? {
                None => return Ok(p.total == 0 || p.whole()),
                Some(_) => {
                    if !self.message_wanted(message_id)? {
                        return Err(CoreError::not_found("message not found"));
                    }
                    self.note_progress(message_id, att_id, p.fraction());
                    // Lets the rest of the engine run between pieces.
                    crate::platform::rt::sleep(Duration::ZERO).await;
                }
            }
        }
    }

    /// Ends a download: its ciphertext is not needed any more, or not good.
    pub(super) fn drop_partial(&self, partial: Partial) {
        partial.remove();
    }

    /// The files of interrupted downloads that may still be continued (see the module docs).
    pub(super) fn referenced_partials(&self) -> Result<HashSet<PathBuf>> {
        let now = crate::platform::time::now();
        let mut found = Vec::new();
        for dir in [self.media_dir(), self.temp_media_dir()] {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let Some(att_id) = name.strip_suffix(PARTIAL_SUFFIX) else { continue };
                let Ok(m) = e.metadata() else { continue };
                let age = m.modified().map(|t| now.duration_since(t).unwrap_or_default()).unwrap_or_default();
                if age < KEEP_PARTIAL && self.partial_message(att_id)?.is_some() {
                    found.push((age, m.len(), e.path()));
                }
            }
        }
        // The newest first.
        found.sort();
        let mut left = MAX_PARTIALS;
        let fits = |(_, len, path): (Duration, u64, PathBuf)| {
            left = left.checked_sub(len)?;
            Some(path)
        };
        Ok(found.into_iter().map_while(fits).collect())
    }

    /// The message an interrupted download is for, if it still wants the attachment.
    fn partial_message(&self, att_id: &str) -> Result<Option<super::messages::MessageRow>> {
        let Some((message_id, _)) = att_id.rsplit_once('-') else { return Ok(None) };
        let wants = |a: &crate::model::StoredAttachment| a.id == att_id && a.download_state != "done" && !retention::is_expired(a) && a.key.is_some();
        Ok(self.message_row(message_id)?.filter(|r| !r.deleted && r.attachments.iter().any(wants)))
    }

    /// Downloads the app was closed in the middle of are not running any more.
    pub(super) fn reset_stuck_downloads(&self) -> Result<()> {
        let ids: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT id FROM messages WHERE instr(attachments_json, '\"downloading\"') > 0")?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for id in ids {
            let Some(mut row) = self.message_row(&id)? else { continue };
            let mut stuck = false;
            for a in row.attachments.iter_mut().filter(|a| a.download_state == "downloading") {
                if self.transfers.running.borrow().contains_key(&a.id) {
                    continue;
                }
                a.download_state = "pending".into();
                stuck = true;
                self.transfers.interrupted.borrow_mut().insert((id.clone(), a.id.clone()));
            }
            if stuck {
                self.update_attachments(&id, &row.attachments)?;
                self.emit_message(&id, false);
            }
        }
        Ok(())
    }

    /// Goes on with the interrupted downloads, one after the other (the connection is back).
    pub(super) fn resume_downloads(self: &Rc<Self>) {
        if self.transfers.resuming.replace(true) {
            return;
        }
        let me = self.clone();
        crate::platform::rt::spawn_local(async move {
            let mut waiting = std::mem::take(&mut *me.transfers.interrupted.borrow_mut());
            for path in me.referenced_partials().unwrap_or_default() {
                let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
                let att_id = name.trim_end_matches(PARTIAL_SUFFIX);
                if let Some((message_id, _)) = att_id.rsplit_once('-') {
                    waiting.insert((message_id.to_string(), att_id.to_string()));
                }
            }
            for (message_id, att_id) in waiting {
                // View-once media comes only when it is opened (engine/view_once.rs).
                let wanted = me.partial_message(&att_id).ok().flatten().is_some_and(|r| r.view_once == 0);
                if wanted {
                    if let Err(e) = me.download_attachment(&message_id, &att_id).await {
                        log::info!("download of {att_id} not finished: {e}");
                    }
                }
            }
            me.transfers.resuming.set(false);
        });
    }
}

#[cfg(test)]
#[path = "attachment_transfer_tests.rs"]
mod tests;
