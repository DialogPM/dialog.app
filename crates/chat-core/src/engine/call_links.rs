//! Call links.
//!
//! A call link is a room for a call that is not tied to a chat: whoever holds its link can
//! join its call, now or later, for as long as the link works. Like a conference
//! (engine/conferences.rs) it is an ordinary (v1) group made for it, plus a [`CallLinkMeta`]
//! in the group's end-to-end encrypted metadata (who made it, when it expires, whether it was
//! deleted). People join with the group's invite link (engine/invites.rs); its call is the
//! group's call (engine/group_calls.rs), the same full mesh with the same limit of
//! [`MAX_PEOPLE`] devices. The group is not shown among the chats: the apps list it in the
//! Calls tab instead.
//!
//! "Approve new participants" is the invite link's approval: whoever opens the link asks to
//! join and waits (the lobby) until an admin lets them in or turns them away. Turned away, they
//! are banned from joining with the link (server side, engine/group_bans.rs); replacing the
//! link ([`Inner::reset_call_link`]) lifts the bans this device's admin gave, so the denied
//! cannot try again with this link but can with the next one.
//!
//! What the server sees: a group with an invite link, as for any group. It does not learn
//! that the group is a call link, its name, its expiry or who is in its call.
//!
//! What only honest clients enforce (the server knows none of it): the expiry, and that a
//! deleted link's group is no longer offered. The creator's device turns the link off on the
//! server when it is deleted; anyone can still be stopped at the door by approval.
//!
//! Which groups are call links is decided once, never by whoever rewrites the metadata later
//! (any member may edit an ordinary group's metadata, and the server does not see what is in
//! it). A group is a call link here when this device made it as one, joined it with a call
//! link, or learned of the group with the call link already in its metadata, written where
//! only admins write (`only_admins_edit`) and naming an attested admin (engine/attest.rs) as
//! its creator. A group already known as an ordinary one stays one whatever its metadata says
//! afterwards, and a call link stays one. A change to a known call link (its expiry, that it
//! was deleted) read from the metadata is kept aside until one of the group's attested admins
//! says the metadata changed ([`Inner::confirm_call_link_change`]). See [`meta_read`].

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::invites::SetInviteRequest;
use super::Inner;
use crate::content::{CallLinkMeta, GroupChange, GroupMetadata};
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::{CreateGroupRequest, GroupSettingsPatch, UpdateGroupRequest};
use crate::util::now_ms;

/// Devices in a call link's call (the call is a full mesh, see engine/group_calls.rs).
pub const MAX_PEOPLE: usize = super::group_calls::MAX_PARTICIPANTS;
/// An expiry at most this far ahead.
const MAX_AHEAD_MS: i64 = 366 * 86_400_000;
/// Local store (kv): the call link of a group, from its metadata.
const META_KEY: &str = "call_link:";
/// Local store (kv): accounts this device turned away while the current link was in use.
const DENIED_KEY: &str = "call_link_denied:";
/// Local store (kv): a call link read from the metadata of a group we are only now learning
/// of, until the group has an attested member list to check its creator against.
const FIRST_KEY: &str = "call_link_first:";
/// Local store (kv): a change to a call link read from the metadata, until an admin confirms it.
const CHANGE_KEY: &str = "call_link_change:";
/// Local store (kv): the group is an ordinary one (its metadata was read and it was not a call
/// link); metadata naming a call link later does not make it one.
const ORDINARY_KEY: &str = "call_link_not:";

/// A call link as received: None when it is not usable at all.
pub fn clean_meta(m: &CallLinkMeta) -> Option<CallLinkMeta> {
    if !crate::util::is_id(&m.created_by) {
        return None;
    }
    Some(CallLinkMeta { created_by: m.created_by.clone(), expires_at: m.expires_at.filter(|t| *t > 0), deleted: m.deleted })
}

/// What a read of a group's metadata means for its call link.
#[derive(Debug, Clone, PartialEq)]
pub enum MetaRead {
    /// What is stored stays (a call link stays the call link it is).
    Keep,
    /// The group is an ordinary one, from now on.
    Ordinary,
    /// A group we are only now learning of says it is a call link: it is one if its creator
    /// is an attested admin.
    Candidate(CallLinkMeta),
    /// The call link we know has another expiry or was deleted: taken once an attested admin
    /// says the metadata changed.
    Change(CallLinkMeta),
}

