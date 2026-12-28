//! View-once messages: a photo, video, voice message or text the recipient can open a single
//! time.
//!
//! Media: the sender marks the message `view_once` (exactly one image, video or voice note, no
//! text). On the receiving side the media is downloaded as usual but never handed to the UI
//! inline: the message model carries no path and no thumbnail, only a placeholder state. `open_view_once`
//! marks the message opened (here, on our other devices through a sync message, and for the
//! sender through a `Viewed` receipt when read receipts are on) and returns the attachment so
//! the viewer can show it; `view_once_done` (when the viewer closes) overwrites and deletes the
//! local file and forgets the attachment key. Anything opened but not finished (the app was
//! closed while viewing) is erased at the next start. Unopened media expires after 30 days.
//!
//! Text: a message of text alone (no media, location, contacts, mentions, poll or request).
//! On the wire the text travels in `DataMessage.once_text`, and `body` carries
//! [`ONCE_TEXT_NOTICE`] with `view_once` false: apps from before view-once texts ignore
//! `once_text` and show only the notice to update (they drop a view-once message without media,
//! and must never show the text as an ordinary, permanent message). Here the text is kept in
//! the `body` column but never put in the message model (`text` is null, as for the media
//! of view-once media): only `open_view_once_text` returns it, with the same "opened"
//! bookkeeping as media, and `view_once_done` erases it. The sender keeps no readable copy
//! either: its text is erased once the message is sent (a request to resend it after that is
//! not answered).
//!
//! Visible for: the sender may limit how long an opened view-once message stays visible
//! (`visible_for`, one of [`VISIBLE_FOR_CHOICES`] seconds). The apps close the viewer with a
//! countdown; here the content is erased when that time is up even if the app never says it
//! closed. It only ever shortens a message's life: an unopened one still goes with the chat's
//! disappearing timer and after 30 days.
//!
//! The sender is told "opened" through the `Viewed` receipt, which, like read receipts, is
//! sent only when the recipient has read receipts on. In a chat read without receipts
//! (engine/chat_alerts.rs) it is held back like the read receipts, and goes with them when
//! that mode ends; our own other devices are told at once either way.
//!
//! Voice notes are played once the same way: the apps play the decrypted bytes from memory
//! (desktop: a blob URL) or a private temporary copy deleted when playback ends (mobile), and
//! call `view_once_done` when playback finishes, the player closes or the app goes to the
//! background, whichever comes first. No replay: the file is gone after that.
//!
//! View-once messages are never forwarded, quoted, edited, searched, exported, saved, listed in
//! the media gallery, shown in notifications or the chat list, or backed up to the vault (so a
//! device linked later never gets them). A modified client can of course keep a copy, or
//! never erase anything: this is about honest clients not leaving the content around, a
//! courtesy between people who cooperate, not DRM.

use std::io::{Seek, Write};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use rusqlite::params;

use serde::Serialize;

use super::send::Job;
use super::Inner;
use crate::content::{Content, DataMessage, ReceiptKind, SyncMessage};
use crate::error::{CoreError, Result};
use crate::model::{Attachment, StoredAttachment};
use crate::util::now_ms;

pub const UNOPENED: i64 = 1;
pub const OPENED: i64 = 2;
pub const EXPIRED: i64 = 3;

/// Unopened view-once media is erased after this long.
pub const VIEW_ONCE_MAX_AGE_MS: i64 = 30 * 24 * 3600 * 1000;

/// How long an opened view-once message may stay visible, in seconds (the sender's choice;
/// 0, not listed, is "until it is closed").
pub const VISIBLE_FOR_CHOICES: &[i64] = &[5, 10, 30, 60, 300];

/// What apps from before view-once texts show in place of one (`body` on the wire).
pub const ONCE_TEXT_NOTICE: &str = "🔒 View-once message. Update Dialog to open it.";

/// A view-once text, opened (`open_view_once_text`).
#[derive(Debug, Clone, Serialize)]
pub struct ViewOnceText {
    pub text: String,
    /// Seconds it stays visible (the viewer counts down); null: until it is closed.
    pub visible_for: Option<i64>,
}

/// Whether `secs` is an allowed `visible_for` (0: no limit).
pub fn valid_visible_for(secs: i64) -> bool {
    secs == 0 || VISIBLE_FOR_CHOICES.contains(&secs)
}

