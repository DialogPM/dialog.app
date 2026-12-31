//! Attachment preparation, encrypted upload and download.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use image::GenericImageView;

use super::{retention, Inner};
use crate::content::{AttachmentPointer, AvatarRef};
use crate::crypto::{self, b64, unb64};
use crate::error::{Context, CoreError, ErrorCode, Result};
use crate::model::{OutgoingAttachment, StoredAttachment};
use crate::{media_scrub, sanitize};

/// Local upper bound; the server may enforce a lower one.
const MAX_ATTACHMENT: usize = 100 * 1024 * 1024;
const AVATAR_DIM: u32 = 512;
/// Most the video thumbnails of one message take together. They travel inside the message
/// (and its vault copy), which the server limits to 256 KiB with the text: a message of many
/// videos goes without a picture for the last ones instead of not going at all.
const VIDEO_THUMBS_MAX: usize = 96 * 1024;

fn is_video(a: &StoredAttachment) -> bool {
    a.kind == "video" || a.mime.starts_with("video/")
}

/// The thumbnails a message leaves with: none on view-once media, and for videos as many as
/// fit in `VIDEO_THUMBS_MAX`. View-once media is no video message either: it is opened from its
/// placeholder, never shown in the chat.
pub(super) fn limit_thumbnails(atts: &mut [StoredAttachment], view_once: bool) {
    let mut left = VIDEO_THUMBS_MAX;
    for a in atts.iter_mut() {
        let len = a.thumbnail.as_ref().map_or(0, |t| t.len());
        a.note &= !view_once;
        if view_once || (is_video(a) && len > left) {
            a.thumbnail = None;
        } else if is_video(a) {
            left -= len;
        }
    }
}

pub(super) fn safe_extension(file_name: &str, mime: &str) -> String {
    let from_name = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()));
    from_name
        .or_else(|| mime_guess::get_mime_extensions_str(mime).and_then(|v| v.first()).map(|e| e.to_string()))
        .unwrap_or_else(|| "bin".into())
}

/// A file name from someone else: no path, no characters that are special in file systems,
/// no invisible / bidi characters (which could make "x\u{202E}fdp.exe" look like "xexe.pdf").
pub(super) fn sanitize_file_name(name: &str) -> String {
    let base = Path::new(name).file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let cleaned: String = base
        .chars()
        .filter(|c| !sanitize::is_invisible_format_char(*c))
        .map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c })
        .take(200)
        .collect();
    if cleaned.trim().is_empty() {
        "file".into()
    } else {
        cleaned
    }
}

/// The file name with the extension of `mime` (after a photo was re-encoded).
fn with_extension_for(file_name: &str, mime: &str) -> String {
    let ext = match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        _ => return file_name.to_string(),
    };
    let stem = Path::new(file_name).file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("image");
    format!("{stem}.{ext}")
}

fn resize_avatar(bytes: &[u8]) -> Result<Vec<u8>> {
    let img = image::load_from_memory(bytes).map_err(|e| CoreError::invalid(format!("not an image: {e}")))?;
    let (w, h) = img.dimensions();
    // Center-crop to a square, then downscale.
    let side = w.min(h);
    let cropped = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let resized = cropped.resize_exact(AVATAR_DIM.min(side), AVATAR_DIM.min(side), image::imageops::FilterType::Lanczos3);
    let mut out = Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)
        .encode_image(&resized.to_rgb8())
        .map_err(|e| CoreError::internal(e.to_string()))?;
    Ok(out.into_inner())
}

fn metadata_error() -> CoreError {
    CoreError::new(
        ErrorCode::MediaMetadata,
        "The details hidden in this photo or video (such as where and when it was made) could not be removed, so it was not sent. To send it unchanged, send it as a file.",
    )
}

/// A video without its metadata (crate::media_scrub), or an error: never the original.
async fn clean_video(mut data: Vec<u8>) -> Result<Vec<u8>> {
    crate::platform::rt::spawn_blocking(move || media_scrub::clean_video(&mut data).then_some(data))
        .await
        .ctx("video task")?
        .ok_or_else(metadata_error)
}

impl Inner {
    fn media_path(&self, name: &str) -> PathBuf {
        self.media_dir().join(name)
    }