/// Decides what the call link in a group's metadata (`read`) means, given the one stored here.
/// `known_ordinary`: the group's metadata was read before and it was not a call link.
/// `admins_only_edit`: only admins write the group's metadata (the server enforces it; every
/// call link is made so). `sole_member`: our account, when the attested list holds nobody else
/// (the metadata is then ours: a call link another of our devices has just made).
pub fn meta_read(
    stored: Option<&CallLinkMeta>,
    read: Option<&CallLinkMeta>,
    known_ordinary: bool,
    admins_only_edit: bool,
    sole_member: Option<&str>,
) -> MetaRead {
    match (stored, read.and_then(clean_meta)) {
        // A call link stays one, of the same creator; nobody turns it into a chat.
        (Some(_), None) => MetaRead::Keep,
        (Some(s), Some(r)) if r.created_by != s.created_by || r == *s => MetaRead::Keep,
        (Some(_), Some(r)) => MetaRead::Change(r),
        (None, Some(r)) if admins_only_edit && (!known_ordinary || sole_member == Some(r.created_by.as_str())) => MetaRead::Candidate(r),
        // An ordinary group stays one, whatever a member writes into its metadata.
        (None, _) => MetaRead::Ordinary,
    }
}

pub fn expired(m: &CallLinkMeta, now: i64) -> bool {
    m.expires_at.is_some_and(|t| now > t)
}