/// Whether a received message with `once_text` has the shape a view-once text must have: the
/// text (not blank) and nothing else that makes a message (media, location, contacts, a poll
/// or request), not a modification of another message, not forwarded.
pub fn valid_once_text(dm: &DataMessage) -> bool {
    dm.once_text.as_deref().is_some_and(|t| !t.trim().is_empty())
        && dm.attachments.is_empty()
        && dm.location.is_none()
        && dm.contacts.is_empty()
        && dm.poll.is_none()
        && dm.prompt.is_none()
        && dm.reaction.is_none()
        && dm.edit.is_none()
        && dm.delete.is_none()
        && dm.poll_vote.is_none()
        && dm.poll_close.is_none()
        && dm.prompt_answer.is_none()
        && dm.prompt_cancel.is_none()
        && !dm.timer_update
        && dm.screen_capture.is_none()
        && dm.screenshot_notices.is_none()
        && dm.session_title.is_none()
        && dm.stop.is_none()
        && dm.commands.is_none()
        && dm.live_location.is_none()
        && dm.live_update.is_none()
        && !dm.forwarded
}

/// Receive-side rules of view-once texts and `visible_for` (engine/receive.rs
/// `limit_incoming`). A view-once text becomes `view_once` with its text in `body` (the notice
/// for older apps is dropped) and no mentions. Returns false when the message must be dropped:
/// a view-once text that does not hold, or a `visible_for` that is not one of the choices or is
/// on a message that is not view-once (a modified app).
pub(super) fn limit_view_once_fields(dm: &mut DataMessage) -> bool {
    if let Some(t) = dm.once_text.as_mut() {
        crate::sanitize::truncate_chars(t, super::messages::MAX_TEXT);
        if !valid_once_text(dm) {
            return false;
        }
        dm.view_once = true;
        dm.body = dm.once_text.clone();
        dm.mentions.clear();
        dm.everyone = None;
    }
    dm.visible_for == 0 || (dm.view_once && VISIBLE_FOR_CHOICES.contains(&dm.visible_for))
}

/// The UI label of a view-once state (None: an ordinary message).
pub fn state_label(state: i64) -> Option<String> {
    match state {
        0 => None,
        UNOPENED => Some("unopened".into()),
        OPENED => Some("opened".into()),
        _ => Some("expired".into()),
    }
}

/// Whether an attachment kind can be sent view-once: a photo, a video or a voice note.
pub fn valid_view_once_kind(kind: &str) -> bool {
    kind == "image" || kind == "video" || kind == "voice"
}

/// Whether a message has the shape a view-once message must have: exactly one photo, video or
/// voice attachment and nothing else (`has_other_content`: text, location or contacts).
pub fn valid_view_once_shape<'a>(has_other_content: bool, kinds: impl IntoIterator<Item = &'a str>) -> bool {
    let kinds: Vec<&str> = kinds.into_iter().collect();
    !has_other_content && kinds.len() == 1 && valid_view_once_kind(kinds[0])
}

/// Overwrites a file with zeros (flushed to disk) before removing it. Best effort: SSDs and
/// copy-on-write file systems may keep old blocks, but the file is also encrypted at rest with
/// the media key (engine/media.rs), so what could remain is ciphertext.
pub fn secure_remove(path: &Path) {
    let overwrite = || -> std::io::Result<()> {
        let mut f = crate::platform::fs::OpenOptions::new().write(true).open(path)?;
        let len = f.metadata()?.len();
        f.seek(std::io::SeekFrom::Start(0))?;
        let zeros = vec![0u8; 64 * 1024];
        let mut left = len;
        while left > 0 {
            let n = left.min(zeros.len() as u64) as usize;
            f.write_all(&zeros[..n])?;
            left -= n as u64;
        }
        f.sync_all()
    };
    if let Err(e) = overwrite() {
        if e.kind() != std::io::ErrorKind::NotFound {
            log::warn!("view-once: cannot overwrite media before deleting it: {e}");
        }
    }
    let _ = crate::platform::fs::remove_file(path);
}

impl Inner {
    fn set_view_once_state(&self, id: &str, state: i64) -> Result<()> {
        self.db.borrow().conn.execute("UPDATE messages SET view_once = ?2 WHERE id = ?1", params![id, state])?;
        Ok(())
    }

