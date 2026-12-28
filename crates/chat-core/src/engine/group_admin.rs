//! Group admin tools: member labels, ending a group, and deleting a removed member's messages.
//!
//! All three are end to end: the state lives on the members' devices, carried by group messages
//! (sender keys) that each device checks against its attested member list (engine/attest.rs),
//! never against the server's list or the message's own word. The server only sees an
//! ordinary group message. Older apps cannot decode these contents and drop them.
//!
//! - Labels ("🎤 Host", sanitize::clean_member_label): every member sets their own, unless the
//!   admins chose "only admins"; admins set anyone's. Every label carries the time it was set
//!   and the latest one wins, so devices agree whatever order the messages arrive in. An admin
//!   hands every label (and the rule) pairwise to a member who joins.
//! - Ending: an admin ends the group for good. Nobody sends to it anymore, its invite link and
//!   public name are removed, and the members may delete it. Whatever reaches the server after
//!   the end is dropped on arrival: messages, and changes to the messages that are there
//!   (reactions, edits, deletions, pins, votes...). "After" is judged by the time the server
//!   received it, not by the time its sender wrote in it: a modified app can write any time it
//!   likes (`closed_by_end`). For apps from before this, the admin also turns on "only admins
//!   send" so their composers close too.
//! - Deleting a member's messages: the admin who removes a member may delete everything that
//!   member sent to the group, for everyone, in one message. Each device marks the messages as
//!   deleted by that admin (as an admin's delete for everyone does, engine/receive.rs), and a
//!   late copy of one of them arriving afterwards is dropped.

use rusqlite::{params, OptionalExtension};

use super::send::Job;
use super::Inner;
use crate::content::{Content, MemberLabel};
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::{GroupEnd, GroupInfo, GroupSettingsPatch, UpdateGroupRequest};
use crate::util::now_ms;

/// How far in the future a time from someone else's clock may be (larger ones are cut to it,
/// so a label or rule cannot be pinned forever with a time in the year 3000).
const CLOCK_SKEW_MS: i64 = 5 * 60_000;

/// On a device that knows the end only by the ending admin's clock (the device that ended the
/// group; one that learned it from the backup), how long after it the server may still have
/// received something sent before the end: the admin's clock and the server's are not the same.
const END_TOLERANCE_MS: i64 = 60_000;

/// When the server received the message that ended the group (its clock), kept next to the
/// group: what the server received later was sent after the end.
fn end_received_key(group_id: &str) -> String {
    format!("group_end_received:{group_id}")
}

/// Whether something for a group that ended at `ended_at` (the admin's clock) is from after the
/// end. `sent_at`: the time its sender wrote in it; `received`: when the server received it (0:
/// unknown); `end_received`: when the server received the end itself, if this device knows.
///
/// The sender's time only ever counts against it. What decides is the server's time: later than
/// the end's own (or, where that is unknown, than the admin's time plus [`END_TOLERANCE_MS`]) is
/// after the end. With no server time at all, the moment it arrived here (`now`, our clock)
/// is held against the admin's time the same way.
pub(super) fn after_end(ended_at: i64, end_received: Option<i64>, sent_at: i64, received: i64, now: i64) -> bool {
    if sent_at > ended_at {
        return true;
    }
    // Server time against server time; anything else against the admin's time, with the room.
    let by_admin_clock = ended_at.saturating_add(END_TOLERANCE_MS);
    match end_received {
        _ if received <= 0 => now > by_admin_clock,
        Some(end) if end > 0 => received > end,
        _ => received > by_admin_clock,
    }
}

impl Inner {
    // -----------------------------------------------------------------------------------------
    // State
    // -----------------------------------------------------------------------------------------

    /// Who ended the group, and when (None while it goes on).
    pub(super) fn group_ended(&self, group_id: &str) -> Option<(String, i64)> {
        self.db
            .borrow()
            .conn
            .query_row(
                "SELECT ended_by, ended_at FROM groups WHERE group_id = ?1 AND ended_by IS NOT NULL",
                [group_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0))),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// The group's end as the UI shows it.
    pub(super) fn group_end_info(&self, conv_id: &str, group_id: &str) -> Option<GroupEnd> {
        let (by, at) = self.group_ended(group_id)?;
        let me = self.me().ok()?;
        let by_name = if by == me { "You".into() } else { self.member_name(conv_id, &by) };
        Some(GroupEnd { by, by_name, at })
    }

    pub(super) fn labels_admins_only(&self, group_id: &str) -> bool {
        self.db
            .borrow()
            .conn
            .query_row("SELECT labels_admins_only FROM groups WHERE group_id = ?1", [group_id], |r| r.get(0))
            .unwrap_or(false)
    }

