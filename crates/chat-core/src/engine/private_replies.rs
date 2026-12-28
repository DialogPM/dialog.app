//! Reply privately: a message of a group answered in the direct chat with its author.
//!
//! The reply is an ordinary direct message whose `quote` is the id of the group message, with
//! `DataMessage.private_quote` naming the group (and carrying the quoted text, cut, for a
//! recipient who no longer has the message). Older apps ignore that field and show the quote
//! as an ordinary one when they have the message.
//!
//! Rules:
//! * Only in a direct chat, only a message of a group we are still in, written by the person
//!   of that direct chat; never a view-once message, a deleted one or a notice.
//! * A disappearing message is quoted without its text on the wire: a copy must not outlive it.
//! * The recipient sees "replying to your message in <group>" only while they are a member of
//!   that group and have the message there; otherwise the quote shows the carried text alone.
//! * The direct chat behaves as always: a person who does not have us as a contact gets the
//!   reply as a message request, and the direct chat's own timer applies to the reply.

use rusqlite::{params, OptionalExtension};

use super::messages::MessageRow;
use super::Inner;
use crate::content::PrivateQuote;
use crate::error::{CoreError, Result};
use crate::sanitize::MAX_PRIVATE_QUOTE_TEXT;

/// What a quote of a private reply shows (engine/messages.rs `message_model`).
pub(super) struct PrivateQuoteView {
    /// The quoted message, when it is here, in its group.
    pub quoted: Option<MessageRow>,
    /// The group's name, while we are a member of it.
    pub group_name: Option<String>,
    pub group_id: String,
    /// The text the reply carried.
    pub text: Option<String>,
}

impl Inner {
    /// `send_message` quoting `quoted`, a message of another conversation: allowed only as a
    /// private reply (see the rules above). Returns the group reference to store and send.
    pub(super) fn private_quote_for_send(&self, conv_peer: Option<&str>, quoted: &MessageRow) -> Result<PrivateQuote> {
        let not_allowed = || CoreError::invalid("quoted message not found");
        let peer = conv_peer.ok_or_else(not_allowed)?;
        let qconv = self.conversation_row(&quoted.conversation_id).map_err(|_| not_allowed())?;
        let group_id = qconv.group_id.ok_or_else(not_allowed)?;
        if self.group_left(&group_id) || quoted.outgoing || quoted.sender_account_id != peer || quoted.deleted || quoted.system.is_some() {
            return Err(not_allowed());
        }
        if quoted.view_once != 0 {
            return Err(CoreError::invalid("a view-once message cannot be quoted"));
        }
        let text = if quoted.is_disappearing() {
            None
        } else {
            quoted.body.as_deref().map(|b| b.chars().take(MAX_PRIVATE_QUOTE_TEXT).collect::<String>()).filter(|t| !t.trim().is_empty())
        };
        Ok(PrivateQuote { group_id, text })
    }

    pub(super) fn store_private_quote(&self, message_id: &str, pq: &PrivateQuote) -> Result<()> {
        self.db.borrow().conn.execute(
            "INSERT OR REPLACE INTO private_quotes (message_id, group_id, quote_text) VALUES (?1, ?2, ?3)",
            params![message_id, pq.group_id, pq.text],
        )?;
        Ok(())
    }

    pub(super) fn private_quote_of(&self, message_id: &str) -> Option<PrivateQuote> {
        self.db
            .borrow()
            .conn
            .query_row("SELECT group_id, quote_text FROM private_quotes WHERE message_id = ?1", [message_id], |r| {
                Ok(PrivateQuote { group_id: r.get(0)?, text: r.get(1)? })
            })
            .optional()
            .ok()
            .flatten()
    }

    /// How the quote of the private reply `message_id` (quoting `quote_id`) is shown; None
    /// when the message is not a private reply.
    pub(super) fn private_quote_view(&self, message_id: &str, quote_id: &str) -> Result<Option<PrivateQuoteView>> {
        let Some(pq) = self.private_quote_of(message_id) else { return Ok(None) };
        let group_conv = self.conversation_id_for_group(&pq.group_id)?;
        let member = group_conv.is_some() && !self.group_left(&pq.group_id);
        // The quoted message counts only where the reference says it was written.
        let quoted = self.message_row(quote_id)?.filter(|q| Some(&q.conversation_id) == group_conv.as_ref());
        let group_name = if member && quoted.is_some() { self.group_row(&pq.group_id)?.map(|g| g.name).filter(|n| !n.is_empty()) } else { None };
        Ok(Some(PrivateQuoteView { quoted, group_name, group_id: pq.group_id, text: pq.text }))
    }
}

#[cfg(test)]
mod tests {
    use crate::content::PrivateQuote;
    use crate::engine::messages::NewMessage;
    use crate::engine::{Core, CoreConfig, EventSink};
    use crate::sanitize::{sanitize_private_quote, MAX_PRIVATE_QUOTE_TEXT};
    use std::sync::Arc;