    /// Marks a just-inserted message as view-once (called by the send and receive paths), with
    /// how long it stays visible once opened (0: until closed).
    pub(super) fn mark_view_once(&self, id: &str, visible_for: i64) -> Result<()> {
        self.db.borrow().conn.execute(
            "UPDATE messages SET view_once = ?2, visible_for = ?3 WHERE id = ?1",
            params![id, UNOPENED, if valid_visible_for(visible_for) { visible_for } else { 0 }],
        )?;
        Ok(())
    }

    /// Deletes the local copy of a view-once message's content: the text of a view-once text,
    /// the media file of view-once media. With `forget_key`, the attachment key and server
    /// pointer go too (nothing can download it again); a sent message keeps them so a
    /// recipient's resend request can still be answered.
    pub(super) fn erase_view_once_media(&self, id: &str, forget_key: bool) -> Result<()> {
        let Some(row) = self.message_row(id)? else { return Ok(()) };
        if row.view_once == 0 {
            return Ok(());
        }
        if row.body.is_some() || !row.mentions.is_empty() {
            // secure_delete (db.rs) zeroes the old text in the database file.
            self.db.borrow().conn.execute(
                "UPDATE messages SET body = NULL, mentions_json = NULL, edit_history_json = NULL WHERE id = ?1",
                [id],
            )?;
        }
        let mut changed = false;
        let mut atts: Vec<StoredAttachment> = row.attachments.clone();
        for a in atts.iter_mut() {
            if let Some(p) = a.local_path.take() {
                let path = Path::new(&p);
                if self.is_own_media(path) && !self.media_shared(&p, id) {
                    secure_remove(path);
                }
                changed = true;
            }
            if a.thumbnail.take().is_some() {
                changed = true;
            }
            if forget_key && (a.key.is_some() || a.cdn_id.is_some() || a.digest.is_some()) {
                a.key = None;
                a.cdn_id = None;
                a.digest = None;
                a.download_state = "done".into();
                changed = true;
            }
        }
        if changed {
            self.update_attachments(id, &atts)?;
        }
        Ok(())
    }

