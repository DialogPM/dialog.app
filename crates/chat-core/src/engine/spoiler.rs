//! Photos and videos behind a spoiler.
//!
//! The sender marks an attachment (`AttachmentPointer::spoiler`); the apps show it covered, with
//! nothing of it to see, until the person taps it. The sender's own copy is covered too. What
//! was uncovered is remembered on this device only, for the whole message: it is not sent, not
//! synced, and a forwarded copy starts covered again.
//!
//! It is a courtesy, not a protection: the media is downloaded and stored like any other, and an
//! app that does not know the field shows it at once.

use super::Inner;
use crate::error::{CoreError, Result};
use crate::model::{Message, StoredAttachment};

/// Whether an attachment of this kind can be behind a spoiler: photos and videos, not the round
/// video messages.
pub(super) fn allowed(asked: bool, kind: &str, note: bool) -> bool {
    asked && (kind == "image" || (kind == "video" && !note))
}

/// Behind a spoiler that was not uncovered here yet.
pub(super) fn covered(a: &StoredAttachment) -> bool {
    a.spoiler && !a.revealed
}

impl Inner {
    /// Uncovers the media of a message on this device. View-once media has nothing to uncover:
    /// it is opened from its placeholder (engine/view_once.rs).
    pub fn reveal_spoiler(&self, message_id: &str) -> Result<Message> {
        let row = self.message_row(message_id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        if !row.deleted && row.view_once == 0 && row.attachments.iter().any(covered) {
            let mut atts = row.attachments;
            for a in atts.iter_mut().filter(|a| a.spoiler) {
                a.revealed = true;
            }
            self.update_attachments(message_id, &atts)?;
            self.emit_message(message_id, false);
            // Replies show the picture again.
            self.emit_replies_to(message_id);
        }
        self.get_message(message_id)
    }
}