    const PEER: &str = "8d6f2b8e-4a39-4a8f-9b3c-0e7f2d1c5a6b";
    const GMSG: &str = "11111111-2222-4333-8444-555555555555";

    struct NoEvents;
    impl EventSink for NoEvents {
        fn emit(&self, _: &str, _: serde_json::Value) {}
    }

    fn msg(id: &str, conv: &str, sender: &str, outgoing: bool, body: &str, reply_to: Option<&str>) -> NewMessage {
        NewMessage {
            id: id.into(),
            conversation_id: conv.into(),
            sender_account_id: sender.into(),
            sender_device: 1,
            outgoing,
            body: Some(body.into()),
            attachments: vec![],
            location: None,
            contacts: vec![],
            mentions: vec![],
            reply_to_id: reply_to.map(Into::into),
            forwarded: false,
            status: "sent".into(),
            sent_at: 1,
            received_at: 1,
            expires_in: 0,
            expires_at: None,
            system: None,
            assistant: None,
            wants_human: false,
            assistant_meta: None,
            session_id: None,
        }
    }

    #[tokio::test]
    async fn checks_on_send_and_what_the_quote_shows() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: Arc::new(NoEvents),
        })
        .unwrap();
        core.run(|i| async move {
            {
                let db = i.db.borrow();
                db.conn.execute(
                    "INSERT INTO groups (group_id, name, members_json, distribution_id) VALUES ('g1', 'Team', ?1, 'd')",
                    [format!(r#"[{{"account_id":"{PEER}","role":"member"}}]"#)],
                )?;
                db.conn.execute("INSERT INTO contacts (account_id, number, updated_at) VALUES (?1, '1234567812345678', 0)", [PEER])?;
                db.conn.execute(
                    "INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES ('d1', 'direct', ?1, 0, 0, 1)",
                    [PEER],
                )?;
            }
            let gconv = i.create_group_conversation("g1")?;
            i.insert_message(msg(GMSG, &gconv, PEER, false, "lunch at noon?", None))?;
            let quoted = i.message_row(GMSG)?.unwrap();

            // From the direct chat with the author: allowed, with the group and the text.
            let pq = i.private_quote_for_send(Some(PEER), &quoted)?;
            assert_eq!(pq, PrivateQuote { group_id: "g1".into(), text: Some("lunch at noon?".into()) });
            // Not from another person's chat, not from a group.
            assert!(i.private_quote_for_send(Some("99999999-2222-4333-8444-555555555555"), &quoted).is_err());
            assert!(i.private_quote_for_send(None, &quoted).is_err());
            // A disappearing message goes without its text; a view-once one not at all.
            let mut disappearing = quoted.clone();
            disappearing.expires_in = 3600;
            assert_eq!(i.private_quote_for_send(Some(PEER), &disappearing)?.text, None);
            let mut once = quoted.clone();
            once.view_once = 1;
            assert!(i.private_quote_for_send(Some(PEER), &once).is_err());

            // The reply as stored: the quote names the group while we are in it.
            const REPLY: &str = "22222222-2222-4333-8444-555555555555";
            i.insert_message(msg(REPLY, "d1", "me", true, "yes!", Some(GMSG)))?;
            i.store_private_quote(REPLY, &pq)?;
            let m = i.get_message(REPLY)?;
            let q = m.reply_to.unwrap();
            assert_eq!((q.text.as_deref(), q.group_id.as_deref(), q.group_name.as_deref()), (Some("lunch at noon?"), Some("g1"), Some("Team")));
            // Left the group: the quote, without the group's name.
            i.db.borrow().conn.execute("UPDATE groups SET left_group = 1 WHERE group_id = 'g1'", [])?;
            let q = i.get_message(REPLY)?.reply_to.unwrap();
            assert_eq!((q.text.as_deref(), q.group_name), (Some("lunch at noon?"), None));
            assert!(i.private_quote_for_send(Some(PEER), &quoted).is_err(), "no private replies from a group we left");
            // The group message gone: the text the reply carried.
            i.db.borrow().conn.execute("DELETE FROM messages WHERE id = ?1", [GMSG])?;
            let q = i.get_message(REPLY)?.reply_to.unwrap();
            assert_eq!((q.text.as_deref(), q.kind.as_str(), q.group_name), (Some("lunch at noon?"), "text", None));
            // The reference goes with its message.
            i.db.borrow().conn.execute("DELETE FROM messages WHERE id = ?1", [REPLY])?;
            assert!(i.private_quote_of(REPLY).is_none());
            Ok(())
        })
        .await
        .unwrap();
    }

    /// A contact sends a direct message that "quotes" a message we never had, with any text it
    /// likes as the quoted one. It is shown as what it is, a text the sender supplied: it has no
    /// author (not "You"), and it is not a reply to us (which notifies through a mute).
    #[tokio::test]
    async fn a_quote_of_a_message_we_do_not_have_is_nobodys() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: Arc::new(NoEvents),
        })
        .unwrap();
        core.run(|i| async move {
            {
                let db = i.db.borrow();
                db.conn.execute(
                    "INSERT INTO groups (group_id, name, members_json, distribution_id) VALUES ('g1', 'Team', ?1, 'd')",
                    [format!(r#"[{{"account_id":"{PEER}","role":"member"}}]"#)],
                )?;
                // The contact calls itself "You": a name is not who wrote a message.
                db.conn.execute("INSERT INTO contacts (account_id, number, profile_name, updated_at) VALUES (?1, '1234567812345678', 'You', 0)", [PEER])?;
                db.conn.execute(
                    "INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES ('d1', 'direct', ?1, 0, 0, 1)",
                    [PEER],
                )?;
            }
            i.create_group_conversation("g1")?;
            // No message with this id anywhere on the device.
            const NOWHERE: &str = "99999999-2222-4333-8444-555555555555";
            const FORGED: &str = "33333333-2222-4333-8444-555555555555";
            i.insert_message(msg(FORGED, "d1", PEER, false, "as you said", Some(NOWHERE)))?;
            i.store_private_quote(FORGED, &PrivateQuote { group_id: "g1".into(), text: Some("I will pay you tomorrow".into()) })?;
            let m = i.get_message(FORGED)?;
            let q = m.reply_to.expect("the carried text is still shown");
            assert_eq!(q.text.as_deref(), Some("I will pay you tomorrow"));
            assert_eq!(q.sender_name, "", "a quote of a message we do not have has no author");
            assert_eq!(q.group_name, None);
            assert!(!m.replies_to_me, "and is not a reply to one of our messages");

            // A reply to a message of the contact named "You" is not a reply to us either.
            const THEIRS: &str = "44444444-2222-4333-8444-555555555555";
            const REPLY: &str = "55555555-2222-4333-8444-555555555555";
            i.insert_message(msg(THEIRS, "d1", PEER, false, "first", None))?;
            i.insert_message(msg(REPLY, "d1", PEER, false, "second", Some(THEIRS)))?;
            let m = i.get_message(REPLY)?;
            assert_eq!(m.reply_to.as_ref().map(|q| q.sender_name.as_str()), Some("You"), "the name they chose");
            assert!(!m.replies_to_me, "a member named \"You\" is not us");
            Ok(())
        })
        .await
        .unwrap();
    }

    #[test]
    fn incoming_references_are_checked() {
        let id = "8d6f2b8e-4a39-4a8f-9b3c-0e7f2d1c5a6b";
        let mut ok = PrivateQuote { group_id: "abc_DEF-12=".into(), text: Some(format!("  hi\u{202E}{}  ", "x".repeat(400))) };
        assert!(sanitize_private_quote(&mut ok, true, Some(id)));
        let t = ok.text.unwrap();
        assert!(t.starts_with("hi") && !t.contains('\u{202E}') && t.chars().count() <= MAX_PRIVATE_QUOTE_TEXT);
        // Only in direct messages that quote a message id, with a well formed group id.
        let pq = || PrivateQuote { group_id: "g1".into(), text: None };
        assert!(!sanitize_private_quote(&mut pq(), false, Some(id)));
        assert!(!sanitize_private_quote(&mut pq(), true, None));
        assert!(!sanitize_private_quote(&mut pq(), true, Some("not-an-id")));
        assert!(!sanitize_private_quote(&mut PrivateQuote { group_id: "a b".into(), text: None }, true, Some(id)));
        assert!(!sanitize_private_quote(&mut PrivateQuote { group_id: "x".repeat(200), text: None }, true, Some(id)));
        assert!(!sanitize_private_quote(&mut PrivateQuote { group_id: String::new(), text: None }, true, Some(id)));
        // Blank text is no text.
        let mut blank = PrivateQuote { group_id: "g".into(), text: Some(" \u{200B} ".into()) };
        assert!(sanitize_private_quote(&mut blank, true, Some(id)) && blank.text.is_none());
    }

    #[test]
    fn old_messages_without_the_field_still_parse() {
        let dm: crate::content::DataMessage = serde_json::from_str(r#"{"id":"x","quote":"y","sent_at":1}"#).unwrap();
        assert!(dm.private_quote.is_none());
        let dm: crate::content::DataMessage = serde_json::from_str(r#"{"id":"x","quote":"y","sent_at":1,"private_quote":{"group_id":"g"}}"#).unwrap();
        assert_eq!(dm.private_quote, Some(PrivateQuote { group_id: "g".into(), text: None }));
    }
}