    /// Reads an attachment the user is about to send and stores it as it goes.
    ///
    /// Photos and videos lose their metadata here, whatever app or path they come from; one it
    /// cannot be removed from is refused ([`ErrorCode::MediaMetadata`]). Only what the user sends
    /// as a file (kind "file") goes as it is: that is the choice of the exact original.
    pub async fn prepare_outgoing_attachment(
        &self,
        message_id: &str,
        index: usize,
        a: OutgoingAttachment,
    ) -> Result<StoredAttachment> {
        let bytes = match (&a.path, &a.data_base64) {
            (Some(p), _) => {
                let meta = crate::platform::afs::metadata(p).await?;
                if meta.len() as usize > MAX_ATTACHMENT {
                    return Err(CoreError::new(ErrorCode::PayloadTooLarge, "file is larger than 100 MB"));
                }
                // One of our own media files (a recording, engine/recordings.rs) is encrypted
                // at rest: its content is what is sent.
                if self.is_own_media(Path::new(p)) {
                    self.read_media_file(Path::new(p)).await?
                } else {
                    crate::platform::afs::read(p).await?
                }
            }
            (None, Some(d)) => {
                let d = d.split_once("base64,").map(|(_, rest)| rest).unwrap_or(d);
                unb64(d)?
            }
            (None, None) => return Err(CoreError::invalid("attachment has no data")),
        };
        if bytes.is_empty() {
            return Err(CoreError::invalid("attachment is empty"));
        }
        if bytes.len() > MAX_ATTACHMENT {
            return Err(CoreError::new(ErrorCode::PayloadTooLarge, "file is larger than 100 MB"));
        }
        let mut mime = if a.mime.is_empty() {
            mime_guess::from_path(&a.file_name).first_or_octet_stream().to_string()
        } else {
            a.mime.clone()
        };
        let mut kind = match a.kind.as_str() {
            "image" | "video" | "voice" | "file" => a.kind.clone(),
            _ => "file".into(),
        };
        let mut data = bytes;
        let (mut width, mut height, mut thumbnail) = (a.width, a.height, None);
        let mut file_name = sanitize_file_name(&a.file_name);
        if kind == "image" {
            // Never the original bytes: metadata (EXIF GPS, ...) is removed here, in both
            // qualities (engine/media_settings.rs).
            let high = a.hd.unwrap_or_else(|| self.send_high_quality());
            let processed = crate::platform::rt::spawn_blocking(move || {
                let mut data = data;
                let p = sanitize::process_outgoing_image_q(&data, high);
                let clean = p.is_some() || media_scrub::clean_heif(&mut data);
                (data, p, clean)
            })
            .await
            .ctx("image task")?;
            match processed {
                (_, Some(p), _) => {
                    data = p.bytes;
                    if p.mime != mime {
                        file_name = with_extension_for(&file_name, &p.mime);
                    }
                    mime = p.mime;
                    width = Some(p.width as i64);
                    height = Some(p.height as i64);
                    thumbnail = Some(p.thumbnail);
                }
                // HEIC and AVIF cannot be decoded here, nor by every app: sent as a plain file,
                // without their metadata.
                (cleaned, None, true) => {
                    data = cleaned;
                    kind = "file".into();
                }
                (_, None, false) => return Err(metadata_error()),
            }
        }
        if kind == "video" {
            data = clean_video(data).await?;
        }
        if let Some(frame) = a.thumbnail.filter(|_| kind == "video") {
            // The UI's frame, made again here; without a usable one the video goes without.
            thumbnail = crate::platform::rt::spawn_blocking(move || sanitize::video_thumbnail(&frame)).await.ctx("thumbnail task")?;
        }
        let ext = safe_extension(&file_name, &mime);
        let path = self.attachment_dir().join(format!("{message_id}-{index}.{ext}"));
        let size = data.len() as i64;
        self.write_media_file(&path, data).await?;
        Ok(StoredAttachment {
            id: format!("{message_id}-{index}"),
            mime,
            file_name,
            size,
            width,
            height,
            duration_ms: a.duration_ms,
            waveform: a.waveform.map(|w| w.into_iter().take(64).map(|v| v.clamp(0.0, 1.0)).collect()),
            thumbnail,
            local_path: Some(path.to_string_lossy().to_string()),
            download_state: "done".into(),
            cdn_id: None,
            key: None,
            digest: None,
            note: a.note && kind == "video",
            spoiler: super::spoiler::allowed(a.spoiler, &kind, a.note),
            revealed: false,
            kind,
            expired_at: None,
        })
    }

    /// Uploads not-yet-uploaded attachments of a message and returns the wire pointers.
    pub async fn upload_message_attachments(&self, message_id: &str) -> Result<Vec<AttachmentPointer>> {
        let Some(row) = self.message_row(message_id)? else { return Ok(vec![]) };
        for a in &row.attachments {
            // Erased by the retention: nothing left to send (engine/retention.rs).
            if a.cdn_id.is_some() || retention::is_expired(a) {
                continue;
            }
            let path = a.local_path.clone().ok_or_else(|| CoreError::internal("attachment file missing"))?;
            let path = Path::new(&path);
            // Again: it may have been stored by a version that did not clean videos (a message
            // still waiting or scheduled when the app was updated). One whose upload has begun
            // was cleaned then, and must not change any more.
            let mut size = a.size;
            if a.kind == "video" && !self.upload_begun(&a.id) {
                let before = self.read_media_file(path).await?;
                let hash = crypto::sha256(&before);
                let clean = clean_video(before).await?;
                if crypto::sha256(&clean) != hash {
                    size = clean.len() as i64;
                    self.write_media_file(path, clean).await?;
                }
            }
            let Some(up) = self.upload_media(path, None, Some((message_id, &a.id))).await? else { return Ok(vec![]) };
            // Persist after each upload so a retry does not upload again. The row is read again:
            // it may have changed (or gone) while the file was sent.
            let Some(now) = self.message_row(message_id)?.filter(|r| !r.deleted) else { return Ok(vec![]) };
            let mut atts = now.attachments;
            for a in atts.iter_mut().filter(|x| x.id == a.id && !retention::is_expired(x)) {
                a.size = size;
                a.cdn_id = Some(up.cdn_id.clone());
                a.key = Some(up.key.clone());
                a.digest = Some(up.digest.clone());
            }
            self.update_attachments(message_id, &atts)?;
            self.upload_done(&a.id);
        }
        let Some(mut atts) = self.message_row(message_id)?.map(|r| r.attachments) else { return Ok(vec![]) };
        // Whatever is stored: a preview of view-once media never leaves this device.
        limit_thumbnails(&mut atts, row.view_once != 0);
        Ok(atts
            .iter()
            .filter_map(|a| {
                Some(AttachmentPointer {
                    cdn_id: a.cdn_id.clone()?,
                    key: a.key.clone()?,
                    digest: a.digest.clone()?,
                    size: a.size,
                    mime: a.mime.clone(),
                    file_name: a.file_name.clone(),
                    kind: a.kind.clone(),
                    width: a.width,
                    height: a.height,
                    duration_ms: a.duration_ms,
                    waveform: a.waveform.clone(),
                    thumbnail: a.thumbnail.clone(),
                    note: a.note,
                    spoiler: a.spoiler,
                })
            })
            .collect())
    }