    /// A member's label in a group (None when they have none).
    pub(super) fn member_label(&self, group_id: &str, account_id: &str) -> Option<String> {
        self.db
            .borrow()
            .conn
            .query_row(
                "SELECT label FROM group_labels WHERE group_id = ?1 AND account_id = ?2 AND label != ''",
                params![group_id, account_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// The label of a message's sender in a group conversation.
    pub(super) fn sender_label(&self, conv_id: &str, account_id: &str) -> Option<String> {
        self.db
            .borrow()
            .conn
            .query_row(
                "SELECT l.label FROM group_labels l JOIN conversations c ON c.group_id = l.group_id
                 WHERE c.id = ?1 AND l.account_id = ?2 AND l.label != ''",
                params![conv_id, account_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Every label of the group, removals included (for a member who joins).
    fn all_labels(&self, group_id: &str) -> Result<Vec<MemberLabel>> {
        let db = self.db.borrow();
        let mut st = db.conn.prepare("SELECT account_id, label, set_at FROM group_labels WHERE group_id = ?1")?;
        let rows = st.query_map([group_id], |r| Ok(MemberLabel { account: r.get(0)?, label: r.get(1)?, at: r.get(2)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Stores a label unless a newer one is stored; returns whether it changed.
    pub(super) fn store_label(&self, group_id: &str, l: &MemberLabel, set_by: &str) -> Result<bool> {
        let label = crate::sanitize::clean_member_label(&l.label);
        let n = self.db.borrow().conn.execute(
            "INSERT INTO group_labels (group_id, account_id, label, set_by, set_at) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(group_id, account_id) DO UPDATE SET label = excluded.label, set_by = excluded.set_by, set_at = excluded.set_at
             WHERE excluded.set_at > group_labels.set_at OR (excluded.set_at = group_labels.set_at AND excluded.label > group_labels.label)",
            params![group_id, l.account, label, set_by, l.at],
        )?;
        Ok(n > 0)
    }

    /// Stores the rule unless a newer one is stored; returns whether it changed.
    pub(super) fn store_labels_rule(&self, group_id: &str, admins_only: bool, at: i64) -> Result<bool> {
        let n = self.db.borrow().conn.execute(
            "UPDATE groups SET labels_admins_only = ?2, labels_rule_at = ?3 WHERE group_id = ?1 AND labels_rule_at < ?3",
            params![group_id, admins_only, at],
        )?;
        Ok(n > 0)
    }

    /// The group, for an action of ours: a group conversation we are still a member of, and
    /// not ended.
    fn require_live_group(&self, conv_id: &str) -> Result<String> {
        let gid = self.require_group_conv(conv_id)?;
        if self.group_left(&gid) {
            return Err(CoreError::new(ErrorCode::Forbidden, "you are no longer a member of this group"));
        }
        if self.group_ended(&gid).is_some() {
            return Err(CoreError::new(ErrorCode::Forbidden, "this group was ended"));
        }
        Ok(gid)
    }

    /// Refuses changes to an ended group (invite links, new members, settings).
    pub(super) fn require_not_ended(&self, group_id: &str) -> Result<()> {
        if self.group_ended(group_id).is_some() {
            return Err(CoreError::new(ErrorCode::Forbidden, "this group was ended"));
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Labels
    // -----------------------------------------------------------------------------------------

    /// Sets (or, with an empty or missing label, removes) a member's label. Our own: anyone,
    /// unless only admins set labels; someone else's: admins only.
    pub fn set_member_label(&self, conv_id: &str, account_id: &str, label: Option<&str>) -> Result<GroupInfo> {
        let gid = self.require_live_group(conv_id)?;
        let me = self.me()?;
        let admin = self.is_group_admin(&gid, &me);
        if account_id != me && !admin {
            return Err(CoreError::new(ErrorCode::Forbidden, "only admins can set the labels of other members"));
        }
        if account_id == me && !admin && self.labels_admins_only(&gid) {
            return Err(CoreError::new(ErrorCode::Forbidden, "only admins can set labels in this group"));
        }
        if !self.group_member_ids(&gid)?.iter().any(|m| m == account_id) {
            return Err(CoreError::invalid("not a member of this group"));
        }
        let clean = crate::sanitize::clean_member_label(label.unwrap_or_default());
        // Never older than what is stored (our clock may be behind the setter's).
        let stored_at: i64 = self
            .db
            .borrow()
            .conn
            .query_row("SELECT set_at FROM group_labels WHERE group_id = ?1 AND account_id = ?2", params![gid, account_id], |r| r.get(0))
            .optional()?
            .unwrap_or(0);
        let l = MemberLabel { account: account_id.to_string(), label: clean, at: now_ms().max(stored_at + 1) };
        self.store_label(&gid, &l, &me)?;
        self.enqueue(&Job::Group { group_id: gid.clone(), content: Content::GroupLabels { group_id: gid.clone(), labels: vec![l], admins_only: None, rule_at: 0 } })?;
        self.vault_put_group(&gid); // the group's vault record carries its labels (engine/vault.rs)
        self.emit_group(&gid);
        self.group_info(conv_id)
    }

    /// Who may set labels (admins): only admins, or every member their own.
    pub fn set_labels_admins_only(&self, conv_id: &str, admins_only: bool) -> Result<GroupInfo> {
        let gid = self.require_live_group(conv_id)?;
        self.require_admin(&gid)?;
        let stored_at: i64 = self.db.borrow().conn.query_row("SELECT labels_rule_at FROM groups WHERE group_id = ?1", [&gid], |r| r.get(0))?;
        let at = now_ms().max(stored_at + 1);
        self.store_labels_rule(&gid, admins_only, at)?;
        self.enqueue(&Job::Group {
            group_id: gid.clone(),
            content: Content::GroupLabels { group_id: gid.clone(), labels: vec![], admins_only: Some(admins_only), rule_at: at },
        })?;
        self.vault_put_group(&gid);
        self.emit_group(&gid);
        self.group_info(conv_id)
    }

    /// Hands every label and the rule to members who just joined (admins only: a member's
    /// copy of someone else's label would not be accepted).
    pub(super) fn send_labels_to(&self, group_id: &str, accounts: &[String]) -> Result<()> {
        let me = self.me()?;
        if !self.is_attested_admin(group_id, &me) {
            return Ok(());
        }
        let labels = self.all_labels(group_id)?;
        let (admins_only, rule_at): (bool, i64) = self.db.borrow().conn.query_row(
            "SELECT labels_admins_only, labels_rule_at FROM groups WHERE group_id = ?1",
            [group_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if labels.is_empty() && rule_at == 0 {
            return Ok(());
        }
        let content = Content::GroupLabels { group_id: group_id.to_string(), labels, admins_only: (rule_at > 0).then_some(admins_only), rule_at };
        for a in accounts.iter().filter(|a| **a != me) {
            self.enqueue(&Job::Account { account_id: a.clone(), content: content.clone() })?;
        }
        Ok(())
    }

    /// Labels (and the rule) from `sender`: an attested admin sets anything; another member
    /// only their own label, and only while every member may.
    pub(super) fn on_group_labels(&self, sender: &str, group_id: &str, labels: Vec<MemberLabel>, admins_only: Option<bool>, rule_at: i64) -> Result<()> {
        if !crate::util::is_id(group_id) || !self.is_attested_member(group_id, sender) || self.group_row(group_id)?.is_none() {
            log::warn!("ignoring labels for group {group_id} from {sender}: not a member");
            return Ok(());
        }
        // An ended group stays as it was: no labels or rules change in it anymore.
        if self.group_ended(group_id).is_some() {
            log::warn!("ignoring labels for the ended group {group_id} from {sender}");
            return Ok(());
        }
        let admin = self.is_attested_admin(group_id, sender);
        let limit = now_ms() + CLOCK_SKEW_MS;
        let mut changed = false;
        if let Some(rule) = admins_only {
            if admin && rule_at > 0 {
                changed |= self.store_labels_rule(group_id, rule, rule_at.min(limit))?;
            } else {
                log::warn!("ignoring a label rule for group {group_id} from non-admin {sender}");
            }
        }
        // A group of a few hundred members: more labels than that is not a real message.
        for l in labels.into_iter().take(1024) {
            if !crate::util::is_id(&l.account) {
                continue;
            }
            let allowed = admin || (l.account == sender && !self.labels_admins_only(group_id));
            if !allowed {
                log::warn!("ignoring a label for {} in group {group_id} from {sender}", l.account);
                continue;
            }
            let l = MemberLabel { at: l.at.clamp(0, limit), ..l };
            changed |= self.store_label(group_id, &l, sender)?;
        }
        if changed {
            self.vault_put_group(group_id);
            self.emit_group(group_id);
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Ending a group
    // -----------------------------------------------------------------------------------------

    /// Ends the group for good (admins): nobody can send to it anymore, its invite link stops
    /// working, and the members may delete it. Cannot be undone.
    pub async fn end_group(&self, conv_id: &str) -> Result<GroupInfo> {
        let gid = self.require_live_group(conv_id)?;
        self.require_admin(&gid)?;
        let me = self.me()?;
        let g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        // The link first: nobody joins a group that is ending.
        if g.public_name.is_some() {
            self.set_group_public(conv_id, None).await?;
        }
        if g.invite_on || g.invite_secret.is_some() {
            self.set_group_invite(super::invites::SetInviteRequest { conversation_id: conv_id.to_string(), enabled: false, approval: None, reset: false })
                .await?;
        }
        // Apps from before ending groups do not know it: for them the group closes with "only
        // admins send", which the server enforces. Required: a group that ended only for the
        // apps that know the end would leave the members on older ones writing into it, to
        // people whose apps drop what they write without a word. Not closed, not ended (and
        // nobody is told it ended); the admin sees the error and tries again.
        if !g.only_admins_send {
            let patch = GroupSettingsPatch { only_admins_send: Some(true), ..Default::default() };
            self.update_group(UpdateGroupRequest { conversation_id: conv_id.to_string(), name: None, description: None, avatar_path: None, settings: Some(patch) })
                .await
                .inspect_err(|e| log::warn!("ending group {gid}: could not close it for older apps, so it goes on: {e}"))?;
        }
        let at = now_ms();
        self.enqueue(&Job::Group { group_id: gid.clone(), content: Content::GroupEnded { group_id: gid.clone(), at } })?;
        self.apply_group_ended(conv_id, &gid, &me, at, 0)?;
        self.group_info(conv_id)
    }

    /// `received`: when the server received the message that ended the group (0: ended here).
    fn apply_group_ended(&self, conv_id: &str, group_id: &str, admin: &str, at: i64, received: i64) -> Result<()> {
        let n = self.db.borrow().conn.execute(
            "UPDATE groups SET ended_by = ?2, ended_at = ?3 WHERE group_id = ?1 AND ended_by IS NULL",
            params![group_id, admin, at],
        )?;
        if n == 0 {
            return Ok(());
        }
        if received > 0 {
            self.db.borrow().kv_set_json(&end_received_key(group_id), &received)?;
        }
        self.insert_system_message(conv_id, "group_ended", Some(admin.to_string()), vec![], None, Some(format!("end-{group_id}")), at)?;
        self.vault_put_group(group_id); // and its end
        self.emit_group(group_id);
        Ok(())
    }

    /// An attested admin ended the group, in a message the server received at `received` (its
    /// clock; 0: unknown).
    pub(super) fn on_group_ended(&self, sender: &str, group_id: &str, at: i64, received: i64) -> Result<()> {
        if !self.is_attested_admin(group_id, sender) {
            log::warn!("ignoring the end of group {group_id} from non-admin {sender}");
            return Ok(());
        }
        let Some(conv) = self.conversation_id_for_group(group_id)? else { return Ok(()) };
        let at = at.clamp(0, now_ms() + CLOCK_SKEW_MS);
        self.apply_group_ended(&conv, group_id, sender, at, received.max(0))
    }

    /// Our own message ending the group was received by the server at `received` (its clock):
    /// from now on this device judges by that, like everyone else, instead of by its own clock.
    pub(super) fn note_group_end_received(&self, group_id: &str, received: i64) {
        if received <= 0 || self.group_ended(group_id).is_none() {
            return;
        }
        let key = end_received_key(group_id);
        let known: Option<i64> = self.db.borrow().kv_get_json(&key).ok().flatten();
        if known.is_none() {
            if let Err(e) = self.db.borrow().kv_set_json(&key, &received) {
                log::warn!("group {group_id}: cannot keep when its end was received: {e}");
            }
        }
    }

    /// The end of the group of a conversation: (group id, when it ended by the admin's clock).
    fn conversation_end(&self, conv_id: &str) -> Option<(String, i64)> {
        self.db
            .borrow()
            .conn
            .query_row(
                "SELECT g.group_id, g.ended_at FROM conversations c JOIN groups g ON g.group_id = c.group_id WHERE c.id = ?1 AND g.ended_by IS NOT NULL",
                [conv_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0))),
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Refuses a change of ours to a message (a reaction, an edit, a deletion for everyone) in
    /// a group that ended: the others would drop it, and only this device would show it.
    pub(super) fn require_conversation_not_ended(&self, conv_id: &str) -> Result<()> {
        if self.conversation_end(conv_id).is_some() {
            return Err(CoreError::new(ErrorCode::Forbidden, "this group was ended"));
        }
        Ok(())
    }

    /// Whether a message stored with the sender's time `sent_at` is from after the group ended
    /// (it is dropped). The last line for every way a message is stored; what arrives from the
    /// network is judged before, by the server's time (`closed_by_end`).
    pub(super) fn sent_after_end(&self, conv_id: &str, sent_at: i64) -> bool {
        self.conversation_end(conv_id).is_some_and(|(_, end)| sent_at > end)
    }

    /// Whether something that arrived for a conversation (a message, or a change to one:
    /// reaction, edit, deletion, pin, vote...) is from after its group ended and must be dropped
    /// whole. `sent_at` is the sender's time, `received` the server's (0: unknown). See
    /// [`after_end`].
    pub(super) fn closed_by_end(&self, conv_id: &str, sent_at: i64, received: i64) -> bool {
        let Some((group_id, ended_at)) = self.conversation_end(conv_id) else { return false };
        let end_received: Option<i64> = self.db.borrow().kv_get_json(&end_received_key(&group_id)).ok().flatten();
        after_end(ended_at, end_received, sent_at, received, now_ms())
    }

    /// Deletes an ended group from this device: we leave it (if we had not) and its chat goes.
    pub async fn delete_ended_group(&self, conv_id: &str) -> Result<()> {
        let gid = self.require_group_conv(conv_id)?;
        if self.group_ended(&gid).is_none() {
            return Err(CoreError::invalid("this group was not ended"));
        }
        if !self.group_left(&gid) {
            self.leave_group(conv_id).await?;
        }
        self.delete_conversation(conv_id)
    }

    // -----------------------------------------------------------------------------------------
    // Removing a member with their messages
    // -----------------------------------------------------------------------------------------

    /// Removes a member (admins; removed members cannot rejoin with the link) and, with
    /// `delete_messages`, deletes everything they sent to the group for everyone.
    pub async fn remove_group_member_with(&self, conv_id: &str, account_id: &str, delete_messages: bool) -> Result<GroupInfo> {
        let gid = self.require_group_conv(conv_id)?;
        let me = self.me()?;
        if delete_messages && account_id != me {
            // Checked before the removal: it is ours to do only as an admin.
            self.require_admin(&gid)?;
        }
        let info = self.remove_group_member(conv_id, account_id).await?;
        if delete_messages && account_id != me {
            // The member is removed, whatever happens now: an error here would tell the admin
            // that nothing was done. What did not happen is said apart.
            if let Err(e) = self.delete_member_messages(conv_id, account_id) {
                log::warn!("removed {account_id} from group {gid}, but their messages could not be deleted: {e}");
                self.emit(
                    "member_messages_not_deleted",
                    &serde_json::json!({ "conversation_id": conv_id, "account_id": account_id, "error": e.to_string() }),
                );
            }
            return self.group_info(conv_id).or(Ok(info));
        }
        Ok(info)
    }

    /// Deletes every message `account_id` sent to the group, for everyone (admins).
    pub fn delete_member_messages(&self, conv_id: &str, account_id: &str) -> Result<()> {
        let gid = self.require_group_conv(conv_id)?;
        let me = self.me()?;
        if self.group_left(&gid) || !self.is_group_admin(&gid, &me) {
            return Err(CoreError::new(ErrorCode::Forbidden, "only admins can do this"));
        }
        if account_id == me || !crate::util::is_id(account_id) {
            return Err(CoreError::invalid("invalid member"));
        }
        let before = now_ms();
        self.enqueue(&Job::Group {
            group_id: gid.clone(),
            content: Content::GroupMemberMessagesDeleted { group_id: gid.clone(), account: account_id.to_string(), before },
        })?;
        self.apply_member_messages_deleted(conv_id, account_id, &me, before)
    }

    /// Marks them deleted by `admin` on this device, whoever's device it is: the author's own
    /// (a member whose messages were deleted without removing them) has them as sent messages.
    fn apply_member_messages_deleted(&self, conv_id: &str, account: &str, admin: &str, before: i64) -> Result<()> {
        let key = format!("member_messages_deleted:{conv_id}:{account}");
        let prev: Option<i64> = self.db.borrow().kv_get_json(&key)?;
        self.db.borrow().kv_set_json(&key, &prev.unwrap_or(0).max(before))?;
        let ids: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(
                "SELECT id FROM messages WHERE conversation_id = ?1 AND sender_account_id = ?2 AND sent_at <= ?3
                 AND kind != 'system' AND deleted = 0",
            )?;
            let ids = st.query_map(params![conv_id, account, before], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            ids
        };
        for id in &ids {
            self.mark_deleted_for_everyone(id)?;
            self.set_deleted_by(id, admin)?;
            self.emit_message(id, false);
            self.vault_put_message(id);
        }
        if !ids.is_empty() {
            self.emit_conversation(conv_id);
        }
        Ok(())
    }

    /// An attested admin deleted a member's messages.
    pub(super) fn on_member_messages_deleted(&self, sender: &str, group_id: &str, account: &str, before: i64) -> Result<()> {
        if !self.is_attested_admin(group_id, sender) || !crate::util::is_id(account) || account == sender {
            log::warn!("ignoring a deletion of {account}'s messages in group {group_id} from {sender}");
            return Ok(());
        }
        let Some(conv) = self.conversation_id_for_group(group_id)? else { return Ok(()) };
        // Never into the future: it would drop what the member sends after being added back.
        let before = before.min(now_ms() + CLOCK_SKEW_MS);
        self.apply_member_messages_deleted(&conv, account, sender, before)
    }

    /// Whether an incoming message is one an admin already deleted with all of its sender's
    /// messages (a late copy, e.g. resent after a decryption failure).
    pub(super) fn deleted_with_member(&self, conv_id: &str, sender: &str, sent_at: i64) -> bool {
        let before: Option<i64> = self.db.borrow().kv_get_json(&format!("member_messages_deleted:{conv_id}:{sender}")).ok().flatten();
        before.is_some_and(|b| sent_at <= b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{DataMessage, EditAction, PinAction, ReactionAction};
    use crate::engine::{Core, CoreConfig, EventSink};
    use std::sync::Arc;

    struct NoEvents;
    impl EventSink for NoEvents {
        fn emit(&self, _: &str, _: serde_json::Value) {}
    }

    fn core() -> (Core, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: Arc::new(NoEvents),
        })
        .unwrap();
        (core, dir)
    }

    const MEMBER: &str = "11111111-1111-4111-8111-111111111111";
    const ADMIN: &str = "22222222-2222-4222-8222-222222222222";
    const GROUP: &str = "33333333-3333-4333-8333-333333333333";

    fn mid(n: u32) -> String {
        format!("00000000-0000-4000-8000-{n:012}")
    }

    /// A group conversation "g" with an admin and a member, as the admins confirmed it.
    fn insert_group(i: &Inner) {
        let db = i.db.borrow();
        let members = format!(r#"[{{"account_id":"{MEMBER}","role":"member"}},{{"account_id":"{ADMIN}","role":"admin"}}]"#);
        db.conn.execute("INSERT INTO groups (group_id, name, members_json, distribution_id) VALUES (?1, 'Crew', ?2, 'd')", params![GROUP, members]).unwrap();
        db.conn
            .execute("INSERT INTO conversations (id, kind, group_id, created_at, updated_at, accepted) VALUES ('g', 'group', ?1, 0, 0, 1)", [GROUP])
            .unwrap();
        let list = [(MEMBER.to_string(), "member".to_string()), (ADMIN.to_string(), "admin".to_string())].into_iter().collect();
        db.kv_set_json(&format!("group_attested:{GROUP}"), &crate::engine::attest::Attested { revision: 1, members: list, ..Default::default() }).unwrap();
    }

    fn insert_message(i: &Inner, id: &str, sender: &str, outgoing: bool, sent_at: i64) {
        i.db.borrow()
            .conn
            .execute(
                "INSERT INTO messages (id, conversation_id, sender_account_id, outgoing, kind, body, status, sent_at, received_at)
                 VALUES (?1, 'g', ?2, ?3, 'text', 'hi', 'received', ?4, ?4)",
                params![id, sender, outgoing, sent_at],
            )
            .unwrap();
    }

    fn reactions(i: &Inner, id: &str) -> i64 {
        i.db.borrow().conn.query_row("SELECT COUNT(*) FROM reactions WHERE message_id = ?1", [id], |r| r.get(0)).unwrap()
    }

    fn dm(n: u32, sent_at: i64) -> DataMessage {
        DataMessage { id: mid(n), sent_at, group_id: Some(GROUP.into()), ..Default::default() }
    }

    /// Ending a group closes it on the server first ("only admins send"), which is all that
    /// stops members on apps from before the end. When that fails the group is not ended:
    /// nothing is stored, nobody is told, and the admin gets the error.
    #[tokio::test]
    async fn a_group_the_server_did_not_close_is_not_ended() {
        use crate::engine::backup::test_support::{sign_in, ME};
        let (core, _dir) = core();
        core.run(|i| async move {
            sign_in(&i)?; // its server is an address where nothing answers
            insert_group(&i);
            let members = format!(r#"[{{"account_id":"{MEMBER}","role":"member"}},{{"account_id":"{ME}","role":"admin"}}]"#);
            i.db.borrow().conn.execute("UPDATE groups SET members_json = ?2, group_key = ?3 WHERE group_id = ?1", params![GROUP, members, vec![4u8; 32]])?;
            let ends = |i: &Inner| -> i64 {
                i.db.borrow().conn.query_row("SELECT COUNT(*) FROM outbox WHERE job LIKE '%group_ended%'", [], |r| r.get(0)).unwrap()
            };
            assert!(i.end_group("g").await.is_err(), "the server did not close the group");
            assert!(i.group_ended(GROUP).is_none(), "so it goes on");
            assert_eq!(ends(&i), 0, "and nobody is told it ended");
            // Already closed on the server (the step has nothing to do): the end needs no more.
            i.db.borrow().conn.execute("UPDATE groups SET only_admins_send = 1 WHERE group_id = ?1", [GROUP])?;
            let g = i.end_group("g").await?;
            assert!(g.ended.is_some());
            assert_eq!(ends(&i), 1);
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    #[test]
    fn the_servers_time_decides_what_is_after_the_end() {
        let (end, end_received, now) = (1_000_000, Some(1_000_500), 9_000_000);
        // Received by the server before it received the end: taken, even when it arrives late.
        assert!(!after_end(end, end_received, end - 10, 1_000_400, now));
        assert!(!after_end(end, end_received, end - 10, 1_000_500, now));
        // Received after: dropped, whatever time its sender wrote in it.
        assert!(after_end(end, end_received, end - 10, 1_000_501, now));
        assert!(after_end(end, end_received, 0, 5_000_000, now));
        // The sender's own time after the end: dropped as before.
        assert!(after_end(end, end_received, end + 1, 1_000_400, now));
        // No server time: the moment it arrived here counts (long after the end).
        assert!(after_end(end, end_received, end - 10, 0, now));
        assert!(!after_end(end, end_received, end - 10, 0, 1_000_300));
        // A device that has only the admin's time (it ended the group itself): a little room
        // for the difference between the two clocks, no more.
        assert!(!after_end(end, None, end - 10, end + END_TOLERANCE_MS, now));
        assert!(after_end(end, None, end - 10, end + END_TOLERANCE_MS + 1, now));
        assert!(after_end(end, Some(0), end - 10, end + END_TOLERANCE_MS + 1, now));
    }

    /// Once a group ended, a member with a modified app gets nothing into it: not a message
    /// with an earlier time written in it, not a reaction, an edit, a deletion or a pin.
    #[tokio::test]
    async fn an_ended_group_takes_nothing_more() {
        let (core, _dir) = core();
        core.run(|i| async move {
            insert_group(&i);
            let now = now_ms();
            let (before, ended_at) = (now - 600_000, now - 300_000);
            // The server's clock is not ours: its times are a day ahead in this test.
            let server = |local: i64| local + 86_400_000;
            insert_message(&i, &mid(1), MEMBER, false, before);
            insert_message(&i, &mid(2), ADMIN, false, before);

            // Not everyone can end a group, or delete a member's messages: admins as this
            // device knows them. A member's word for either is ignored.
            i.on_group_ended(MEMBER, GROUP, ended_at, server(ended_at))?;
            assert!(i.group_ended(GROUP).is_none(), "a member cannot end the group");
            i.on_group_ended("99999999-9999-4999-8999-999999999999", GROUP, ended_at, server(ended_at))?;
            assert!(i.group_ended(GROUP).is_none(), "nor can a stranger");
            i.on_member_messages_deleted(MEMBER, GROUP, ADMIN, now)?;
            assert!(!i.message_row(&mid(2))?.unwrap().deleted, "a member cannot delete the admin's messages");
            assert!(!i.deleted_with_member("g", ADMIN, before));

            // While the group goes on, a reaction counts.
            let react = |n: u32, target: u32, emoji: &str, at: i64| DataMessage {
                reaction: Some(ReactionAction { target_id: mid(target), emoji: Some(emoji.into()) }),
                ..dm(n, at)
            };
            i.apply_data_received("g", MEMBER, 1, react(100, 1, "👍", before + 1), false, server(before + 1))?;
            assert_eq!(reactions(&i, &mid(1)), 1);

            // The admin ends it.
            i.on_group_ended(ADMIN, GROUP, ended_at, server(ended_at))?;
            assert_eq!(i.group_ended(GROUP), Some((ADMIN.to_string(), ended_at)));

            // After the end, with a time from before the end written in each of them:
            let late = server(now);
            // a message,
            let text = DataMessage { body: Some("still here".into()), ..dm(101, before + 2) };
            i.apply_data_received("g", MEMBER, 1, text.clone(), false, late)?;
            assert!(i.message_row(&mid(101))?.is_none(), "a back-dated message is not stored");
            assert!(i.closed_by_end("g", before + 2, late));
            // a reaction (and the removal of one),
            i.apply_data_received("g", ADMIN, 1, react(102, 1, "🎉", before + 3), false, late)?;
            assert_eq!(reactions(&i, &mid(1)), 1, "no reaction after the end");
            let unreact = DataMessage { reaction: Some(ReactionAction { target_id: mid(1), emoji: None }), ..dm(103, before + 3) };
            i.apply_data_received("g", MEMBER, 1, unreact, false, late)?;
            assert_eq!(reactions(&i, &mid(1)), 1, "nor one taken back");
            // an edit,
            let edit = DataMessage { edit: Some(EditAction { target_id: mid(1), body: "changed".into(), mentions: vec![], everyone: None }), ..dm(104, before + 4) };
            i.apply_data_received("g", MEMBER, 1, edit, false, late)?;
            assert_eq!(i.message_row(&mid(1))?.unwrap().body.as_deref(), Some("hi"), "no edit after the end");
            // a deletion (by its author, and by the admin),
            for (n, who) in [(105, MEMBER), (106, ADMIN)] {
                let delete = DataMessage { delete: Some(mid(1)), ..dm(n, before + 5) };
                i.apply_data_received("g", who, 1, delete, false, late)?;
                assert!(!i.message_row(&mid(1))?.unwrap().deleted, "no deletion after the end");
            }
            // a pin.
            let pin = DataMessage { pin: Some(PinAction { target_id: mid(1), seconds: 0, unpin: false }), ..dm(107, before + 6) };
            i.apply_data_received("g", ADMIN, 1, pin, false, late)?;
            assert!(i.pinned_messages("g")?.is_empty(), "no pin after the end");
            // With no server time at all, the moment it arrives counts: after the end.
            i.apply_data("g", MEMBER, 1, text, false)?;
            assert!(i.message_row(&mid(101))?.is_none());

            // What the server had received before the end still counts when it arrives late
            // (devices that were offline end up with the same chat as the others).
            i.apply_data_received("g", ADMIN, 1, react(108, 1, "🎉", before + 7), false, server(ended_at) - 1)?;
            assert_eq!(reactions(&i, &mid(1)), 2);
            // Nor does this device change anything in it itself (the others would drop it).
            assert!(i.react(&mid(1), Some("👍".into())).is_err(), "no reaction of ours after the end");
            assert!(i.delete_message(&mid(1), true).is_err(), "no deletion for everyone of ours after the end");
            // Labels do not change anymore either.
            let label = MemberLabel { account: MEMBER.into(), label: "late".into(), at: now };
            i.on_group_labels(ADMIN, GROUP, vec![label], None, 0)?;
            assert!(i.member_label(GROUP, MEMBER).is_none());
            Ok(())
        })
        .await
        .unwrap();
    }

    /// An admin deletes everything a member sent: on the member's own devices too, where those
    /// messages are the ones they sent. A member's word for it is ignored.
    #[tokio::test]
    async fn member_messages_are_deleted_on_their_authors_devices() {
        let (core, _dir) = core();
        core.run(|i| async move {
            insert_group(&i);
            let now = now_ms();
            // On the author's device: sent messages (outgoing). On the others': received.
            insert_message(&i, &mid(1), MEMBER, true, now - 3_000);
            insert_message(&i, &mid(2), MEMBER, false, now - 2_000);
            insert_message(&i, &mid(3), ADMIN, false, now - 1_000);
            i.on_member_messages_deleted(MEMBER, GROUP, ADMIN, now)?;
            assert!(!i.message_row(&mid(3))?.unwrap().deleted, "not by a member");
            i.on_member_messages_deleted(ADMIN, GROUP, MEMBER, now)?;
            for n in [1, 2] {
                let m = i.message_row(&mid(n))?.unwrap();
                assert!(m.deleted && m.deleted_by.as_deref() == Some(ADMIN), "message {n} is deleted by the admin");
            }
            assert!(!i.message_row(&mid(3))?.unwrap().deleted, "only that member's");
            // A late copy of one of them, from another of the author's devices, stays deleted.
            let copy = DataMessage { body: Some("again".into()), ..dm(4, now - 2_500) };
            i.apply_data("g", MEMBER, 2, copy, true)?;
            assert!(i.message_row(&mid(4))?.is_none());
            Ok(())
        })
        .await
        .unwrap();
    }
}