/// Why the link cannot be used now (to join, or to start its call), if so.
pub fn refusal(m: &CallLinkMeta, now: i64) -> Option<CoreError> {
    if m.deleted || expired(m, now) {
        Some(CoreError::new(ErrorCode::CallLinkEnded, "this call link no longer works"))
    } else {
        None
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateCallLinkRequest {
    pub name: String,
    /// "Approve new participants" (on unless said otherwise).
    #[serde(default = "approval_default")]
    pub approval: bool,
    /// UTC milliseconds; None: no expiry.
    #[serde(default)]
    pub expires_at: Option<i64>,
}

fn approval_default() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateCallLinkRequest {
    pub conversation_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub approval: Option<bool>,
    /// A new expiry (UTC milliseconds); see `clear_expiry`.
    #[serde(default)]
    pub expires_at: Option<i64>,
    /// The link stops expiring.
    #[serde(default)]
    pub clear_expiry: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CallLinkOnRequest {
    pub conversation_id: String,
    /// false: the link stops working (revoked); true: a new link is made.
    pub on: bool,
}

/// A call link we are in.
#[derive(Debug, Clone, Serialize)]
pub struct CallLink {
    pub conversation_id: String,
    pub group_id: String,
    pub name: String,
    /// The link (admins, while it is on).
    pub link: Option<String>,
    /// The link works (as the server says; admins know it).
    pub link_on: bool,
    /// "Approve new participants".
    pub approval: bool,
    pub expires_at: Option<i64>,
    pub expired: bool,
    pub created_by: String,
    /// We made it.
    pub mine: bool,
    /// We are one of its admins (we let people in, change and delete it).
    pub admin: bool,
    pub member_count: usize,
    pub max_people: usize,
    /// People waiting to be let in (admins).
    pub join_requests: i64,
}

/// What a link says about its call link before joining (part of `InvitePreview`).
#[derive(Debug, Clone, Serialize)]
pub struct CallLinkPreview {
    pub expires_at: Option<i64>,
    /// The link no longer lets anyone in (expired or deleted).
    pub ended: bool,
    pub max_people: usize,
}

pub fn preview_of(m: &CallLinkMeta, now: i64) -> CallLinkPreview {
    CallLinkPreview { expires_at: m.expires_at, ended: refusal(m, now).is_some(), max_people: MAX_PEOPLE }
}

fn check_expiry(expires_at: Option<i64>, now: i64) -> Result<()> {
    match expires_at {
        Some(t) if t <= now || t > now + MAX_AHEAD_MS => Err(CoreError::invalid("the expiry must be between now and a year from now")),
        _ => Ok(()),
    }
}

impl Inner {
    /// The call link of a group, if it is one.
    pub(super) fn call_link_meta(&self, group_id: &str) -> Option<CallLinkMeta> {
        self.db.borrow().kv_get_json(&format!("{META_KEY}{group_id}")).ok().flatten()
    }

    /// Keeps the group's call link (or forgets it). Only for what this device knows first
    /// hand: a call link it makes, changes or joins with its link. What the group's metadata
    /// says goes through [`Self::note_call_link_read`].
    pub(super) fn store_call_link_meta(&self, group_id: &str, meta: Option<&CallLinkMeta>) -> Result<()> {
        let key = format!("{META_KEY}{group_id}");
        let db = self.db.borrow();
        db.kv_delete(&format!("{FIRST_KEY}{group_id}"))?;
        db.kv_delete(&format!("{CHANGE_KEY}{group_id}"))?;
        match meta.and_then(clean_meta) {
            Some(m) => {
                db.kv_delete(&format!("{ORDINARY_KEY}{group_id}"))?;
                db.kv_set_json(&key, &m)
            }
            None => db.kv_delete(&key),
        }
    }

    /// The group's metadata was read (a sync): what it says about a call link, see
    /// [`meta_read`]. `first_read`: nothing of the group's metadata was known here before.
    /// Followed by [`Self::settle_call_link_read`] once the sync is over.
    pub(super) fn note_call_link_read(&self, group_id: &str, read: Option<&CallLinkMeta>, first_read: bool, admins_only_edit: bool) -> Result<()> {
        self.note_call_link_read_as(&self.me()?, group_id, read, first_read, admins_only_edit)
    }

    /// [`Self::note_call_link_read`] on the device of the account `me`.
    fn note_call_link_read_as(&self, me: &str, group_id: &str, read: Option<&CallLinkMeta>, first_read: bool, admins_only_edit: bool) -> Result<()> {
        let stored = self.call_link_meta(group_id);
        let alone = self.attested(group_id).is_some_and(|a| a.members.len() == 1 && a.is_admin(me));
        let db = self.db.borrow();
        let known_ordinary = !first_read || db.kv_get(&format!("{ORDINARY_KEY}{group_id}"))?.is_some();
        let change_key = format!("{CHANGE_KEY}{group_id}");
        let first_key = format!("{FIRST_KEY}{group_id}");
        match meta_read(stored.as_ref(), read, known_ordinary, admins_only_edit, alone.then_some(me)) {
            MetaRead::Keep => {
                if stored.as_ref() != read.and_then(clean_meta).as_ref() {
                    log::warn!("group {group_id}: its metadata no longer names the call link it is; keeping it");
                }
                db.kv_delete(&change_key)
            }
            MetaRead::Change(m) => db.kv_set_json(&change_key, &m),
            MetaRead::Candidate(m) => db.kv_set_json(&first_key, &m),
            MetaRead::Ordinary => {
                if read.is_some() {
                    log::warn!("group {group_id}: ignoring a call link written into the metadata of an ordinary group");
                }
                db.kv_delete(&first_key)?;
                db.kv_set_json(&format!("{ORDINARY_KEY}{group_id}"), &true)
            }
        }
    }

    /// After a sync: a call link read from the metadata of a group we are only now learning of
    /// counts when its creator is an attested admin; without an attested list yet it waits.
    pub(super) fn settle_call_link_read(&self, group_id: &str) -> Result<()> {
        let first_key = format!("{FIRST_KEY}{group_id}");
        let Some(m) = self.db.borrow().kv_get_json::<CallLinkMeta>(&first_key)? else { return Ok(()) };
        let creator_is_admin = self.attested(group_id).map(|a| a.is_admin(&m.created_by));
        match creator_is_admin {
            None => {}
            Some(true) => {
                self.store_call_link_meta(group_id, Some(&m))?;
                self.emit_group(group_id);
            }
            Some(false) => {
                log::warn!("group {group_id}: its metadata names a call link of {}, who is not an admin; an ordinary group", m.created_by);
                let db = self.db.borrow();
                db.kv_delete(&first_key)?;
                db.kv_set_json(&format!("{ORDINARY_KEY}{group_id}"), &true)?;
            }
        }
        Ok(())
    }

    /// An attested admin (or another of our devices) said the group's metadata changed: the
    /// call link's change read from it (expiry, deleted) counts now.
    pub(super) fn confirm_call_link_change(&self, group_id: &str) -> Result<()> {
        let change_key = format!("{CHANGE_KEY}{group_id}");
        let Some(m) = self.db.borrow().kv_get_json::<CallLinkMeta>(&change_key)? else { return Ok(()) };
        if self.call_link_meta(group_id).is_some_and(|s| s.created_by == m.created_by) {
            self.store_call_link_meta(group_id, Some(&m))?;
            self.emit_group(group_id);
        } else {
            self.db.borrow().kv_delete(&change_key)?;
        }
        Ok(())
    }

    /// We no longer wait to be let into the group (the request was withdrawn or turned down):
    /// the call link remembered from its link when we asked goes, unless we are in the group.
    pub(super) fn forget_requested_call_link(&self, group_id: &str) -> Result<()> {
        if self.group_row(group_id)?.is_none() {
            self.store_call_link_meta(group_id, None)?;
        }
        Ok(())
    }

    /// Whether the group is a call link (its chat is not listed among the chats).
    pub(super) fn is_call_link_group(&self, group_id: &str) -> bool {
        self.db.borrow().kv_get(&format!("{META_KEY}{group_id}")).ok().flatten().is_some()
    }

    pub(super) fn call_link_of(&self, conv_id: &str, group_id: &str) -> Option<CallLink> {
        let m = self.call_link_meta(group_id)?;
        let g = self.group_row(group_id).ok().flatten()?;
        // Just let in from the lobby: listed once its metadata (the name) has been read.
        if g.is_left() || g.name.is_empty() {
            return None;
        }
        let me = self.me().ok()?;
        let admin = g.members.iter().any(|x| x.account_id == me && x.role == "admin");
        let now = now_ms();
        Some(CallLink {
            conversation_id: conv_id.to_string(),
            group_id: group_id.to_string(),
            name: g.name.clone(),
            link: if admin && g.invite_on { g.invite_secret.as_deref().map(|s| self.invite_link_of(s)) } else { None },
            link_on: g.invite_on,
            approval: g.invite_approval,
            expires_at: m.expires_at,
            expired: expired(&m, now),
            mine: m.created_by == me,
            admin,
            member_count: g.members.len(),
            max_people: MAX_PEOPLE,
            join_requests: if admin { g.join_requests_count() } else { 0 },
            created_by: m.created_by,
        })
    }

    /// The call links we are in (not deleted), newest first.
    pub fn list_call_links(&self) -> Result<Vec<CallLink>> {
        let keys: Vec<String> = self
            .db
            .borrow()
            .conn
            .prepare("SELECT key FROM kv WHERE key LIKE 'call_link:%'")
            .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())?;
        let mut out = Vec::new();
        for key in keys {
            let gid = &key[META_KEY.len()..];
            if self.call_link_meta(gid).is_none_or(|m| m.deleted) {
                continue;
            }
            let Some(conv) = self.conversation_id_for_group(gid)? else { continue };
            if let Some(c) = self.call_link_of(&conv, gid) {
                let at = self.group_row(gid)?.map(|g| g.created_at_ms()).unwrap_or(0);
                out.push((at, c));
            }
        }
        out.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(out.into_iter().map(|(_, c)| c).collect())
    }

    pub fn get_call_link(&self, conv_id: &str) -> Result<Option<CallLink>> {
        let Some(gid) = self.conversation_row(conv_id)?.group_id else { return Ok(None) };
        Ok(self.call_link_of(conv_id, &gid))
    }

    fn require_call_link(&self, conv_id: &str) -> Result<(String, CallLinkMeta)> {
        let gid = self.require_group_conv(conv_id)?;
        let m = self.call_link_meta(&gid).ok_or_else(|| CoreError::invalid("not a call link"))?;
        Ok((gid, m))
    }

    fn call_link_result(&self, conv_id: &str, gid: &str) -> Result<CallLink> {
        self.emit_group(gid);
        self.call_link_of(conv_id, gid).ok_or_else(|| CoreError::internal("call link not stored"))
    }

    /// Rewrites the group's metadata with this invite secret and call link.
    async fn put_call_link_metadata(&self, gid: &str, invite: Option<String>, meta: &CallLinkMeta) -> Result<()> {
        let g = self.group_row(gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        let key = self.group_key(gid)?;
        let avatar = self.current_group_avatar(gid, &key).await;
        let md = GroupMetadata { name: g.name, description: g.description, avatar, invite, conference: None, call_link: Some(meta.clone()) };
        let _: serde_json::Value = self
            .session()?
            .api
            .put(
                &format!("/v1/groups/{gid}/metadata"),
                &json!({ "metadata": self.seal_metadata(&key, &md)?, "avatar_id": md.avatar.as_ref().map(|a| a.cdn_id.clone()) }),
            )
            .await?;
        self.store_call_link_meta(gid, Some(meta))
    }

    /// Creates a call link: its group (only us in it), the link, approval as asked.
    pub async fn create_call_link(&self, req: CreateCallLinkRequest) -> Result<CallLink> {
        let name: String = req.name.trim().chars().take(100).collect();
        if name.is_empty() {
            return Err(CoreError::invalid("a call link needs a name"));
        }
        check_expiry(req.expires_at, now_ms())?;
        let meta = CallLinkMeta { created_by: self.me()?, expires_at: req.expires_at, deleted: false };
        // Only admins rewrite its metadata (the server enforces it), so nobody else changes the
        // expiry; nothing written there disappears by default.
        let settings = GroupSettingsPatch { only_admins_edit: Some(true), disappearing_seconds: Some(0), ..Default::default() };
        let conv = self
            .create_group_v1(CreateGroupRequest { name, description: None, member_account_ids: vec![], avatar_path: None, settings: Some(settings) })
            .await?;
        let gid = conv.group_id.clone().ok_or_else(|| CoreError::internal("group without id"))?;
        // Not listed among the chats from the first moment.
        self.store_call_link_meta(&gid, Some(&meta))?;
        let secret = super::invites::new_invite_secret();
        let published = async {
            self.put_call_link_metadata(&gid, Some(secret.clone()), &meta).await?;
            self.db.borrow().conn.execute("UPDATE groups SET invite_secret = ?2 WHERE group_id = ?1", params![gid, secret])?;
            self.publish_invite(&gid, &secret, req.approval).await?;
            self.sync_group(&gid, None).await
        }
        .await;
        if let Err(e) = published {
            // Not half a call link: the group we just made is left again.
            if let Err(e2) = self.leave_group(&conv.id).await {
                log::warn!("call link cleanup: {e2}");
            }
            let _ = self.delete_conversation(&conv.id);
            let _ = self.store_call_link_meta(&gid, None);
            return Err(e.context("call link"));
        }
        // Our other devices may have read the group's metadata before the call link was in it:
        // they read it again (nobody else is in the group yet).
        if let Err(e) = self.broadcast_group_control(&gid, GroupChange::DescriptionChanged, &[]) {
            log::warn!("call link {gid}: telling our other devices: {e}");
        }
        self.call_link_result(&conv.id, &gid)
    }

    /// Renames it, turns approval on or off, changes the expiry (admins).
    pub async fn update_call_link(&self, req: UpdateCallLinkRequest) -> Result<CallLink> {
        let (gid, mut meta) = self.require_call_link(&req.conversation_id)?;
        self.require_admin(&gid)?;
        if let Some(name) = req.name.as_ref().filter(|n| !n.trim().is_empty()) {
            self.update_group(UpdateGroupRequest {
                conversation_id: req.conversation_id.clone(),
                name: Some(name.clone()),
                description: None,
                avatar_path: None,
                settings: None,
            })
            .await?;
        }
        if req.clear_expiry || req.expires_at.is_some() {
            let expires_at = if req.clear_expiry { None } else { req.expires_at };
            check_expiry(expires_at, now_ms())?;
            meta.expires_at = expires_at;
            let secret = self.group_row(&gid)?.and_then(|g| g.invite_secret);
            self.put_call_link_metadata(&gid, secret, &meta).await?;
            // Members read the new metadata when they get this.
            self.broadcast_group_control(&gid, GroupChange::DescriptionChanged, &[])?;
        }
        let g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        let approval_changes = req.approval.is_some_and(|a| a != g.invite_approval);
        if g.invite_on && (approval_changes || req.name.is_some() || req.expires_at.is_some() || req.clear_expiry) {
            // The blob (what the link shows before joining) follows.
            let secret = g.invite_secret.clone().ok_or_else(|| CoreError::internal("no invite link"))?;
            self.publish_invite(&gid, &secret, req.approval.unwrap_or(g.invite_approval)).await?;
        }
        self.sync_group(&gid, None).await?;
        self.call_link_result(&req.conversation_id, &gid)
    }

    /// Replaces the link with a new one (the old one stops working). Whoever this device's
    /// admin turned away with the old link may ask again with the new one.
    pub async fn reset_call_link(&self, conv_id: &str) -> Result<CallLink> {
        let (gid, _) = self.require_call_link(conv_id)?;
        self.require_admin(&gid)?;
        self.set_group_invite(SetInviteRequest { conversation_id: conv_id.to_string(), enabled: true, approval: None, reset: true }).await?;
        let key = format!("{DENIED_KEY}{gid}");
        let denied: Vec<String> = self.db.borrow().kv_get_json(&key)?.unwrap_or_default();
        let mut lifted = Vec::new();
        for account in &denied {
            match self.session()?.api.delete::<()>(&format!("/v1/groups/{gid}/bans/{account}"), None).await {
                Ok(()) => lifted.push(account.clone()),
                Err(e) if e.code == ErrorCode::NotFound => {}
                Err(e) => log::warn!("call link {gid}: lifting a ban: {e}"),
            }
        }
        self.db.borrow().kv_delete(&key)?;
        self.sync_group(&gid, None).await?;
        // Among them, those who had been in and were removed (engine/attest.rs).
        let removed = self.attested(&gid).map(|a| a.removed).unwrap_or_default();
        lifted.retain(|a| removed.contains(a));
        if !lifted.is_empty() {
            self.readmit_removed(&gid, &lifted)?;
        }
        self.call_link_result(conv_id, &gid)
    }

    /// Revokes the link (false: it stops working) or makes a new one (true). Admins.
    pub async fn set_call_link_on(&self, req: CallLinkOnRequest) -> Result<CallLink> {
        let (gid, _) = self.require_call_link(&req.conversation_id)?;
        self.require_admin(&gid)?;
        if req.on {
            return self.reset_call_link(&req.conversation_id).await;
        }
        self.set_group_invite(SetInviteRequest { conversation_id: req.conversation_id.clone(), enabled: false, approval: None, reset: false })
            .await?;
        self.call_link_result(&req.conversation_id, &gid)
    }

    /// Deletes the call link from our list. An admin also turns its link off and tells the
    /// others it is gone; then we leave its group.
    pub async fn delete_call_link(&self, conv_id: &str) -> Result<()> {
        let (gid, mut meta) = self.require_call_link(conv_id)?;
        if self.is_group_admin(&gid, &self.me()?) {
            let g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
            if g.invite_on {
                self.session()?.api.delete::<()>(&format!("/v1/groups/{gid}/invite"), None).await?;
            }
            meta.deleted = true;
            self.put_call_link_metadata(&gid, None, &meta).await?;
            self.broadcast_group_control(&gid, GroupChange::DescriptionChanged, &[])?;
        }
        if let Err(e) = self.group_call_leave(conv_id) {
            log::warn!("call link {gid}: leaving its call: {e}");
        }
        self.leave_group(conv_id).await?;
        self.delete_conversation(conv_id)?;
        self.db.borrow().kv_delete(&format!("{DENIED_KEY}{gid}"))?;
        Ok(())
    }

    /// Whether a new call may be started in this group now (always, for an ordinary group).
    pub(super) fn call_link_call_gate(&self, group_id: &str) -> Result<()> {
        match self.call_link_meta(group_id) {
            Some(m) => refusal(&m, now_ms()).map_or(Ok(()), Err),
            None => Ok(()),
        }
    }

    /// An admin of a call link turned `account` away: remembered until the link is replaced.
    pub(super) fn note_call_link_denied(&self, group_id: &str, account: &str) -> Result<()> {
        if !self.is_call_link_group(group_id) {
            return Ok(());
        }
        let key = format!("{DENIED_KEY}{group_id}");
        let mut denied: Vec<String> = self.db.borrow().kv_get_json(&key)?.unwrap_or_default();
        if !denied.iter().any(|a| a == account) {
            denied.push(account.to_string());
            // The server keeps at most a few hundred requests; so does this list.
            if denied.len() > 500 {
                denied.remove(0);
            }
            self.db.borrow().kv_set_json(&key, &denied)?;
        }
        Ok(())
    }
}

#[cfg(feature = "insecure-test-hooks")]
impl Inner {
    /// TEST ONLY: behave like a modified client of someone in the group who rewrites its
    /// metadata with the call link `meta` (or with none) and the description `description`,
    /// and tells the members that the metadata changed. Nothing is changed on this device.
    pub async fn insecure_write_call_link(&self, conv_id: &str, meta: Option<CallLinkMeta>, description: &str) -> Result<()> {
        let gid = self.require_group_conv(conv_id)?;
        let g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        let key = self.group_key(&gid)?;
        let avatar = self.current_group_avatar(&gid, &key).await;
        let md = GroupMetadata { name: g.name, description: description.to_string(), avatar, invite: g.invite_secret, conference: g.conference, call_link: meta };
        let _: serde_json::Value = self
            .session()?
            .api
            .put(
                &format!("/v1/groups/{gid}/metadata"),
                &json!({ "metadata": self.seal_metadata(&key, &md)?, "avatar_id": md.avatar.as_ref().map(|a| a.cdn_id.clone()) }),
            )
            .await?;
        self.broadcast_group_control(&gid, GroupChange::DescriptionChanged, &[])?;
        Ok(())
    }

    /// TEST ONLY: what this device keeps about the group's call link (the stored one, and
    /// whether a request to join left one behind).
    pub fn insecure_stored_call_link(&self, group_id: &str) -> Option<CallLinkMeta> {
        self.call_link_meta(group_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CREATOR: &str = "11111111-1111-4111-8111-111111111111";

    fn meta() -> CallLinkMeta {
        CallLinkMeta { created_by: CREATOR.into(), expires_at: None, deleted: false }
    }

    #[test]
    fn refused_once_expired_or_deleted() {
        let now = 1_800_000_000_000;
        assert!(refusal(&meta(), now).is_none(), "no expiry: always open");
        let until = CallLinkMeta { expires_at: Some(now), ..meta() };
        assert!(refusal(&until, now).is_none());
        assert_eq!(refusal(&until, now + 1).unwrap().code, ErrorCode::CallLinkEnded);
        assert!(preview_of(&until, now + 1).ended);
        let deleted = CallLinkMeta { deleted: true, ..meta() };
        assert_eq!(refusal(&deleted, now).unwrap().code, ErrorCode::CallLinkEnded);
        assert_eq!(preview_of(&meta(), now).max_people, MAX_PEOPLE);
    }

    #[test]
    fn unusable_metadata_is_dropped() {
        assert!(clean_meta(&CallLinkMeta { created_by: "someone".into(), ..meta() }).is_none());
        assert_eq!(clean_meta(&CallLinkMeta { expires_at: Some(-5), ..meta() }).unwrap().expires_at, None);
        // Older clients read the rest of the metadata, and metadata without a call link has none.
        let md: GroupMetadata = serde_json::from_str(r#"{"name":"G"}"#).unwrap();
        assert!(md.call_link.is_none());
        let with = GroupMetadata { name: "G".into(), call_link: Some(meta()), ..Default::default() };
        let json = serde_json::to_string(&with).unwrap();
        assert!(!json.contains("expires_at"), "no expiry: not written");
        #[derive(Deserialize)]
        struct OldMetadata {
            name: String,
        }
        assert_eq!(serde_json::from_str::<OldMetadata>(&json).unwrap().name, "G");
        let back: GroupMetadata = serde_json::from_str(&json).unwrap();
        assert_eq!(back.call_link, Some(meta()));
    }

    /// An ordinary group never becomes a call link because its metadata says so later, and a
    /// call link never stops being one; see the module docs.
    #[test]
    fn metadata_does_not_decide_what_a_known_group_is() {
        const MEMBER: &str = "22222222-2222-4222-8222-222222222222";
        let hidden = CallLinkMeta { deleted: true, ..meta() };
        // A group known as ordinary: whatever is written, by whomever, with or without the
        // server's help (`admins_only_edit` is the server's word).
        for admins_only_edit in [false, true] {
            assert_eq!(meta_read(None, Some(&hidden), true, admins_only_edit, None), MetaRead::Ordinary);
            assert_eq!(meta_read(None, Some(&meta()), true, admins_only_edit, Some(MEMBER)), MetaRead::Ordinary);
        }
        // A group we are only now learning of, where any member writes the metadata: the call
        // link in it may be a member's doing (an older member hiding the group from new ones).
        assert_eq!(meta_read(None, Some(&hidden), false, false, None), MetaRead::Ordinary);
        // Where only admins write: it may be one, if its creator is an attested admin.
        assert_eq!(meta_read(None, Some(&meta()), false, true, None), MetaRead::Candidate(meta()));
        assert_eq!(meta_read(None, None, false, true, None), MetaRead::Ordinary);
        assert_eq!(meta_read(None, Some(&CallLinkMeta { created_by: "x".into(), ..meta() }), false, true, None), MetaRead::Ordinary);
        // The group another of our devices has just made, with nobody else in it: only we can
        // have written its metadata, also after a first read without the call link.
        assert_eq!(meta_read(None, Some(&meta()), true, true, Some(CREATOR)), MetaRead::Candidate(meta()));
        assert_eq!(meta_read(None, Some(&meta()), true, false, Some(CREATOR)), MetaRead::Ordinary);
        // A call link stays one: metadata without it, or naming another creator, changes nothing.
        assert_eq!(meta_read(Some(&meta()), None, true, false, None), MetaRead::Keep);
        assert_eq!(meta_read(Some(&meta()), Some(&CallLinkMeta { created_by: MEMBER.into(), deleted: true, ..meta() }), true, true, None), MetaRead::Keep);
        assert_eq!(meta_read(Some(&meta()), Some(&meta()), true, true, None), MetaRead::Keep);
        // Its expiry or deletion waits for an admin's word.
        assert_eq!(meta_read(Some(&meta()), Some(&hidden), true, true, None), MetaRead::Change(hidden.clone()));
        let until = CallLinkMeta { expires_at: Some(1_800_000_000_000), ..meta() };
        assert_eq!(meta_read(Some(&meta()), Some(&until), true, true, None), MetaRead::Change(until));
    }

    /// The same through the store of a device: reads of the metadata of a group known here
    /// change nothing by themselves; a first read counts when an attested admin made the link.
    #[tokio::test]
    async fn reads_of_group_metadata_on_a_device() {
        use crate::engine::attest::Attested;
        use crate::engine::{Core, CoreConfig, EventSink};
        use std::sync::Arc;

        struct NoEvents;
        impl EventSink for NoEvents {
            fn emit(&self, _: &str, _: serde_json::Value) {}
        }
        const ME: &str = "33333333-3333-4333-8333-333333333333";
        const MEMBER: &str = "22222222-2222-4222-8222-222222222222";
        let dir = tempfile::tempdir().unwrap();
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [6u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: Arc::new(NoEvents),
        })
        .unwrap();
        core.run(|i| async move {
            let attest = |gid: &str, admin: &str, member: &str| {
                let a = Attested { revision: 1, members: [(admin.to_string(), "admin".to_string()), (member.to_string(), "member".to_string())].into(), ..Default::default() };
                i.db.borrow().kv_set_json(&format!("group_attested:{gid}"), &a)
            };
            let hidden = CallLinkMeta { deleted: true, ..meta() };
            // An ordinary group (its metadata was read before): a member writes a call link.
            attest("ordinary", CREATOR, MEMBER)?;
            i.note_call_link_read_as(ME, "ordinary", None, true, false)?;
            i.note_call_link_read_as(ME, "ordinary", Some(&hidden), false, false)?;
            i.settle_call_link_read("ordinary")?;
            assert!(!i.is_call_link_group("ordinary"), "an ordinary group was hidden as a deleted call link");
            // Not with the server's help either (it says only admins edit; the name was emptied).
            i.note_call_link_read_as(ME, "ordinary", Some(&hidden), true, true)?;
            i.settle_call_link_read("ordinary")?;
            assert!(!i.is_call_link_group("ordinary"));
            i.confirm_call_link_change("ordinary")?;
            assert!(!i.is_call_link_group("ordinary"));
            // A call link we learn of from its metadata (another device of ours joined it):
            // undecided until the attested list is here, then it is one.
            i.note_call_link_read_as(ME, "link", Some(&meta()), true, true)?;
            i.settle_call_link_read("link")?;
            assert!(!i.is_call_link_group("link"), "no attested list yet: nothing to check the creator against");
            attest("link", CREATOR, ME)?;
            i.settle_call_link_read("link")?;
            assert_eq!(i.call_link_meta("link"), Some(meta()));
            // Named after someone who is not an admin: an ordinary group, for good.
            attest("forged", CREATOR, MEMBER)?;
            i.note_call_link_read_as(ME, "forged", Some(&CallLinkMeta { created_by: MEMBER.into(), ..meta() }), true, true)?;
            i.settle_call_link_read("forged")?;
            assert!(!i.is_call_link_group("forged"));
            i.note_call_link_read_as(ME, "forged", Some(&meta()), true, true)?;
            i.settle_call_link_read("forged")?;
            assert!(!i.is_call_link_group("forged"), "decided once");
            // A call link stays one when a member writes metadata without it...
            i.note_call_link_read_as(ME, "link", None, false, false)?;
            assert_eq!(i.call_link_meta("link"), Some(meta()), "a call link was turned into a chat");
            // ...and "deleted" read from the metadata counts only once an admin says so.
            i.note_call_link_read_as(ME, "link", Some(&hidden), false, true)?;
            assert_eq!(i.call_link_meta("link"), Some(meta()), "nobody confirmed the deletion");
            // The metadata is back as it was: nothing is left to confirm.
            i.note_call_link_read_as(ME, "link", Some(&meta()), false, true)?;
            i.confirm_call_link_change("link")?;
            assert_eq!(i.call_link_meta("link"), Some(meta()));
            i.note_call_link_read_as(ME, "link", Some(&hidden), false, true)?;
            i.confirm_call_link_change("link")?;
            assert_eq!(i.call_link_meta("link"), Some(hidden));
            // Asked to join through a call link, then no longer waiting: nothing is left behind.
            i.store_call_link_meta("asked", Some(&meta()))?;
            i.forget_requested_call_link("asked")?;
            assert!(!i.is_call_link_group("asked"), "the call link of a withdrawn request stayed");
            Ok(())
        })
        .await
        .unwrap();
    }

    #[test]
    fn expiry_must_be_ahead() {
        let now = 1_800_000_000_000;
        assert!(check_expiry(None, now).is_ok());
        assert!(check_expiry(Some(now + 3_600_000), now).is_ok());
        assert!(check_expiry(Some(now), now).is_err());
        assert!(check_expiry(Some(now + MAX_AHEAD_MS + 1), now).is_err());
    }
}