    pub fn stored_from_pointer(&self, message_id: &str, index: usize, p: &AttachmentPointer) -> StoredAttachment {
        let thumbnail = p.thumbnail.clone().filter(|t| sanitize::is_safe_thumbnail(t));
        // Only image types the apps can safely render inline keep an image mime type (no
        // SVG, TIFF, ...); the real type is checked again after the download.
        let mut mime: String = p.mime.trim().to_ascii_lowercase().chars().take(100).collect();
        if !mime.chars().all(|c| c.is_ascii_alphanumeric() || "/.+-_".contains(c)) {
            mime = "application/octet-stream".into();
        }
        let mut kind = match p.kind.as_str() {
            "image" | "video" | "voice" | "file" => p.kind.clone(),
            _ => "file".into(),
        };
        if (mime.starts_with("image/") || kind == "image") && !sanitize::is_allowed_image_mime(&mime) {
            mime = "application/octet-stream".into();
            if kind == "image" {
                kind = "file".into();
            }
        }
        StoredAttachment {
            id: format!("{message_id}-{index}"),
            mime,
            file_name: sanitize_file_name(&p.file_name),
            size: p.size.max(0),
            width: p.width,
            height: p.height,
            duration_ms: p.duration_ms,
            waveform: p.waveform.clone().map(|w| w.into_iter().take(64).map(|v| v.clamp(0.0, 1.0)).collect()),
            thumbnail,
            local_path: None,
            download_state: "pending".into(),
            cdn_id: Some(p.cdn_id.clone()),
            key: Some(p.key.clone()),
            digest: Some(p.digest.clone()),
            note: p.note && kind == "video",
            spoiler: super::spoiler::allowed(p.spoiler, &kind, p.note),
            revealed: false,
            kind,
            expired_at: None,
        }
    }

