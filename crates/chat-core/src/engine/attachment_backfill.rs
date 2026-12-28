//! Asking our other devices for an attachment this device cannot download: the server no
//! longer has it (attachments are kept there for a limited time), or the device was linked
//! after it arrived and its pointer is gone.
//!
//! The user asks for it; the request goes only to our own devices (a sync message, end to end
//! encrypted like every other). A device that still has the file uploads it again, encrypted
//! with a new key, and answers with the new pointer; the device that asked downloads it the
//! usual way (the digest is checked, images are inspected again). Nothing changes for the
//! other participants of the chat.
//!
//! Both sides are limited: a device asks at most [`MAX_REQUESTS`] times per [`WINDOW_MS`] and
//! once per attachment per [`RETRY_MS`]; a device uploads at most [`MAX_UPLOADS`] files per
//! window for the others and the same attachment once per [`RETRY_MS`]. An answer is taken
//! only for an attachment this device asked for. Nobody answering within [`WAIT_MS`] shows as
//! "unavailable" (the user can ask again). View-once media, deleted messages and media past
//! the retention period (engine/retention.rs) are never asked for nor sent.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use serde::Deserialize;

use super::send::Job;
use super::Inner;
use crate::content::{Content, ReuploadedAttachment, SyncMessage};
use crate::error::{CoreError, ErrorCode, Result};
use crate::util::now_ms;

const WINDOW_MS: i64 = 10 * 60_000;
const MAX_REQUESTS: usize = 20;
const MAX_UPLOADS: usize = 20;
const RETRY_MS: i64 = 60_000;
const WAIT_MS: i64 = 120_000;

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    Requested,
    /// An answer came and is being downloaded (later answers are ignored).
    Receiving,
    Unavailable,
}

/// (message id, attachment id)
type Key = (String, String);

#[derive(Default)]
pub struct Runtime {
    /// What this device asked for, and when (or that nobody had it).
    asked: RefCell<HashMap<Key, (State, i64)>>,
    /// Times of our requests and of the uploads done for our other devices, in the window.
    requests: RefCell<Vec<i64>>,
    uploads: RefCell<Vec<i64>>,
    /// When each attachment was last uploaded for another device.
    uploaded: RefCell<HashMap<Key, i64>>,
}

/// Counts an action in a sliding window; false when the limit is reached.
fn take(times: &RefCell<Vec<i64>>, max: usize, now: i64) -> bool {
    let mut t = times.borrow_mut();
    t.retain(|x| now - *x < WINDOW_MS && *x <= now);
    if t.len() >= max {
        return false;
    }
    t.push(now);
    true
}

#[derive(Debug, Deserialize)]
pub struct AttachmentRequestReq {
    pub message_id: String,
    pub attachment_id: String,
}

impl Inner {
    /// "requested" | "unavailable" for an attachment asked of our other devices (shown on
    /// the attachment, model `Attachment::backfill`).
    pub(super) fn backfill_state(&self, message_id: &str, attachment_id: &str) -> Option<String> {
        let asked = self.backfill.asked.borrow();
        let (state, at) = *asked.get(&(message_id.to_string(), attachment_id.to_string()))?;
        Some(match state {
            State::Requested if now_ms() - at < WAIT_MS => "requested",
            State::Receiving => "requested",
            _ => "unavailable",
        }
        .into())
    }