    /// Opens a received view-once message: downloads it if needed, marks it opened everywhere
    /// and returns the attachment (with its local path) for the viewer. Call `view_once_done`
    /// when the viewer closes.
    pub async fn open_view_once(self: &Rc<Self>, id: &str) -> Result<Attachment> {
        let row = self.message_row(id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        if row.view_once == 0 || row.outgoing || row.deleted {
            return Err(CoreError::invalid("not a received view-once message"));
        }
        if row.view_once != UNOPENED {
            return Err(CoreError::invalid("this view-once media was already opened"));
        }
        let att = row.attachments.first().cloned().ok_or_else(|| CoreError::not_found("attachment not found"))?;
        let downloaded = att.download_state == "done" && att.local_path.as_ref().is_some_and(|p| crate::platform::fs::exists(p));
        if !downloaded {
            self.download_attachment(id, &att.id).await?;
        }
        // Re-read: the download fills in the path (and may have changed state meanwhile).
        let row = self.message_row(id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        if row.view_once != UNOPENED {
            return Err(CoreError::invalid("this view-once media was already opened"));
        }
        let att = row.attachments.first().cloned().ok_or_else(|| CoreError::not_found("attachment not found"))?;
        if att.local_path.is_none() {
            return Err(CoreError::internal("view-once media is not available"));
        }
        if !valid_view_once_kind(&att.kind) {
            // Not a real photo, video or voice note after all (engine/attachments.rs checks
            // image bytes and turns what does not decode into a plain file).
            self.set_view_once_state(id, EXPIRED)?;
            self.erase_view_once_media(id, true)?;
            self.emit_message(id, false);
            return Err(CoreError::invalid("this view-once media cannot be shown"));
        }
        self.view_once_opened(&row)?;
        Ok(Attachment { thumbnail: None, ..Attachment::from(&att) })
    }

    /// Opens a received view-once text: marks it opened everywhere (as `open_view_once`) and
    /// returns the text for the viewer. Call `view_once_done` when the viewer closes.
    pub fn open_view_once_text(self: &Rc<Self>, id: &str) -> Result<ViewOnceText> {
        let row = self.message_row(id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        if row.view_once == 0 || row.outgoing || row.deleted || !row.attachments.is_empty() {
            return Err(CoreError::invalid("not a received view-once text"));
        }
        if row.view_once != UNOPENED {
            return Err(CoreError::invalid("this view-once message was already opened"));
        }
        let Some(text) = row.body.clone().filter(|t| !t.trim().is_empty()) else {
            self.set_view_once_state(id, EXPIRED)?;
            self.emit_message(id, false);
            return Err(CoreError::invalid("this view-once message cannot be shown"));
        };
        self.view_once_opened(&row)?;
        Ok(ViewOnceText { text, visible_for: (row.visible_for > 0).then_some(row.visible_for) })
    }

    /// A received view-once message was just opened here: opened (and read) on this device,
    /// on our other devices (sync) and for the sender (receipt); its content is erased when
    /// its `visible_for` is up, if the viewer has not closed by then.
    fn view_once_opened(self: &Rc<Self>, row: &super::messages::MessageRow) -> Result<()> {
        let id = row.id.as_str();
        self.set_view_once_state(id, OPENED)?;
        // Reading without receipts (engine/chat_alerts.rs): like everything read in that mode,
        // the message stays unread and the sender is told nothing now. Its "opened" receipt
        // goes with the read receipts when the mode ends (`after_mark_read`). Our other
        // devices are still told below: a view-once message is opened once, on one device.
        let incognito = self.read_incognito(&row.conversation_id);
        if !incognito {
            self.db.borrow().conn.execute("UPDATE messages SET read_local = 1 WHERE id = ?1", [id])?;
            self.recount_unread(&row.conversation_id)?;
        }
        // The sender learns it was opened, like a read receipt (same privacy setting, never to
        // message requests or blocked accounts).
        let sender = row.sender_account_id.clone();
        if !incognito && self.privacy()?.read_receipts && self.conversation_accepted_id(&row.conversation_id) && !self.is_blocked(&sender) {
            self.enqueue(&Job::Account {
                account_id: sender.clone(),
                content: Content::Receipt { kind: ReceiptKind::Viewed, ids: vec![id.to_string()] },
            })?;
        }
        self.enqueue(&Job::OwnDevices {
            content: Content::Sync(SyncMessage::ViewOnceOpened { sender, id: id.to_string() }),
        })?;
        if row.visible_for > 0 {
            let me = self.clone();
            let id = id.to_string();
            // A second of slack for the viewer's own countdown; whatever is left goes then.
            let wait = Duration::from_secs(row.visible_for as u64 + 1);
            tokio::task::spawn_local(async move {
                tokio::time::sleep(wait).await;
                if let Err(e) = me.view_once_done(&id) {
                    log::warn!("view-once: erasing {id} after its time: {e}");
                }
            });
        }
        self.emit_message(id, false);
        self.emit_conversation(&row.conversation_id);
        Ok(())
    }

    /// Whether `id` is a received view-once message that was opened here (`after_mark_read`
    /// then sends its "opened" receipt, held back while reading without receipts).
    pub(super) fn view_once_opened_unread(&self, id: &str) -> bool {
        self.db
            .borrow()
            .conn
            .query_row("SELECT view_once FROM messages WHERE id = ?1 AND outgoing = 0", [id], |r| r.get::<_, i64>(0))
            .is_ok_and(|state| state == OPENED)
    }

    /// The viewer closed: the media or text is erased for good.
    pub fn view_once_done(&self, id: &str) -> Result<()> {
        let Some(row) = self.message_row(id)? else { return Ok(()) };
        if row.view_once == 0 || row.outgoing {
            return Err(CoreError::invalid("not a received view-once message"));
        }
        if row.view_once == UNOPENED {
            // Never opened (the viewer failed before `open_view_once`): keep it.
            return Ok(());
        }
        self.erase_view_once_media(id, true)?;
        self.emit_message(id, false);
        Ok(())
    }

    /// Another of our devices opened a view-once message we received.
    pub(super) fn apply_view_once_opened_sync(&self, sender: &str, id: &str) -> Result<()> {
        let Some(row) = self.message_row(id)? else { return Ok(()) };
        if row.view_once == 0 || row.outgoing || row.sender_account_id != sender {
            return Ok(());
        }
        if row.view_once == UNOPENED {
            self.set_view_once_state(id, OPENED)?;
            self.db.borrow().conn.execute("UPDATE messages SET read_local = 1 WHERE id = ?1", [id])?;
            self.recount_unread(&row.conversation_id)?;
        }
        self.erase_view_once_media(id, true)?;
        self.emit_message(id, false);
        self.emit_conversation(&row.conversation_id);
        Ok(())
    }

    /// A recipient opened our view-once message.
    pub(super) fn on_view_once_viewed(&self, id: &str) -> Result<()> {
        let Some(row) = self.message_row(id)? else { return Ok(()) };
        if row.view_once == UNOPENED && row.outgoing {
            self.set_view_once_state(id, OPENED)?;
            self.emit_message(id, false);
        }
        Ok(())
    }

    /// Our view-once message went out: we keep no viewable copy.
    pub(super) fn after_view_once_sent(&self, id: &str) -> Result<()> {
        let Some(row) = self.message_row(id)? else { return Ok(()) };
        if row.view_once != 0 && row.outgoing {
            self.erase_view_once_media(id, false)?;
        }
        Ok(())
    }

    /// Expires unopened media older than 30 days and erases media that was opened but not
    /// finished (the app closed while viewing; only at start, so a viewer that is open now is
    /// not cut short) or that a sent message still holds.
    pub fn view_once_housekeeping(&self, at_start: bool) -> Result<()> {
        let cutoff = now_ms() - VIEW_ONCE_MAX_AGE_MS;
        let expired: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(
                "SELECT id FROM messages WHERE view_once = ?1 AND outgoing = 0 AND received_at < ?2",
            )?;
            let rows = st.query_map(params![UNOPENED, cutoff], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for id in expired {
            self.set_view_once_state(&id, EXPIRED)?;
            self.erase_view_once_media(&id, true)?;
            self.emit_message(&id, false);
        }
        if at_start {
            let leftovers: Vec<(String, bool, String)> = {
                let db = self.db.borrow();
                let mut st = db.conn.prepare(
                    "SELECT id, outgoing, status FROM messages WHERE view_once != 0
                       AND (attachments_json LIKE '%\"local_path\":\"%' OR body IS NOT NULL)",
                )?;
                let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            for (id, outgoing, status) in leftovers {
                let state: i64 = self.message_row(&id)?.map(|r| r.view_once).unwrap_or(0);
                if outgoing {
                    // Unsent ones still need their file to upload.
                    if status != "pending" && status != "failed" {
                        self.erase_view_once_media(&id, false)?;
                    }
                } else if state != UNOPENED {
                    self.erase_view_once_media(&id, true)?;
                }
            }
        }
        Ok(())
    }

    pub(super) async fn view_once_loop(self: Rc<Self>) {
        let mut at_start = true;
        loop {
            if let Err(e) = self.view_once_housekeeping(at_start) {
                log::warn!("view-once housekeeping: {e}");
            }
            at_start = false;
            crate::platform::rt::sleep(Duration::from_secs(3600)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(state_label(0), None);
        assert_eq!(state_label(UNOPENED).as_deref(), Some("unopened"));
        assert_eq!(state_label(OPENED).as_deref(), Some("opened"));
        assert_eq!(state_label(EXPIRED).as_deref(), Some("expired"));
        assert!(valid_view_once_kind("image") && valid_view_once_kind("video") && valid_view_once_kind("voice"));
        assert!(!valid_view_once_kind("file") && !valid_view_once_kind("location") && !valid_view_once_kind(""));
    }

    #[test]
    fn shape() {
        // A single photo, video or voice note, alone.
        assert!(valid_view_once_shape(false, ["voice"]));
        assert!(valid_view_once_shape(false, ["image"]));
        assert!(valid_view_once_shape(false, ["video"]));
        // Voice with text (or a location / contacts), two attachments, nothing, a file: refused.
        assert!(!valid_view_once_shape(true, ["voice"]));
        assert!(!valid_view_once_shape(false, ["voice", "voice"]));
        assert!(!valid_view_once_shape(false, ["voice", "image"]));
        assert!(!valid_view_once_shape(false, []));
        assert!(!valid_view_once_shape(false, ["file"]));
    }

    fn once(text: &str) -> DataMessage {
        DataMessage {
            id: "m".into(),
            body: Some(ONCE_TEXT_NOTICE.into()),
            once_text: Some(text.into()),
            sent_at: 1,
            ..Default::default()
        }
    }

    #[test]
    fn view_once_texts_are_checked() {
        // A plain view-once text: becomes view-once with its text as the body, the notice gone.
        let mut dm = once("meet at 6");
        dm.mentions.push(crate::model::Mention { account_id: "a".into(), start: 0, length: 4 });
        assert!(limit_view_once_fields(&mut dm));
        assert!(dm.view_once);
        assert_eq!(dm.body.as_deref(), Some("meet at 6"));
        assert!(dm.mentions.is_empty(), "no mentions in a view-once text");
        // With a time limit from the list.
        for secs in VISIBLE_FOR_CHOICES {
            let mut dm = once("x");
            dm.visible_for = *secs;
            assert!(limit_view_once_fields(&mut dm), "{secs}");
        }
        // Refused: blank, with media, a location, contacts, a poll, as an edit or reaction,
        // forwarded, or a time limit not in the list.
        let refused: Vec<(&str, Box<dyn Fn(&mut DataMessage)>)> = vec![
            ("blank", Box::new(|d| d.once_text = Some("  \n ".into()))),
            ("media", Box::new(|d| d.attachments.push(Default::default()))),
            ("location", Box::new(|d| d.location = Some(crate::model::Location { lat: 1.0, lng: 2.0, name: None, address: None }))),
            ("contacts", Box::new(|d| d.contacts.push(crate::model::SharedContact { account_id: "a".into(), number: "1".repeat(16), name: "A".into(), key_fp: None }))),
            ("poll", Box::new(|d| d.poll = Some(Default::default()))),
            ("prompt", Box::new(|d| d.prompt = Some(Default::default()))),
            ("edit", Box::new(|d| d.edit = Some(crate::content::EditAction { target_id: "t".into(), body: "b".into(), mentions: vec![], everyone: None }))),
            ("delete", Box::new(|d| d.delete = Some("t".into()))),
            ("forwarded", Box::new(|d| d.forwarded = true)),
            ("timer", Box::new(|d| d.timer_update = true)),
            ("visible 7s", Box::new(|d| d.visible_for = 7)),
            ("visible forever", Box::new(|d| d.visible_for = 1_000_000)),
            ("visible negative", Box::new(|d| d.visible_for = -5)),
        ];
        for (what, change) in refused {
            let mut dm = once("secret");
            change(&mut dm);
            assert!(!limit_view_once_fields(&mut dm), "{what} accepted");
        }
        // A long text is cut to the usual limit, not refused.
        let mut dm = once(&"a".repeat(super::super::messages::MAX_TEXT + 50));
        assert!(limit_view_once_fields(&mut dm));
        assert_eq!(dm.body.as_ref().unwrap().chars().count(), super::super::messages::MAX_TEXT);
        // visible_for only on view-once messages; view-once media may have one.
        let mut plain = DataMessage { id: "p".into(), body: Some("hi".into()), visible_for: 10, ..Default::default() };
        assert!(!limit_view_once_fields(&mut plain), "visible_for on an ordinary message");
        let mut media = DataMessage { id: "v".into(), view_once: true, visible_for: 10, attachments: vec![Default::default()], ..Default::default() };
        assert!(limit_view_once_fields(&mut media));
        // Ordinary messages pass untouched.
        let mut plain = DataMessage { id: "p".into(), body: Some("hi".into()), ..Default::default() };
        assert!(limit_view_once_fields(&mut plain));
        assert!(!plain.view_once);
        assert!(valid_visible_for(0) && valid_visible_for(30) && !valid_visible_for(31));
    }

    /// Reading without receipts (engine/chat_alerts.rs): opening a view-once message tells the
    /// sender nothing and leaves it unread, disappearing messages start their timers anyway,
    /// and the receipts held back go when the mode ends.
    #[tokio::test]
    async fn reading_without_receipts_sends_none_and_starts_the_timers() {
        use crate::engine::{Core, CoreConfig, EventSink};
        struct NoEvents;
        impl EventSink for NoEvents {
            fn emit(&self, _: &str, _: serde_json::Value) {}
        }
        const PEER: &str = "11111111-1111-4111-8111-111111111111";
        const ONCE: &str = "00000000-0000-4000-8000-000000000001";
        const TIMED: &str = "00000000-0000-4000-8000-000000000002";
        const ONCE2: &str = "00000000-0000-4000-8000-000000000003";
        let dir = tempfile::tempdir().unwrap();
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: std::sync::Arc::new(NoEvents),
        })
        .unwrap();
        core.run(|i| async move {
            let insert = |id: &str, body: &str, view_once: i64, expires_in: i64| {
                i.db.borrow().conn.execute(
                    "INSERT INTO messages (id, conversation_id, sender_account_id, outgoing, kind, body, status, sent_at, received_at, view_once, expires_in)
                     VALUES (?1, 'd', ?2, 0, 'text', ?3, 'delivered', 1, 1, ?4, ?5)",
                    params![id, PEER, body, view_once, expires_in],
                )
            };
            {
                let db = i.db.borrow();
                db.conn.execute("INSERT INTO contacts (account_id, number, updated_at) VALUES (?1, '1234567812345678', 0)", [PEER])?;
                db.conn.execute("INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES ('d', 'direct', ?1, 0, 0, 1)", [PEER])?;
            }
            insert(ONCE, "the secret", UNOPENED, 0)?;
            insert(TIMED, "gone in a minute", 0, 60)?;
            // Receipts queued for the sender, by kind.
            let receipts = |kind: &str| -> i64 {
                let like = format!(r#"%"t":"receipt"%"kind":"{kind}"%"#);
                i.db.borrow().conn.query_row("SELECT COUNT(*) FROM outbox WHERE job LIKE '%\"k\":\"account\"%' AND job LIKE ?1", [like], |r| r.get(0)).unwrap()
            };
            let unread = |id: &str| -> bool { i.db.borrow().conn.query_row("SELECT read_local = 0 FROM messages WHERE id = ?1", [id], |r| r.get(0)).unwrap() };

            i.set_read_incognito("d", true)?;
            // The chat is opened: nothing is marked read, no receipt; the timer starts.
            i.mark_read("d")?;
            assert!(unread(TIMED) && unread(ONCE));
            let timed = i.message_row(TIMED)?.unwrap();
            let left = timed.expires_at.expect("the disappearing timer starts when the message is read without receipts") - now_ms();
            assert!((0..=60_000).contains(&left), "{left}");
            // The view-once message is opened: the sender is not told.
            assert_eq!(i.open_view_once_text(ONCE)?.text, "the secret");
            assert_eq!(i.message_row(ONCE)?.unwrap().view_once, OPENED);
            assert_eq!(receipts("viewed") + receipts("read"), 0, "no receipt goes out while reading without receipts");
            assert!(unread(ONCE), "it stays unread, like everything read in this mode");
            // Our own devices are told all the same: it is opened once, on one device.
            let synced: i64 = i.db.borrow().conn.query_row("SELECT COUNT(*) FROM outbox WHERE job LIKE '%own_devices%' AND job LIKE '%view_once_opened%'", [], |r| r.get(0))?;
            assert_eq!(synced, 1);
            // Opened once: not again.
            assert!(i.open_view_once_text(ONCE).is_err());

            // The mode ends: the chat is read as usual, and the receipts held back go.
            i.set_read_incognito("d", false)?;
            i.mark_read("d")?;
            assert!(!unread(ONCE) && !unread(TIMED));
            assert_eq!((receipts("viewed"), receipts("read")), (1, 1), "opened for the view-once message, read for the other");

            // Without the mode the sender is told at once.
            insert(ONCE2, "another", UNOPENED, 0)?;
            i.open_view_once_text(ONCE2)?;
            assert_eq!(receipts("viewed"), 2);
            assert!(!unread(ONCE2));
            Ok(())
        })
        .await
        .unwrap();
    }

    #[test]
    fn older_apps_see_only_the_notice() {
        // What an app from before view-once texts reads: the notice in `body`, nothing marking
        // it view-once (such apps drop view-once messages without media), and no text field it
        // knows.
        let wire = serde_json::to_value(once("the secret")).unwrap();
        assert_eq!(wire["body"], ONCE_TEXT_NOTICE);
        assert!(wire.get("view_once").is_none());
        assert_eq!(wire["once_text"], "the secret");
        #[derive(serde::Deserialize)]
        struct OldDataMessage {
            body: Option<String>,
            #[serde(default)]
            view_once: bool,
        }
        let old: OldDataMessage = serde_json::from_value(wire).unwrap();
        assert_eq!(old.body.as_deref(), Some(ONCE_TEXT_NOTICE));
        assert!(!old.view_once);
        assert!(!old.body.unwrap().contains("secret"));
    }

    #[test]
    fn secure_remove_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.bin");
        crate::platform::fs::write(&p, vec![7u8; 200_000]).unwrap();
        secure_remove(&p);
        assert!(!p.exists());
        secure_remove(&p); // missing file: no panic
    }
}