    /// Records the result of checking a downloaded image: its real type and size, or (not an
    /// allowed image, or too large to decode safely) shown as a plain file from now on.
    fn apply_image_check(&self, message_id: &str, att_id: &str, check: Option<(&'static str, u32, u32)>) -> Result<()> {
        let Some(row) = self.message_row(message_id)? else { return Ok(()) };
        let mut atts = row.attachments;
        let mut first_blocked = false;
        for (i, a) in atts.iter_mut().enumerate().filter(|(_, a)| a.id == att_id) {
            match check {
                Some((mime, w, h)) => {
                    a.mime = mime.to_string();
                    a.width = Some(w as i64);
                    a.height = Some(h as i64);
                }
                None => {
                    log::warn!("attachment {att_id} is not a safe image: shown as a file");
                    a.mime = "application/octet-stream".into();
                    a.kind = "file".into();
                    a.thumbnail = None;
                    a.spoiler = false;
                    a.width = None;
                    a.height = None;
                    first_blocked = i == 0;
                }
            }
        }
        self.update_attachments(message_id, &atts)?;
        if first_blocked {
            self.db
                .borrow()
                .conn
                .execute("UPDATE messages SET kind = 'file' WHERE id = ?1 AND kind = 'image'", [message_id])?;
        }
        Ok(())
    }

    pub(super) fn set_attachment_state(&self, message_id: &str, att_id: &str, state: &str, path: Option<String>) -> Result<()> {
        if let Some(row) = self.message_row(message_id)? {
            let mut atts = row.attachments;
            for a in atts.iter_mut().filter(|a| a.id == att_id) {
                a.download_state = state.to_string();
                if path.is_some() {
                    a.local_path = path.clone();
                }
            }
            self.update_attachments(message_id, &atts)?;
            self.emit_message(message_id, false);
        }
        Ok(())
    }

    /// Whether a frame may be stored as the thumbnail of this attachment: a video that is on
    /// this device and has none, in a message that shows its media.
    fn wants_thumbnail(&self, row: &super::messages::MessageRow, a: &StoredAttachment) -> bool {
        is_video(a)
            && a.thumbnail.is_none()
            && a.local_path.is_some()
            && !row.deleted
            && row.view_once == 0
            && !self.message_media_expired(row)
    }

    /// Stores a frame the UI took from a video on this device as its thumbnail (videos from
    /// before they were sent with one). Nothing is sent. Does nothing when the attachment
    /// cannot have one or already has it, or when the frame is not usable.
    pub async fn set_attachment_thumbnail(&self, message_id: &str, att_id: &str, frame: String) -> Result<()> {
        let wanted = |row: &super::messages::MessageRow| row.attachments.iter().position(|a| a.id == att_id && self.wants_thumbnail(row, a));
        let row = self.message_row(message_id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        if wanted(&row).is_none() {
            return Ok(());
        }
        let thumbnail = crate::platform::rt::spawn_blocking(move || sanitize::video_thumbnail(&frame)).await.ctx("thumbnail task")?;
        // Read again: the message may have changed (deleted, erased) in the meantime.
        let (Some(thumbnail), Some(row)) = (thumbnail, self.message_row(message_id)?) else { return Ok(()) };
        let Some(i) = wanted(&row) else { return Ok(()) };
        let mut atts = row.attachments;
        // The message may still be sent or forwarded, and is copied to the vault: the same limit.
        let used: usize = atts.iter().filter(|a| is_video(a)).filter_map(|a| a.thumbnail.as_ref()).map(|t| t.len()).sum();
        if used + thumbnail.len() > VIDEO_THUMBS_MAX {
            return Ok(());
        }
        atts[i].thumbnail = Some(thumbnail);
        self.update_attachments(message_id, &atts)?;
        self.emit_message(message_id, false);
        Ok(())
    }

    pub async fn download_attachment(&self, message_id: &str, att_id: &str) -> Result<()> {
        let row = self.message_row(message_id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        let a = row
            .attachments
            .iter()
            .find(|a| a.id == att_id)
            .cloned()
            .ok_or_else(|| CoreError::not_found("attachment not found"))?;
        // Past the 30-day retention: never fetched (again), even if the server still had it.
        if retention::is_expired(&a) || self.media_past_retention(row.sent_at, row.received_at) {
            return Err(retention::expired_error());
        }
        if a.download_state == "done" && a.local_path.as_ref().map(|p| crate::platform::fs::exists(p)).unwrap_or(false) {
            return Ok(());
        }
        // Its file is gone: shown as not downloaded until it is here again.
        if a.local_path.as_ref().is_some_and(|p| !crate::platform::fs::exists(p)) {
            let mut atts = row.attachments.clone();
            atts.iter_mut().filter(|x| x.id == att_id).for_each(|x| x.local_path = None);
            self.update_attachments(message_id, &atts)?;
        }
        // Defense in depth: local file names only from safe characters.
        if att_id.is_empty() || !att_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(CoreError::invalid("invalid attachment id"));
        }
        // None: on its way already.
        self.as_download(att_id, self.download_now(message_id, row.outgoing, &row.sender_account_id, a)).await.unwrap_or(Ok(()))
    }

    async fn download_now(&self, message_id: &str, outgoing: bool, sender: &str, a: StoredAttachment) -> Result<()> {
        let att_id = a.id.as_str();
        let (Some(cdn), Some(key), Some(digest)) = (a.cdn_id.clone(), a.key.clone(), a.digest.clone()) else {
            return Err(CoreError::internal("attachment has no remote copy"));
        };
        // A bot's picture is stored on the server as the bot uploaded it: nothing to decrypt
        // (engine/bots.rs). Only for messages of a bot: anyone else's attachment has a key.
        let from_bot = key.is_empty() && !outgoing && self.is_bot(sender);
        if !from_bot {
            self.show_earlier_progress(att_id, &cdn, &digest)?;
        }
        self.set_attachment_state(message_id, att_id, "downloading", None)?;
        let declared_image = a.kind == "image" || a.mime.starts_with("image/");
        let result: Result<(String, Option<Option<(&'static str, u32, u32)>>)> = async {
            let padded = crypto::padded_attachment_size(a.size.max(0) as usize, usize::MAX);
            let max = padded + 1024 * 1024;
            let mut plain = if from_bot {
                self.session()?.api.clone().download_attachment(&cdn, max).await?
            } else if declared_image {
                self.fetch_checked(message_id, att_id, &cdn, &digest, max as u64, {
                    let (key, digest) = (unb64(&key)?, unb64(&digest)?);
                    move |p| crypto::decrypt_attachment(&key, &digest, &p.read()?)
                })
                .await?
            } else {
                // Never whole in memory: a video may be large.
                let path = self.attachment_dir().join(format!("{att_id}.{}", safe_extension(&a.file_name, &a.mime)));
                self.fetch_checked(message_id, att_id, &cdn, &digest, max as u64, {
                    let (key, digest, master, dest, size) = (unb64(&key)?, unb64(&digest)?, self.media_key()?, path.clone(), a.size.max(0) as u64);
                    move |p| p.open_into(&dest, &key, &digest, size, &master)
                })
                .await?;
                return Ok((path.to_string_lossy().to_string(), None));
            };
            // Cut the size padding off (the real size travels inside the encrypted message).
            if a.size >= 0 && plain.len() > a.size as usize {
                plain.truncate(a.size as usize);
            }
            // Before any app decodes it: the real type by its magic bytes (not the sender's
            // word) and the dimensions from the header only (decompression bombs).
            let (plain, check) = if declared_image {
                let (plain, check) = crate::platform::rt::spawn_blocking(move || {
                    let c = sanitize::inspect_image(&plain, sanitize::MAX_INCOMING_SIDE, sanitize::MAX_INCOMING_PIXELS);
                    (plain, c)
                })
                .await
                .ctx("image check task")?;
                (plain, Some(check))
            } else {
                (plain, None)
            };
            let ext = match check {
                Some(Some((mime, _, _))) => mime.trim_start_matches("image/").replace("jpeg", "jpg"),
                Some(None) => "bin".into(),
                None => safe_extension(&a.file_name, &a.mime),
            };
            let path = self.attachment_dir().join(format!("{att_id}.{ext}"));
            self.write_media_file(&path, plain).await?;
            Ok((path.to_string_lossy().to_string(), check))
        }
        .await;
        match result {
            Ok((path, _)) if self.message_row(message_id)?.is_none_or(|r| r.deleted) => {
                // Deleted meanwhile: its file goes too.
                let _ = crate::platform::fs::remove_file(path);
                Err(CoreError::not_found("message not found"))
            }
            Ok((path, check)) => {
                if let Some(check) = check {
                    self.apply_image_check(message_id, att_id, check)?;
                }
                self.set_attachment_state(message_id, att_id, "done", Some(path))?;
                Ok(())
            }
            Err(e) => {
                let state = if e.code == ErrorCode::NotFound { "failed" } else { "pending" };
                self.note_interrupted(message_id, att_id, &e);
                self.set_attachment_state(message_id, att_id, state, None)?;
                Err(e)
            }
        }
    }

    /// Downloads the ciphertext of an attachment and hands it to `open`, which must check all of
    /// it. If it is not right although each part looked it, and it came in several, it is
    /// downloaded once more from the beginning.
    async fn fetch_checked<T: Send + 'static>(
        &self,
        message_id: &str,
        att_id: &str,
        cdn_id: &str,
        digest: &str,
        max: u64,
        open: impl Fn(&mut super::attachment_transfer::Partial) -> Result<T> + Send + Clone + 'static,
    ) -> Result<T> {
        let mut again = false;
        loop {
            let mut partial = self.fetch_attachment(message_id, att_id, cdn_id, digest, max).await?;
            let open = open.clone();
            let (partial, opened) = crate::platform::rt::spawn_blocking(move || {
                let r = open(&mut partial);
                (partial, r)
            })
            .await
            .ctx("decrypt task")?;
            let resumed = partial.resumed;
            self.drop_partial(partial);
            match opened {
                Err(e) if resumed && !again => {
                    log::warn!("attachment {att_id} put together from parts is not right ({e}): once more");
                    again = true;
                }
                r => return r,
            }
        }
    }

    pub async fn save_attachment(&self, message_id: &str, att_id: &str, dest: &str) -> Result<()> {
        let row = self.message_row(message_id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        if row.view_once != 0 {
            return Err(CoreError::invalid("view-once media cannot be saved"));
        }
        let a = row.attachments.iter().find(|a| a.id == att_id).ok_or_else(|| CoreError::not_found("attachment"))?;
        if self.message_media_expired(&row) {
            return Err(retention::expired_error());
        }
        let src = a.local_path.clone().ok_or_else(|| CoreError::invalid("download the attachment first"))?;
        // The user's export: a decrypted copy is written only where they chose (as in export.rs).
        self.export_media_file(Path::new(&src), Path::new(dest)).await
    }

    /// Encrypts and uploads an avatar image; returns (local path, reference).
    pub async fn upload_avatar_from_path(&self, path: &str, tag: &str) -> Result<(String, AvatarRef)> {
        let bytes = self.read_media_file(Path::new(path)).await?;
        if bytes.len() > 20 * 1024 * 1024 {
            return Err(CoreError::invalid("image is too large"));
        }
        let jpeg = crate::platform::rt::spawn_blocking(move || resize_avatar(&bytes)).await.ctx("avatar task")??;
        let local = self.media_path(&format!("avatar-{tag}-{}.jpg", &crate::util::new_id()[..8]));
        self.write_media_file(&local, jpeg.clone()).await?;
        let enc = crypto::encrypt_attachment(&jpeg);
        let id = self.session()?.api.upload_attachment(enc.ciphertext, "avatar").await?;
        Ok((
            local.to_string_lossy().to_string(),
            AvatarRef { cdn_id: id, key: b64(enc.key), digest: b64(enc.digest) },
        ))
    }

    pub async fn download_avatar(&self, a: &AvatarRef, tag: &str) -> Result<String> {
        let api = self.session()?.api.clone();
        let data = api.download_attachment(&a.cdn_id, 8 * 1024 * 1024).await?;
        let plain = crypto::decrypt_attachment(&unb64(&a.key)?, &unb64(&a.digest)?, &data)?;
        // Only accept real images of a sane size.
        sanitize::inspect_image(&plain, 4096, 4096 * 4096).ok_or_else(|| CoreError::internal("avatar is not an image"))?;
        let safe_tag: String = tag.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(64).collect();
        let local = self.media_path(&format!("avatar-{safe_tag}-{}.jpg", &a.cdn_id[..8.min(a.cdn_id.len())]));
        self.write_media_file(&local, plain).await?;
        Ok(local.to_string_lossy().to_string())
    }

    /// The server's attachment size limit (padding never goes above it).
    pub(super) fn max_attachment_bytes(&self) -> usize {
        let v: Option<i64> = self.db.borrow().kv_get_json("max_attachment_bytes").ok().flatten();
        v.filter(|v| *v > 0).map(|v| v as usize).unwrap_or(100 * 1024 * 1024)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::backup::test_support::{add_chat, core, message, sign_in, uuid};
    use crate::model::SendMessageRequest;
    use serde_json::{json, Value};

    const PEER: &str = "11111111-1111-4111-8111-111111111111";

    /// A frame as the UI sends it, `w` x `h`.
    fn frame(w: u32, h: u32) -> String {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x / 4) as u8, (y / 4) as u8, 120]));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        format!("data:image/png;base64,{}", b64(out.into_inner()))
    }