    pub fn request_attachment_from_devices(self: &Rc<Self>, req: AttachmentRequestReq) -> Result<()> {
        let row = self.message_row(&req.message_id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        if row.deleted || row.view_once != 0 || self.message_media_expired(&row) || !crate::util::is_id(&row.id) {
            return Err(CoreError::invalid("backfill_not_possible"));
        }
        let a = row.attachments.iter().find(|a| a.id == req.attachment_id).ok_or_else(|| CoreError::not_found("attachment not found"))?;
        if super::retention::is_expired(a) {
            return Err(super::retention::expired_error());
        }
        if a.download_state == "done" && a.local_path.as_deref().is_some_and(crate::platform::fs::exists) {
            return Ok(());
        }
        let key: Key = (row.id.clone(), a.id.clone());
        let now = now_ms();
        if self.backfill_state(&key.0, &key.1).as_deref() == Some("requested") {
            return Ok(()); // already on its way
        }
        if self.backfill.asked.borrow().get(&key).is_some_and(|(_, at)| now - at < RETRY_MS) {
            return Err(CoreError::new(ErrorCode::RateLimited, "backfill_rate_limited"));
        }
        if !take(&self.backfill.requests, MAX_REQUESTS, now) {
            return Err(CoreError::new(ErrorCode::RateLimited, "backfill_rate_limited"));
        }
        self.enqueue(&Job::OwnDevices {
            content: Content::Sync(SyncMessage::AttachmentRequest { sender: row.sender_account_id.clone(), id: row.id.clone(), attachment: a.id.clone() }),
        })?;
        self.backfill.asked.borrow_mut().insert(key.clone(), (State::Requested, now));
        self.emit_message(&row.id, false);
        // Nobody answered: shown as unavailable.
        let me = self.clone();
        crate::platform::rt::spawn_local(async move {
            crate::platform::rt::sleep(Duration::from_millis(WAIT_MS as u64 + 500)).await;
            let still = matches!(me.backfill.asked.borrow().get(&key), Some((State::Requested, at)) if *at == now);
            if still {
                me.backfill.asked.borrow_mut().insert(key.clone(), (State::Unavailable, now));
                me.emit_message(&key.0, false);
            }
        });
        Ok(())
    }

    /// Another device of ours asks for an attachment: uploaded again if this device has it.
    pub(super) fn on_attachment_request(self: &Rc<Self>, sender: String, id: String, attachment: String) -> Result<()> {
        if !crate::util::is_id(&sender) || !crate::sanitize::is_attachment_of(&id, &attachment) {
            log::warn!("dropping a malformed attachment request");
            return Ok(());
        }
        let Some(row) = self.message_row(&id)? else { return Ok(()) };
        if row.sender_account_id != sender || row.deleted || row.view_once != 0 || self.message_media_expired(&row) {
            return Ok(());
        }
        let Some(a) = row.attachments.iter().find(|a| a.id == attachment) else { return Ok(()) };
        let Some(path) = a.local_path.clone().filter(|p| self.is_own_media(Path::new(p)) && crate::platform::fs::is_file(p)) else {
            return Ok(());
        };
        if super::retention::is_expired(a) {
            return Ok(());
        }
        let key: Key = (id.clone(), attachment.clone());
        let now = now_ms();
        if self.backfill.uploaded.borrow().get(&key).is_some_and(|at| now - at < RETRY_MS) || !take(&self.backfill.uploads, MAX_UPLOADS, now) {
            log::info!("attachment request: limit reached, not answered");
            return Ok(());
        }
        self.backfill.uploaded.borrow_mut().insert(key, now);
        let size = a.size;
        // The upload can take a while: messages keep being handled meanwhile.
        let me = self.clone();
        crate::platform::rt::spawn_local(async move {
            if let Err(e) = me.reupload_for_devices(sender, id, attachment, path, size).await {
                log::info!("attachment request: not answered: {e}");
            }
        });
        Ok(())
    }

    async fn reupload_for_devices(&self, sender: String, id: String, attachment: String, path: String, size: i64) -> Result<()> {
        let up = self.upload_media(Path::new(&path), u64::try_from(size).ok(), None).await?;
        let up = up.ok_or_else(|| CoreError::internal("not uploaded"))?;
        let upload = ReuploadedAttachment { cdn_id: up.cdn_id, key: up.key, digest: up.digest };
        self.enqueue(&Job::OwnDevices { content: Content::Sync(SyncMessage::AttachmentReupload { sender, id, attachment, upload }) })
    }

    /// The answer of another device: taken only for an attachment this device asked for.
    pub(super) fn on_attachment_reupload(self: &Rc<Self>, sender: String, id: String, attachment: String, upload: ReuploadedAttachment) -> Result<()> {
        let key: Key = (id.clone(), attachment.clone());
        if !matches!(self.backfill.asked.borrow().get(&key), Some((State::Requested, _))) {
            return Ok(());
        }
        if !crate::sanitize::is_valid_reupload(&upload) {
            log::warn!("dropping a malformed attachment upload");
            return Ok(());
        }
        let Some(row) = self.message_row(&id)? else { return Ok(()) };
        if row.sender_account_id != sender || row.deleted {
            return Ok(());
        }
        let mut atts = row.attachments.clone();
        let Some(a) = atts.iter_mut().find(|a| a.id == attachment) else { return Ok(()) };
        if super::retention::is_expired(a) {
            return Ok(());
        }
        a.cdn_id = Some(upload.cdn_id);
        a.key = Some(upload.key);
        a.digest = Some(upload.digest);
        a.download_state = "pending".into();
        self.update_attachments(&id, &atts)?;
        self.backfill.asked.borrow_mut().insert(key.clone(), (State::Receiving, now_ms()));
        let me = self.clone();
        crate::platform::rt::spawn_local(async move {
            let ok = me.download_attachment(&key.0, &key.1).await.is_ok();
            if ok {
                me.backfill.asked.borrow_mut().remove(&key);
            } else {
                me.backfill.asked.borrow_mut().insert(key.clone(), (State::Unavailable, now_ms()));
            }
            me.emit_message(&key.0, false);
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_limits_and_forgets() {
        let t = RefCell::new(Vec::new());
        for i in 0..3 {
            assert!(take(&t, 3, 1000 + i));
        }
        assert!(!take(&t, 3, 2000));
        assert!(take(&t, 3, 1000 + WINDOW_MS + 5), "older ones leave the window");
    }
}