    fn dimensions(thumbnail: &str) -> (u32, u32) {
        let bytes = unb64(thumbnail.strip_prefix("data:image/jpeg;base64,").expect("a JPEG of ours")).unwrap();
        image::load_from_memory(&bytes).unwrap().dimensions()
    }

    fn attachment(kind: &str, mime: &str, thumbnail: Value) -> Value {
        let data = match kind {
            "video" => media_scrub::tests::video_with_place(),
            "image" => unb64(frame(20, 10).split_once("base64,").unwrap().1).unwrap(),
            _ => b"clip".to_vec(),
        };
        json!({ "data_base64": b64(data), "file_name": "clip.mp4", "mime": mime, "kind": kind,
            "width": 1280, "height": 720, "duration_ms": 4000, "thumbnail": thumbnail })
    }

    fn request(view_once: bool, attachments: Vec<Value>) -> SendMessageRequest {
        serde_json::from_value(json!({ "conversation_id": "a", "view_once": view_once, "attachments": attachments })).unwrap()
    }

    /// As if uploaded, so that the message can be built without a server.
    fn uploaded(a: &mut StoredAttachment) {
        a.cdn_id = Some("cdn".into());
        a.key = Some(b64([1u8; 64]));
        a.digest = Some(b64([2u8; 32]));
    }

    async fn pointers(i: &Inner, id: &str) -> Vec<AttachmentPointer> {
        let mut atts = i.message_row(id).unwrap().unwrap().attachments;
        atts.iter_mut().for_each(uploaded);
        i.update_attachments(id, &atts).unwrap();
        i.build_data_message(id).await.unwrap().unwrap().1.attachments
    }

    #[tokio::test]
    async fn a_video_is_sent_with_its_frame_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            add_chat(&i, PEER, "a")?;
            let given = frame(1280, 720);
            let m = i.send_message(request(false, vec![attachment("video", "video/mp4", json!(given))])).await?;
            let a = &m.attachments[0];
            assert_eq!((a.width, a.height, a.duration_ms), (Some(1280), Some(720), Some(4000)));
            let t = a.thumbnail.clone().expect("a thumbnail");
            assert!(t != given && sanitize::is_safe_thumbnail(&t));
            assert_eq!(dimensions(&t), (320, 180));

            // The message carries it, and the receiver keeps it.
            let p = pointers(&i, &m.id).await;
            assert_eq!(p[0].thumbnail.as_ref(), Some(&t));
            let wire: AttachmentPointer = serde_json::from_str(&serde_json::to_string(&p[0])?)?;
            let got = i.stored_from_pointer(&uuid(1), 0, &wire);
            assert_eq!((got.kind.as_str(), got.thumbnail.as_ref(), got.width), ("video", Some(&t), Some(1280)));

            // Without one (an older app), with garbage and with one that is too large: sent
            // all the same.
            let huge = format!("data:image/png;base64,{}", "A".repeat(20 * 1024 * 1024));
            for bad in [Value::Null, json!("data:image/jpeg;base64,AAAA"), json!("nonsense"), json!(huge)] {
                let m = i.send_message(request(false, vec![attachment("video", "video/mp4", bad)])).await?;
                assert!(m.attachments[0].thumbnail.is_none());
                let p = pointers(&i, &m.id).await;
                let json = serde_json::to_value(&p[0])?;
                assert!(json.get("thumbnail").is_none());
                let got = i.stored_from_pointer(&uuid(1), 0, &serde_json::from_value(json)?);
                assert_eq!((got.kind.as_str(), got.thumbnail), ("video", None));
            }
            let mut old = attachment("video", "video/mp4", Value::Null);
            old.as_object_mut().unwrap().remove("thumbnail");
            assert!(i.send_message(request(false, vec![old])).await?.attachments[0].thumbnail.is_none());

            // Only videos take the UI's frame.
            let m = i.send_message(request(false, vec![attachment("file", "application/pdf", json!(given))])).await?;
            assert!(m.attachments[0].thumbnail.is_none());
            Ok(())
        })
        .await
        .unwrap();
    }

    /// Whatever app sends it: no photo or video leaves with its metadata, and one it cannot be
    /// removed from does not leave. A file goes as it is.
    #[tokio::test]
    async fn photos_and_videos_are_cleaned_or_refused_and_files_are_not_touched() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            add_chat(&i, PEER, "a")?;
            let has = |hay: &[u8]| hay.windows(6).any(|w| w == b"SECRET");
            let given = |kind: &str, mime: &str, name: &str, data: &[u8]| json!({ "data_base64": b64(data), "file_name": name, "mime": mime, "kind": kind });
            let (video, heic) = (media_scrub::tests::video_with_place(), media_scrub::tests::heic_with_place());
            assert!(has(&video) && has(&heic));

            // (sent as, data, goes as)
            for (kind, mime, name, data, goes_as) in [
                ("video", "video/mp4", "clip.mp4", &video, "video"),
                // The type is what the bytes say, not what the app says.
                ("video", "video/webm", "clip.webm", &video, "video"),
                ("image", "image/heic", "photo.heic", &heic, "file"),
            ] {
                for view_once in [false, true] {
                    let m = i.send_message(request(view_once, vec![given(kind, mime, name, data)])).await?;
                    let a = i.message_row(&m.id)?.unwrap().attachments.remove(0);
                    assert_eq!((a.kind.as_str(), a.size as usize), (goes_as, data.len()));
                    let sent = i.read_media_file(Path::new(a.local_path.as_ref().unwrap())).await?;
                    assert!(sent.len() == data.len() && !has(&sent), "{name}");
                }
            }
            // The user's choice of the exact original.
            for data in [&video, &heic] {
                let m = i.send_message(request(false, vec![given("file", "video/mp4", "clip.mp4", data)])).await?;
                assert_eq!(&i.read_media_file(Path::new(m.attachments[0].local_path.as_ref().unwrap())).await?, data);
            }

            // Not understood: nothing is sent, scheduled or left behind.
            let count = || std::fs::read_dir(i.attachment_dir()).map(|d| d.count()).unwrap_or(0);
            let messages = || i.db.borrow().conn.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get::<_, i64>(0)).unwrap();
            let before = (count(), messages());
            let broken_jpeg = [&[0xFF, 0xD8, 0xFF, 0xE1, 0, 16][..], b"Exif\0\0SECRET-GPS"].concat();
            let good = given("video", "video/mp4", "clip.mp4", &video);
            for (kind, mime, data) in [("video", "video/x-msvideo", b"RIFF\x10\0\0\0AVI LIST SECRET".to_vec()), ("image", "image/jpeg", broken_jpeg), ("image", "image/tiff", b"II*\0SECRET".to_vec())] {
                let bad = given(kind, mime, "x", &data);
                let e = i.send_message(request(false, vec![good.clone(), bad.clone()])).await.unwrap_err();
                assert_eq!(e.code, ErrorCode::MediaMetadata, "{mime}");
                let e = i.schedule_message(request(false, vec![bad]), crate::util::now_ms() + 3_600_000).await.unwrap_err();
                assert_eq!(e.code, ErrorCode::MediaMetadata);
            }
            assert_eq!((count(), messages()), before);
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn view_once_media_has_no_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            add_chat(&i, PEER, "a")?;
            let mut photo = attachment("image", "image/png", Value::Null);
            photo["data_base64"] = json!(frame(200, 100).split_once("base64,").unwrap().1);
            for a in [attachment("video", "video/mp4", json!(frame(640, 360))), photo] {
                let m = i.send_message(request(true, vec![a.clone()])).await?;
                let mut atts = i.message_row(&m.id)?.unwrap().attachments;
                assert!(atts[0].thumbnail.is_none(), "not even stored");
                // Stored by an earlier version: it still does not leave.
                atts[0].thumbnail = sanitize::video_thumbnail(&frame(64, 64));
                assert!(atts[0].thumbnail.is_some());
                i.update_attachments(&m.id, &atts)?;
                assert!(pointers(&i, &m.id).await[0].thumbnail.is_none());

                let s = i.schedule_message(request(true, vec![a]), crate::util::now_ms() + 3_600_000).await?;
                let stored: String = i.db.borrow().conn.query_row("SELECT attachments_json FROM scheduled_messages WHERE id = ?1", [&s.id], |r| r.get(0))?;
                assert!(!stored.contains("data:image"), "{stored}");
            }
            Ok(())
        })
        .await
        .unwrap();
    }

    #[test]
    fn a_pointer_says_note_only_when_it_is_one() {
        let p = AttachmentPointer { kind: "video".into(), mime: "video/mp4".into(), ..Default::default() };
        let old = serde_json::to_string(&p).unwrap();
        assert!(!old.contains("note"), "{old}");
        assert!(!serde_json::from_str::<AttachmentPointer>(&old).unwrap().note);
        let json = serde_json::to_value(AttachmentPointer { note: true, ..p }).unwrap();
        assert_eq!(json["note"], json!(true));
        assert!(serde_json::from_value::<AttachmentPointer>(json).unwrap().note);
        // Rows stored, and requests made, before it existed.
        let mut row = serde_json::to_value(StoredAttachment { note: true, ..Default::default() }).unwrap();
        row.as_object_mut().unwrap().remove("note");
        assert!(!serde_json::from_value::<StoredAttachment>(row).unwrap().note);
        assert!(!request(false, vec![attachment("video", "video/mp4", Value::Null)]).attachments[0].note);
    }

    #[test]
    fn a_pointer_says_spoiler_only_when_it_is_one() {
        let p = AttachmentPointer { kind: "image".into(), mime: "image/jpeg".into(), ..Default::default() };
        let plain = serde_json::to_string(&p).unwrap();
        assert!(!plain.contains("spoiler"), "{plain}");
        assert!(!serde_json::from_str::<AttachmentPointer>(&plain).unwrap().spoiler);
        let wire = serde_json::to_string(&AttachmentPointer { spoiler: true, ..p }).unwrap();
        assert!(wire.contains(r#""spoiler":true"#) && serde_json::from_str::<AttachmentPointer>(&wire).unwrap().spoiler);

        // An app from before it: the pointer as it was then, which knows nothing of the field.
        #[allow(dead_code)]
        #[derive(serde::Deserialize)]
        struct Older {
            cdn_id: String,
            key: String,
            digest: String,
            size: i64,
            mime: String,
            file_name: String,
            kind: String,
            #[serde(default)]
            thumbnail: Option<String>,
            #[serde(default)]
            note: bool,
        }
        assert_eq!(serde_json::from_str::<Older>(&wire).unwrap().kind, "image");
        // Rows stored, and requests made, before it existed.
        let row = serde_json::to_string(&StoredAttachment::default()).unwrap();
        assert!(!row.contains("spoiler") && !row.contains("revealed"));
        assert!(!serde_json::from_str::<StoredAttachment>(&row).unwrap().spoiler);
        assert!(!request(false, vec![attachment("image", "image/png", Value::Null)]).attachments[0].spoiler);
    }

    #[tokio::test]
    async fn a_spoiler_stays_covered_until_it_is_revealed_here() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            add_chat(&i, PEER, "a")?;
            let spoiler = |kind: &str, mime: &str| {
                let mut a = attachment(kind, mime, json!(frame(480, 480)));
                a["spoiler"] = json!(true);
                a
            };
            let received = |p: &AttachmentPointer| i.stored_from_pointer(&uuid(1), 0, p).spoiler;

            // Our own copy is covered too, and so is every item of an album that was marked.
            let plain = attachment("image", "image/png", Value::Null);
            let m = i.send_message(request(false, vec![spoiler("image", "image/png"), spoiler("video", "video/mp4"), plain])).await?;
            assert_eq!(m.attachments.iter().map(|a| (a.spoiler, a.revealed)).collect::<Vec<_>>(), [(true, false), (true, false), (false, false)]);
            let p = pointers(&i, &m.id).await;
            assert_eq!(p.iter().map(|p| p.spoiler).collect::<Vec<_>>(), [true, true, false]);
            assert!(received(&p[0]) && received(&p[1]) && !received(&p[2]));

            // A reply says it quotes a spoiler, without its picture, until it is revealed.
            let mut reply = request(false, vec![]);
            (reply.text, reply.reply_to) = (Some("hi".into()), Some(m.id.clone()));
            let reply = i.send_message(reply).await?;
            let quoted = reply.reply_to.unwrap();
            assert!(quoted.spoiler && quoted.thumbnail.is_none());
            let m = i.reveal_spoiler(&m.id)?;
            assert_eq!(m.attachments.iter().map(|a| a.revealed).collect::<Vec<_>>(), [true, true, false]);
            let quoted = i.get_message(&reply.id)?.reply_to.unwrap();
            assert!(!quoted.spoiler && quoted.thumbnail.is_some());
            // What was uncovered here is not told to anyone.
            assert!(!serde_json::to_string(&pointers(&i, &m.id).await)?.contains("revealed"));

            // A forwarded copy starts covered.
            i.forward_messages(&[m.id.clone()], &["a".into()])?;
            let id: String = i.db.borrow().conn.query_row("SELECT id FROM messages WHERE forwarded = 1", [], |r| r.get(0))?;
            let a = &i.get_message(&id)?.attachments[0];
            assert!(a.spoiler && !a.revealed);

            // Only photos and videos, and not video messages.
            for (kind, mime) in [("voice", "audio/wav"), ("file", "application/pdf")] {
                assert!(!i.send_message(request(false, vec![spoiler(kind, mime)])).await?.attachments[0].spoiler, "{kind}");
                assert!(!received(&AttachmentPointer { kind: kind.into(), mime: mime.into(), spoiler: true, ..Default::default() }), "{kind}");
            }
            let mut note = spoiler("video", "video/mp4");
            note["note"] = json!(true);
            let note = i.send_message(request(false, vec![note])).await?;
            assert!(note.attachments[0].note && !note.attachments[0].spoiler);

            // View-once: the mark travels, and there is nothing to uncover before it is opened.
            let once = i.send_message(request(true, vec![spoiler("image", "image/png")])).await?;
            assert!(pointers(&i, &once.id).await[0].spoiler);
            assert!(!i.reveal_spoiler(&once.id)?.attachments[0].revealed);
            // Scheduled: kept for when it goes.
            let s = i.schedule_message(request(false, vec![spoiler("image", "image/png")]), crate::util::now_ms() + 3_600_000).await?;
            let stored: String = i.db.borrow().conn.query_row("SELECT attachments_json FROM scheduled_messages WHERE id = ?1", [&s.id], |r| r.get(0))?;
            assert!(stored.contains(r#""spoiler":true"#), "{stored}");
            assert!(i.reveal_spoiler(&uuid(99)).is_err());
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_video_message_stays_one_when_sent_quoted_and_forwarded() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            add_chat(&i, PEER, "a")?;
            let note = |kind: &str, mime: &str| {
                let mut a = attachment(kind, mime, json!(frame(480, 480)));
                a["note"] = json!(true);
                a
            };
            let received = |p: &AttachmentPointer| i.stored_from_pointer(&uuid(1), 0, p).note;

            let m = i.send_message(request(false, vec![note("video", "video/mp4")])).await?;
            assert_eq!((m.kind.as_str(), m.attachments[0].note), ("video", true));
            assert_eq!(serde_json::to_value(&m)?["attachments"][0]["note"], json!(true));
            let last = i.conversation_model(&i.conversation_row("a")?)?.last_message.unwrap();
            assert!(last.note && last.kind == "video");
            let p = pointers(&i, &m.id).await;
            assert!(p[0].note && received(&p[0]));

            let mut reply = request(false, vec![]);
            (reply.text, reply.reply_to) = (Some("hi".into()), Some(m.id.clone()));
            let reply = i.send_message(reply).await?;
            assert!(reply.reply_to.unwrap().note);
            assert!(!i.conversation_model(&i.conversation_row("a")?)?.last_message.unwrap().note);

            i.forward_messages(&[m.id.clone()], &["a".into()])?;
            let id: String = i.db.borrow().conn.query_row("SELECT id FROM messages WHERE forwarded = 1", [], |r| r.get(0))?;
            assert!(i.get_message(&id)?.attachments[0].note);
            assert!(pointers(&i, &id).await[0].note);

            // An ordinary video, and what cannot be a video message.
            let plain = i.send_message(request(false, vec![attachment("video", "video/mp4", Value::Null)])).await?;
            assert!(!plain.attachments[0].note);
            for (kind, mime) in [("voice", "audio/wav"), ("file", "application/pdf"), ("image", "image/png")] {
                let sent = i.send_message(request(false, vec![note(kind, mime)])).await?;
                assert!(!sent.attachments[0].note, "{kind}");
                assert!(!pointers(&i, &sent.id).await[0].note);
                assert!(!received(&AttachmentPointer { kind: kind.into(), mime: mime.into(), note: true, ..Default::default() }), "{kind}");
            }

            // View-once: neither sent, scheduled nor received as one.
            let once = i.send_message(request(true, vec![note("video", "video/mp4")])).await?;
            assert!(!i.message_row(&once.id)?.unwrap().attachments[0].note);
            assert!(!pointers(&i, &once.id).await[0].note);
            let s = i.schedule_message(request(true, vec![note("video", "video/mp4")]), crate::util::now_ms() + 3_600_000).await?;
            let stored: String = i.db.borrow().conn.query_row("SELECT attachments_json FROM scheduled_messages WHERE id = ?1", [&s.id], |r| r.get(0))?;
            assert!(stored.contains(r#""note":false"#), "{stored}");
            for (n, view_once) in [(7, false), (8, true)] {
                let data = crate::content::DataMessage {
                    id: uuid(n),
                    attachments: vec![p[0].clone()],
                    view_once,
                    sent_at: crate::util::now_ms(),
                    ..Default::default()
                };
                i.apply_data("a", PEER, 1, data, false)?;
                assert_eq!(i.message_row(&uuid(n))?.unwrap().attachments[0].note, !view_once);
            }
            Ok(())
        })
        .await
        .unwrap();
    }

    #[test]
    fn thumbnails_of_many_videos_fit_in_a_message() {
        let video = |n: usize| StoredAttachment { kind: "video".into(), thumbnail: Some("x".repeat(n)), ..Default::default() };
        let mut atts: Vec<_> = (0..32).map(|_| video(sanitize::VIDEO_THUMB_MAX)).collect();
        atts.push(StoredAttachment { kind: "image".into(), thumbnail: Some("photo".into()), ..Default::default() });
        limit_thumbnails(&mut atts, false);
        assert_eq!(atts.iter().filter(|a| a.kind == "video" && a.thumbnail.is_some()).count(), 3);
        assert!(atts[32].thumbnail.is_some(), "photos keep theirs");
        limit_thumbnails(&mut atts, true);
        assert!(atts.iter().all(|a| a.thumbnail.is_none()));
    }

    #[tokio::test]
    async fn a_frame_taken_later_is_stored_once() {
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = core(dir.path());
        let seen = events.clone();
        core.run(move |i| async move {
            sign_in(&i)?;
            add_chat(&i, PEER, "a")?;
            let add = |n: u32, f: &dyn Fn(&mut StoredAttachment)| {
                let mut a = StoredAttachment {
                    id: format!("{}-0", uuid(n)),
                    kind: "video".into(),
                    mime: "video/mp4".into(),
                    local_path: Some("/media/clip.mp4".into()),
                    download_state: "done".into(),
                    ..Default::default()
                };
                f(&mut a);
                i.insert_message(message(&uuid(n), "a", PEER, "x", vec![a])).unwrap();
            };
            let set = |n: u32, t: String| {
                let i = i.clone();
                async move { i.set_attachment_thumbnail(&uuid(n), &format!("{}-0", uuid(n)), t).await }
            };
            let stored = |n: u32| i.message_row(&uuid(n)).unwrap().unwrap().attachments[0].thumbnail.clone();
            let updates = || seen.named("message").len();

            add(1, &|_| {});
            let before = updates();
            // Not a picture: nothing happens.
            set(1, "data:image/jpeg;base64,AAAA".into()).await?;
            assert!(stored(1).is_none() && updates() == before);
            set(1, frame(1000, 500)).await?;
            let t = stored(1).expect("stored");
            assert_eq!(dimensions(&t), (320, 160));
            assert_eq!(updates(), before + 1, "the UI is told");
            assert_eq!(seen.named("message").last().unwrap()["message"]["attachments"][0]["thumbnail"], json!(t));
            // It has one now.
            set(1, frame(100, 100)).await?;
            assert_eq!(stored(1), Some(t));

            add(2, &|a| (a.kind, a.mime) = ("file".into(), "application/pdf".into()));
            add(3, &|a| a.expired_at = Some(1));
            add(4, &|a| a.local_path = None);
            add(5, &|_| {});
            i.mark_view_once(&uuid(5), 0)?;
            add(6, &|_| {});
            i.db.borrow().conn.execute("UPDATE messages SET deleted = 1 WHERE id = ?1", [uuid(6)])?;
            let before = updates();
            for n in 2..=6 {
                set(n, frame(100, 100)).await?;
                assert!(stored(n).is_none(), "{n}");
            }
            assert_eq!(updates(), before);
            // An attachment that is not there is not an error, a message that is not there is.
            i.set_attachment_thumbnail(&uuid(1), "nothing", frame(10, 10)).await?;
            assert!(set(99, frame(10, 10)).await.is_err());
            // Nothing was queued for sending.
            let jobs: i64 = i.db.borrow().conn.query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))?;
            assert_eq!(jobs, 0);
            Ok(())
        })
        .await
        .unwrap();
    }
}
