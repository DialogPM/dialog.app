//! Groups: membership is managed by the server, metadata is end-to-end encrypted with a
//! group key distributed pairwise, and messages use Signal Sender Keys (see send.rs).

use std::collections::HashSet;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::send::Job;
use super::Inner;
use crate::api::{GroupDto, GroupRefDto, GroupSettingsDto};
use crate::content::{AvatarRef, Content, GroupChange, GroupControl, GroupMetadata};
use crate::crypto::{self, b64, unb64};
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::*;
use crate::util::{new_id, now_ms};

const METADATA_AAD: &[u8] = b"chatapp-group-v1";

/// The rules (timer, who writes, member list, member names) a sync of a v1 group stores. The
/// server holds them in the clear, and an admin's SettingsChanged carries none (older apps
/// read them from the server), so a change made by the server alone would bind every member
/// as if the admins had chosen it. The server's values are therefore taken only on a sync that
/// follows an attested admin's settings change, our own, or a first sync (nothing else to go
/// by); otherwise `kept`, the ones stored here, stay (F-d5303bbc07).
fn rules_to_store(server: &GroupSettingsDto, kept: Option<super::groups_v2::SettingsBlob>) -> super::groups_v2::SettingsBlob {
    match kept {
        Some(k) => super::groups_v2::SettingsBlob { created_by: None, created_at: 0, ..k },
        None => super::groups_v2::SettingsBlob {
            only_admins_send: server.only_admins_send,
            disappearing_seconds: server.disappearing_seconds,
            hide_members: server.hide_members,
            member_names: server.member_names.clone().unwrap_or_else(|| "number".into()),
            created_by: None,
            created_at: 0,
        },
    }
}

/// Highest server revision of the group this device has applied a state of. Kept apart from
/// `groups.revision`, which follows whatever the server last said.
fn seen_revision_key(group_id: &str) -> String {
    format!("group_revision_seen:{group_id}")
}

/// Whether the notice of a change is shown ("X removed Y"): the message only claims it. What
/// admins alone can do counts from an attested admin (judged before the message was applied),
/// or from our own devices; the name and the picture also from a member where members may edit
/// them. What a member does to itself is checked where it is applied (engine/attest.rs).
fn notice_shown(change: &GroupChange, admin: bool, only_admins_edit: bool) -> bool {
    match change {
        GroupChange::Created | GroupChange::MembersAdded { .. } | GroupChange::MemberRemoved { .. } | GroupChange::AdminChanged { .. } => admin,
        GroupChange::Renamed { .. } | GroupChange::AvatarChanged => admin || !only_admins_edit,
        _ => true,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMember {
    pub account_id: String,
    pub role: String,
    #[serde(default)]
    pub joined_at: i64,
    #[serde(default)]
    pub added_by: Option<String>,
}

pub(super) struct GroupRow {
    group_key: Option<Vec<u8>>,
    revision: i64,
    pub(super) name: String,
    pub(super) description: String,
    avatar_path: Option<String>,
    avatar_id: Option<String>,
    pub(super) only_admins_send: bool,
    pub(super) only_admins_edit: bool,
    disappearing_seconds: i64,
    hide_members: bool,
    member_names: String,
    pub(super) members: Vec<StoredMember>,
    left: bool,
    created_by: Option<String>,
    created_at: i64,
    pub(super) invite_secret: Option<String>,
    pub(super) invite_on: bool,
    pub(super) invite_approval: bool,
    join_requests: i64,
    /// The group is a scheduled conference (engine/conferences.rs).
    pub(super) conference: Option<crate::content::ConferenceMeta>,
    /// The name under which the group is public (engine/invites.rs), if any.
    pub(super) public_name: Option<String>,
}

impl GroupRow {
    pub(super) fn is_left(&self) -> bool {
        self.left
    }

    pub(super) fn join_requests_count(&self) -> i64 {
        self.join_requests
    }

    pub(super) fn created_at_ms(&self) -> i64 {
        self.created_at
    }

    pub(super) fn group_key_bytes(&self) -> Option<Vec<u8>> {
        self.group_key.clone()
    }

    /// Never filled in by a sync (the row was just made to hold a key).
    fn never_synced(&self) -> bool {
        self.revision == 0 && self.members.is_empty()
    }

    /// The group rules as stored here, in the form a v2 group keeps them on the server
    /// (engine/groups_v2.rs).
    pub(super) fn settings_blob(&self) -> super::groups_v2::SettingsBlob {
        super::groups_v2::SettingsBlob {
            only_admins_send: self.only_admins_send,
            disappearing_seconds: self.disappearing_seconds,
            hide_members: self.hide_members,
            member_names: self.member_names.clone(),
            created_by: self.created_by.clone(),
            created_at: self.created_at,
        }
    }
}

impl Inner {
    /// Whether `account` is an admin of the group: per the attested list when there is one
    /// (the server's roles are not trusted), else as the server lists it.
    pub(super) fn is_group_admin(&self, group_id: &str, account: &str) -> bool {
        if let Some(a) = self.attested(group_id) {
            return a.is_admin(account);
        }
        matches!(self.group_row(group_id), Ok(Some(g)) if g.members.iter().any(|m| m.account_id == account && m.role == "admin"))
    }

    /// Whether we left the group (or were removed). Unknown groups count as left.
    pub(super) fn group_left(&self, group_id: &str) -> bool {
        !matches!(self.group_row(group_id), Ok(Some(g)) if !g.left)
    }

    pub(super) fn group_row(&self, group_id: &str) -> Result<Option<GroupRow>> {
        Ok(self
            .db
            .borrow()
            .conn
            .query_row(
                "SELECT group_key, revision, name, description, avatar_path, avatar_id, only_admins_send, only_admins_edit,
                        members_json, left_group, created_by, created_at, disappearing_seconds, hide_members, member_names,
                        invite_secret, invite_on, invite_approval, join_requests, conference_json, public_name
                 FROM groups WHERE group_id = ?1",
                [group_id],
                |r| {
                    let members: String = r.get(8)?;
                    Ok(GroupRow {
                        group_key: r.get(0)?,
                        revision: r.get(1)?,
                        name: r.get(2)?,
                        description: r.get(3)?,
                        avatar_path: r.get(4)?,
                        avatar_id: r.get(5)?,
                        only_admins_send: r.get(6)?,
                        only_admins_edit: r.get(7)?,
                        members: serde_json::from_str(&members).unwrap_or_default(),
                        left: r.get(9)?,
                        created_by: r.get(10)?,
                        created_at: r.get(11)?,
                        disappearing_seconds: r.get(12)?,
                        hide_members: r.get(13)?,
                        member_names: r.get(14)?,
                        invite_secret: r.get(15)?,
                        invite_on: r.get(16)?,
                        invite_approval: r.get(17)?,
                        join_requests: r.get(18)?,
                        conference: r.get::<_, Option<String>>(19)?.and_then(|j| serde_json::from_str(&j).ok()),
                        public_name: r.get(20)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn group_member_ids(&self, group_id: &str) -> Result<Vec<String>> {
        Ok(self.group_row(group_id)?.map(|g| g.members.into_iter().map(|m| m.account_id).collect()).unwrap_or_default())
    }

    pub fn my_group_role(&self, group_id: &str) -> Result<Option<String>> {
        let me = self.me()?;
        Ok(self
            .group_row(group_id)?
            .filter(|g| !g.left)
            .and_then(|g| g.members.into_iter().find(|m| m.account_id == me).map(|m| m.role)))
    }

    pub(super) fn group_key(&self, group_id: &str) -> Result<[u8; 32]> {
        let k = self
            .group_row(group_id)?
            .and_then(|g| g.group_key)
            .ok_or_else(|| CoreError::internal("group key unknown"))?;
        crypto::key32(&k)
    }

    /// The highest server revision seen for the group (0: none yet).
    pub(super) fn group_revision_seen(&self, group_id: &str) -> Result<i64> {
        let kept: i64 = self.db.borrow().kv_get_json(&seen_revision_key(group_id))?.unwrap_or(0);
        Ok(kept.max(self.group_row(group_id)?.map_or(0, |g| g.revision)))
    }

    pub(super) fn ensure_group_row(&self, group_id: &str) -> Result<()> {
        self.db.borrow().conn.execute(
            "INSERT OR IGNORE INTO groups (group_id, distribution_id) VALUES (?1, ?2)",
            params![group_id, new_id()],
        )?;
        Ok(())
    }

    /// Stores the group key (from a pairwise control message or the vault).
    pub fn store_group_key(&self, group_id: &str, key: &[u8]) -> Result<bool> {
        crypto::key32(key)?;
        if !self.acceptable_group_key(group_id, key) {
            log::warn!("ignoring a key for v2 group {group_id} that is not its master key");
            return Ok(false);
        }
        self.ensure_group_row(group_id)?;
        let changed = self.db.borrow().conn.execute(
            "UPDATE groups SET group_key = ?2 WHERE group_id = ?1 AND (group_key IS NULL OR group_key != ?2)",
            params![group_id, key],
        )? > 0;
        if changed {
            self.vault_put_group(group_id);
        }
        Ok(changed)
    }

    /// Starts a new sender key chain for the group (after a member left or was removed).
    pub(super) fn rotate_distribution(&self, group_id: &str) -> Result<()> {
        self.db
            .borrow()
            .conn
            .execute("UPDATE groups SET distribution_id = ?2 WHERE group_id = ?1", params![group_id, new_id()])?;
        self.group_devices.borrow_mut().remove(group_id);
        Ok(())
    }

    pub async fn sync_all_groups(&self) {
        let Ok(s) = self.session() else { return };
        if let Err(e) = self.bootstrap_attestations() {
            log::warn!("group attestation bootstrap: {e}");
        }
        #[derive(Deserialize)]
        struct Resp {
            groups: Vec<GroupRefDto>,
        }
        let Ok(r) = s.api.get::<Resp>("/v1/groups").await else { return };
        let server_ids: HashSet<String> = r.groups.iter().map(|g| g.group_id.clone()).collect();
        for g in r.groups {
            let local_rev = self.group_row(&g.group_id).ok().flatten().map(|l| l.revision).unwrap_or(-1);
            if local_rev < g.revision {
                if let Err(e) = self.sync_group(&g.group_id, Some(g.revision)).await {
                    log::warn!("group sync {}: {e}", g.group_id);
                }
            }
        }
        let local: Vec<String> = self
            .db
            .borrow()
            .conn
            .prepare("SELECT group_id FROM groups WHERE left_group = 0")
            .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
            .unwrap_or_default();
        for g in local.into_iter().filter(|g| !server_ids.contains(g)) {
            let _ = self.sync_group(&g, None).await;
        }
    }

    /// Fetches the group from the server and updates local state.
    pub async fn sync_group(&self, group_id: &str, _revision: Option<i64>) -> Result<()> {
        self.sync_group_with(group_id, false).await
    }

    /// A sync that follows a settings change of an attested admin (an admin's control
    /// message, or our own change), or our own join: a v1 group's rules are taken from the
    /// server only then (see `rules_to_store`).
    pub(super) async fn sync_group_after_admin(&self, group_id: &str) -> Result<()> {
        self.sync_group_with(group_id, true).await
    }

    async fn sync_group_with(&self, group_id: &str, rules_from_admin: bool) -> Result<()> {
        if !crate::util::is_id(group_id) {
            return Err(CoreError::invalid("invalid group id"));
        }
        let r = if self.is_group_v2(group_id) {
            self.sync_group_v2(group_id).await
        } else {
            self.sync_group_v1(group_id, rules_from_admin).await
        };
        if r.is_ok() {
            self.settle_first_contact(group_id)?;
            self.settle_attested_revision(group_id)?;
            // A call link first read from the metadata counts if an attested admin made it.
            self.settle_call_link_read(group_id)?;
        }
        r
    }

    async fn sync_group_v1(&self, group_id: &str, rules_from_admin: bool) -> Result<()> {
        let s = self.session()?;
        let dto: GroupDto = match s.api.get(&format!("/v1/groups/{group_id}")).await {
            Ok(d) => d,
            Err(e) if e.code == ErrorCode::Forbidden || e.code == ErrorCode::NotFound => {
                if let Some(g) = self.group_row(group_id)? {
                    if !g.left {
                        self.db
                            .borrow()
                            .conn
                            .execute("UPDATE groups SET left_group = 1 WHERE group_id = ?1", [group_id])?;
                        self.group_devices.borrow_mut().remove(group_id);
                        self.emit_group(group_id);
                    }
                }
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let metadata = self
            .group_row(group_id)?
            .and_then(|g| g.group_key)
            .as_ref()
            .and_then(|k| crypto::key32(k).ok())
            .and_then(|k| crypto::aead_open(&k, &unb64(&dto.metadata).ok()?, METADATA_AAD).ok())
            .and_then(|p| serde_json::from_slice::<GroupMetadata>(&p).ok());
        self.apply_group_state(group_id, &dto, metadata, rules_from_admin).await
    }

    /// Stores a group state fetched from the server (v1, or decrypted v2 in groups_v2.rs).
    /// `rules_from_admin`: the settings in `dto` may be stored (always for v2, whose settings
    /// are encrypted; for v1 see `rules_to_store`).
    pub(super) async fn apply_group_state(&self, group_id: &str, dto: &GroupDto, metadata: Option<GroupMetadata>, rules_from_admin: bool) -> Result<()> {
        let me = self.me()?;
        self.ensure_group_row(group_id)?;
        let old = self.group_row(group_id)?.expect("row exists");
        // The name, description, picture and link of an older state than one already applied
        // (still sealed with the current key) are not taken back from the server.
        let seen = self.group_revision_seen(group_id)?;
        let metadata = if dto.revision < seen {
            log::warn!("group {group_id}: the server handed out revision {} after {seen}; keeping the name and description stored here", dto.revision);
            None
        } else {
            metadata
        };
        let kept = (!rules_from_admin && !old.never_synced()).then(|| old.settings_blob());
        let rules = rules_to_store(&dto.settings, kept);
        if rules != rules_to_store(&dto.settings, None) {
            log::warn!("group {group_id}: the server changed the rules without an admin's change; keeping the ones stored here");
        }
        let members: Vec<StoredMember> = dto
            .members
            .iter()
            .map(|m| StoredMember {
                account_id: m.account_id.clone(),
                role: m.role.clone(),
                joined_at: m.joined_at,
                added_by: m.added_by.clone(),
            })
            .collect();
        let old_ids: HashSet<&str> = old.members.iter().map(|m| m.account_id.as_str()).collect();
        let new_ids: HashSet<&str> = members.iter().map(|m| m.account_id.as_str()).collect();
        if old_ids.iter().any(|id| !new_ids.contains(id)) {
            self.rotate_distribution(group_id)?;
        } else if new_ids.iter().any(|id| !old_ids.contains(id)) {
            self.group_devices.borrow_mut().remove(group_id);
        }
        let is_member = new_ids.contains(me.as_str());
        // A pending invite (engine/requests.rs): its avatar is not fetched until we join.
        let accepted = self.conversation_id_for_group(group_id)?.is_some_and(|c| self.conversation_accepted_id(&c));
        {
            let db = self.db.borrow();
            db.conn.execute(
                "UPDATE groups SET revision = ?2, members_json = ?3, only_admins_send = ?4, only_admins_edit = ?5,
                    left_group = ?6, created_by = ?7, created_at = ?8, disappearing_seconds = ?9, hide_members = ?10,
                    member_names = ?11, invite_on = ?12, invite_approval = ?13, join_requests = ?14, public_name = ?15 WHERE group_id = ?1",
                params![
                    group_id,
                    dto.revision,
                    serde_json::to_string(&members)?,
                    rules.only_admins_send,
                    dto.settings.only_admins_edit,
                    !is_member,
                    dto.created_by,
                    dto.created_at,
                    rules.disappearing_seconds,
                    rules.hide_members,
                    rules.member_names,
                    dto.invite.is_some(),
                    dto.invite.as_ref().is_some_and(|i| i.approval),
                    dto.join_requests,
                    dto.public_name,
                ],
            )?;
            if dto.revision > seen || db.kv_get(&seen_revision_key(group_id))?.is_none() {
                db.kv_set_json(&seen_revision_key(group_id), &dto.revision.max(seen))?;
            }
        }
        if let Some(md) = metadata {
            let conference = md.conference.as_ref().and_then(super::conferences::clean_meta);
            self.db.borrow().conn.execute(
                "UPDATE groups SET name = ?2, description = ?3, invite_secret = ?4, conference_json = ?5 WHERE group_id = ?1",
                params![
                    group_id,
                    crate::sanitize::clean_display_text(&md.name, 100),
                    md.description.chars().take(2000).collect::<String>(),
                    md.invite,
                    conference.as_ref().map(serde_json::to_string).transpose()?
                ],
            )?;
            self.note_conference_change(group_id, old.conference.as_ref(), conference.as_ref())?;
            // Whether the group is a call link is not for whoever rewrites its metadata to say
            // (engine/call_links.rs): an ordinary group stays one, a call link stays one.
            self.note_call_link_read(group_id, md.call_link.as_ref(), old.name.is_empty(), dto.settings.only_admins_edit)?;
            match md.avatar {
                Some(_) if !accepted => {}
                Some(a) if old.avatar_id.as_deref() != Some(a.cdn_id.as_str()) || old.avatar_path.is_none() => {
                    match self.download_avatar(&a, group_id).await {
                        Ok(path) => {
                            self.db.borrow().conn.execute(
                                "UPDATE groups SET avatar_id = ?2, avatar_path = ?3 WHERE group_id = ?1",
                                params![group_id, a.cdn_id, path],
                            )?;
                        }
                        Err(e) => log::warn!("group avatar: {e}"),
                    }
                }
                Some(_) => {}
                None => {
                    self.db.borrow().conn.execute(
                        "UPDATE groups SET avatar_id = NULL, avatar_path = NULL WHERE group_id = ?1",
                        [group_id],
                    )?;
                }
            }
        }
        for m in &members {
            if m.account_id != me {
                let _ = self.ensure_contact(&m.account_id).await;
            }
        }
        let conv = self.create_group_conversation(group_id)?;
        if is_member {
            self.note_unverified_members(group_id, &conv)?;
        }
        // The group's timer is the rule for everyone (set by the admins).
        self.db.borrow().conn.execute(
            "UPDATE conversations SET disappearing_seconds = ?2 WHERE id = ?1 AND disappearing_seconds != ?2",
            params![conv, rules.disappearing_seconds],
        )?;
        self.emit_group(group_id);
        Ok(())
    }

    /// The disappearing timer currently applied to a group conversation.
    fn group_timer(&self, conv_id: &str) -> i64 {
        self.db
            .borrow()
            .conn
            .query_row("SELECT disappearing_seconds FROM conversations WHERE id = ?1", [conv_id], |r| r.get(0))
            .unwrap_or(0)
    }

    /// Notes a change of the group timer in the conversation, once per new value. (Compared
    /// with the last value announced, not with the state before the sync: the server's
    /// group_updated push often syncs the group before the control message arrives.)
    fn note_group_timer(&self, conv_id: &str, actor: &str, id: &str) -> Result<()> {
        let now = self.group_timer(conv_id);
        let key = format!("group_timer_noticed:{conv_id}");
        let noticed: i64 = self.db.borrow().kv_get_json(&key)?.unwrap_or(0);
        if now == noticed {
            return Ok(());
        }
        self.db.borrow().kv_set_json(&key, &now)?;
        // The control id is chosen by the sender: it names a row only when well-formed.
        let row_id = crate::util::is_id(id).then(|| format!("grptimer-{id}"));
        self.insert_system_message(conv_id, "disappearing_changed", Some(actor.to_string()), vec![], Some(now.to_string()), row_id, now_ms())?;
        // The new timer is for messages sent from now on (as in direct chats): an admin, or a
        // server editing the group, cannot make the members' history disappear with it.
        self.vault_put_conversation(conv_id);
        Ok(())
    }

    /// How a member is named inside a group (the "first_name" rule shows only the first word
    /// of their profile name, never the account number or a local nickname).
    pub fn member_name(&self, conv_id: &str, account_id: &str) -> String {
        let first_names: bool = self
            .db
            .borrow()
            .conn
            .query_row(
                "SELECT g.member_names = 'first_name' FROM conversations c JOIN groups g ON g.group_id = c.group_id WHERE c.id = ?1",
                [conv_id],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if !first_names {
            return self.display_name(account_id);
        }
        first_name_of(self.contact_model(account_id).ok().and_then(|c| c.profile_name).as_deref())
    }

    /// "first_name" groups show profile names, which only members holding our profile key can
    /// decrypt: hand it to them (pairwise, end-to-end). `to` = None means every member, done
    /// once per group; new members get it as they are added.
    pub(super) fn share_profile_key_in_group(&self, group_id: &str, to: Option<Vec<String>>) -> Result<()> {
        let Some(g) = self.group_row(group_id)? else { return Ok(()) };
        if g.member_names != "first_name" || g.left {
            return Ok(());
        }
        // Not to the members of a group invite we did not accept (shared when we join).
        if !self.conversation_id_for_group(group_id)?.is_some_and(|c| self.conversation_accepted_id(&c)) {
            return Ok(());
        }
        let flag = format!("group_profile_key_shared:{group_id}");
        let targets = match to {
            Some(t) => t,
            None => {
                if self.db.borrow().kv_get_json::<bool>(&flag)?.unwrap_or(false) {
                    return Ok(());
                }
                self.db.borrow().kv_set_json(&flag, &true)?;
                g.members.into_iter().map(|m| m.account_id).collect()
            }
        };
        let me = self.me()?;
        let key = self.profile_key_b64()?;
        for account_id in targets.into_iter().filter(|a| *a != me && !self.is_blocked(a) && self.is_attested_member(group_id, a)) {
            self.enqueue(&Job::Account { account_id, content: Content::ProfileUpdated { profile_key: key.clone() } })?;
        }
        Ok(())
    }

    /// The group requires a profile name and we have none.
    pub fn require_profile_name_for(&self, member_names: &str) -> Result<()> {
        if member_names == "first_name" && self.get_profile()?.name.trim().is_empty() {
            return Err(CoreError::new(ErrorCode::ProfileNameRequired, "this group requires a profile name"));
        }
        Ok(())
    }

    pub(super) fn emit_group(&self, group_id: &str) {
        if let Ok(Some(conv)) = self.conversation_id_for_group(group_id) {
            if let Ok(info) = self.group_info(&conv) {
                self.emit("group_updated", &info);
            }
            self.emit_conversation(&conv);
        }
    }

    pub async fn handle_group_control(&self, sender: &str, ctrl: GroupControl) -> Result<()> {
        if !crate::util::is_id(&ctrl.group_id) {
            log::warn!("ignoring group control with a malformed group id from {sender}");
            return Ok(());
        }
        let key = unb64(&ctrl.group_key)?;
        let gid = ctrl.group_id.clone();
        let me = self.me()?;
        let had_key = self.group_row(&gid)?.and_then(|g| g.group_key).is_some();
        let was_member = self.is_attested_member(&gid, sender);
        // A list ahead of every state of the server (a snapshot with a made-up revision, whose
        // sync then failed) would refuse this message: put right first.
        if self.attested_ahead(&gid)? {
            if let Err(e) = self.sync_group(&gid, None).await {
                log::warn!("group {gid}: sync before a control message: {e}");
            }
        }
        // Membership and key changes are trusted only from attested admins (engine/attest.rs),
        // never from the server's list or from whoever claims a change.
        let may_rekey = self.apply_control_attestation(sender, &ctrl)?;
        // A first contact counts once the sync below confirms it (engine/attest.rs).
        let first_contact = self.first_contact_pending(&gid, sender);
        let mut is_member = self.is_attested_member(&gid, sender);
        if may_rekey || (!had_key && is_member) {
            self.store_group_key(&gid, &key)?;
        }
        self.release_held_sender_keys(&gid).await?;
        // Being added by a stranger makes the group a pending invite (engine/requests.rs); by
        // ourselves, a contact or an accepted chat (or after we asked to join), it is accepted.
        // Decided before the sync so a trusted group's avatar is fetched right away.
        let adds_me = match &ctrl.change {
            GroupChange::Created => true,
            GroupChange::MembersAdded { accounts } => accounts.contains(&me),
            GroupChange::JoinedByLink => sender == me,
            _ => false,
        };
        let accept = |is_member: bool| -> Result<bool> {
            if adds_me && (sender == me || is_member) {
                let asked_key = format!("join_requested:{gid}");
                let asked = self.db.borrow().kv_get(&asked_key)?.is_some();
                if sender == me || asked || self.trusts_account(sender) {
                    let conv = self.create_group_conversation(&gid)?;
                    self.mark_accepted(&conv)?;
                    self.db.borrow().kv_delete(&asked_key)?;
                    return Ok(true);
                }
            }
            Ok(false)
        };
        accept(is_member)?;
        // The server's copy of the rules is taken after an admin's settings change only (and
        // on the first sync), see `rules_to_store`.
        let rules_change = matches!(&ctrl.change, GroupChange::Created | GroupChange::SettingsChanged)
            || matches!(&ctrl.change, GroupChange::MembersAdded { accounts } if accounts.contains(&me));
        if rules_change && (sender == me || may_rekey) {
            self.sync_group_after_admin(&gid).await?;
        } else {
            self.sync_group(&gid, Some(ctrl.revision)).await?;
        }
        // A call link's new expiry or its deletion, read from the metadata by that sync, counts
        // because one of its admins says the metadata changed (engine/call_links.rs).
        if matches!(ctrl.change, GroupChange::DescriptionChanged) && (sender == me || may_rekey) {
            self.confirm_call_link_change(&gid)?;
        }
        if first_contact {
            is_member = self.is_attested_member(&gid, sender);
            self.release_held_sender_keys(&gid).await?;
            // Accepted only now: once more, for the avatar held back until then.
            if accept(is_member)? {
                self.sync_group(&gid, None).await?;
            }
        }
        // The sender must be an attested member (or have been one, for Left).
        let allowed = sender == me || is_member || (was_member && matches!(ctrl.change, GroupChange::Left));
        if !allowed {
            log::warn!("ignoring group control for {gid} from non-member {sender}");
            return Ok(());
        }
        let Some(conv) = self.conversation_id_for_group(&gid)? else { return Ok(()) };
        let by_admin = sender == me || may_rekey;
        if sender != me {
            // Admins set the timer: another member's message is not what changed it.
            if by_admin {
                self.note_group_timer(&conv, sender, &ctrl.id)?;
            }
            match &ctrl.change {
                GroupChange::MembersAdded { accounts } if !accounts.contains(&me) => {
                    self.share_profile_key_in_group(&gid, Some(accounts.clone()))?
                }
                GroupChange::Created | GroupChange::MembersAdded { .. } | GroupChange::SettingsChanged => {
                    self.share_profile_key_in_group(&gid, None)?
                }
                GroupChange::JoinedByLink if is_member => {
                    self.share_profile_key_in_group(&gid, Some(vec![sender.to_string()]))?;
                    // Hand the newcomer the attested member list (it only has the server's).
                    if let Some(snapshot) = self.outgoing_snapshot(&gid) {
                        self.send_group_control_to(&gid, GroupChange::Snapshot, &[sender.to_string()], Some(snapshot), None, vec![])?;
                    }
                    // And the member labels (admins only, engine/group_admin.rs).
                    self.send_labels_to(&gid, &[sender.to_string()])?;
                    // A call in progress (a conference people enter with the link while it
                    // runs): the newcomer hears of it now.
                    self.announce_call_to(&gid, sender).await;
                }
                _ => {}
            }
        }
        if !notice_shown(&ctrl.change, by_admin, self.group_row(&gid)?.is_some_and(|g| g.only_admins_edit)) {
            log::warn!("group {gid}: not showing a change only admins can make, announced by {sender}");
            return Ok(());
        }
        let actor = Some(sender.to_string());
        let (kind, targets, value) = match &ctrl.change {
            GroupChange::Created => ("group_created", vec![], None),
            GroupChange::MembersAdded { accounts } => ("group_member_added", accounts.clone(), None),
            GroupChange::MemberRemoved { account } => ("group_member_removed", vec![account.clone()], None),
            GroupChange::Left => ("group_member_left", vec![], None),
            GroupChange::JoinedByLink if is_member => ("group_member_joined_link", vec![], None),
            GroupChange::Renamed { name } => ("group_renamed", vec![], Some(crate::sanitize::clean_display_text(name, 100))),
            GroupChange::AvatarChanged => ("group_avatar_changed", vec![], None),
            GroupChange::AdminChanged { account, admin } => {
                (if *admin { "group_admin_granted" } else { "group_admin_revoked" }, vec![account.clone()], None)
            }
            GroupChange::JoinedByLink
            | GroupChange::DescriptionChanged
            | GroupChange::SettingsChanged
            | GroupChange::KeyRotated
            | GroupChange::Snapshot => return Ok(()),
        };
        let row_id = crate::util::is_id(&ctrl.id).then(|| format!("grp-{}", ctrl.id));
        self.insert_system_message(&conv, kind, actor, targets, value, row_id, now_ms())
    }

    /// Sends a group control message to all attested members (and our other devices). Members
    /// the server lists but no admin confirmed get nothing: the message carries the group key.
    pub(super) fn broadcast_group_control(&self, group_id: &str, change: GroupChange, extra: &[String]) -> Result<String> {
        self.broadcast_group_control_with(group_id, change, extra, None)
    }

    pub(super) fn broadcast_group_control_with(&self, group_id: &str, change: GroupChange, extra: &[String], join_proof: Option<String>) -> Result<String> {
        let me = self.me()?;
        let mut targets: Vec<String> = self.attested(group_id).map(|a| a.members.into_keys().collect()).unwrap_or_default();
        for e in extra {
            if !targets.contains(e) {
                targets.push(e.clone());
            }
        }
        targets.retain(|t| *t != me);
        let snapshot = self.outgoing_snapshot(group_id);
        let id = self.send_group_control_to(group_id, change, &targets, snapshot, join_proof, vec![])?;
        Ok(id)
    }

    /// Sends one control message to `targets` and to our own other devices.
    pub(super) fn send_group_control_to(
        &self,
        group_id: &str,
        change: GroupChange,
        targets: &[String],
        members: Option<Vec<crate::content::AttestedMember>>,
        join_proof: Option<String>,
        readmitted: Vec<String>,
    ) -> Result<String> {
        let g = self.group_row(group_id)?.ok_or_else(|| CoreError::not_found("group"))?;
        let key = g.group_key.ok_or_else(|| CoreError::internal("group key unknown"))?;
        let ctrl = GroupControl {
            group_id: group_id.to_string(),
            group_key: b64(&key),
            revision: g.revision,
            change,
            id: new_id(),
            removed: members.is_some().then(|| self.outgoing_removed(group_id)),
            members,
            join_proof,
            readmitted,
        };
        let me = self.me()?;
        for t in targets.iter().filter(|t| **t != me) {
            self.enqueue(&Job::Account { account_id: t.clone(), content: Content::Group(ctrl.clone()) })?;
        }
        self.enqueue(&Job::OwnDevices { content: Content::Group(ctrl.clone()) })?;
        Ok(ctrl.id)
    }

    pub(super) fn seal_metadata(&self, key: &[u8; 32], md: &GroupMetadata) -> Result<String> {
        Ok(b64(crypto::aead_seal(key, &serde_json::to_vec(md)?, METADATA_AAD)?))
    }

    /// The group for a call with exactly these people (adding a person to a one-to-one call,
    /// see engine/calls.rs "move"): a group we are in whose members are just us and them, or a
    /// new one named `name`. It is an ordinary group and stays in the chat list.
    pub async fn group_for_call(&self, req: CallGroupRequest) -> Result<Conversation> {
        let me = self.me()?;
        let mut wanted: Vec<String> = req.account_ids.iter().filter(|a| **a != me).cloned().collect();
        wanted.sort();
        wanted.dedup();
        if wanted.len() < 2 || wanted.len() >= super::group_calls::MAX_PARTICIPANTS {
            return Err(CoreError::invalid("a call group needs two to seven other people"));
        }
        if wanted.iter().any(|a| self.is_blocked(a)) {
            return Err(CoreError::invalid("cannot call this account"));
        }
        let ids: Vec<String> = self
            .db
            .borrow()
            .conn
            .prepare("SELECT group_id FROM groups WHERE left_group = 0 ORDER BY group_id")
            .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())?;
        for gid in ids {
            let Some(g) = self.group_row(&gid)? else { continue };
            let mut others: Vec<&str> = g.members.iter().map(|m| m.account_id.as_str()).filter(|a| *a != me).collect();
            others.sort_unstable();
            // Everyone must be a member an admin vouched for, or the call would not reach them.
            let same = g.members.iter().any(|m| m.account_id == me)
                && others.len() == wanted.len()
                && others.iter().zip(&wanted).all(|(a, b)| *a == b.as_str())
                && wanted.iter().all(|a| self.is_attested_member(&gid, a));
            if !same {
                continue;
            }
            if let Some(conv) = self.conversation_id_for_group(&gid)? {
                return self.conversation_model(&self.conversation_row(&conv)?);
            }
        }
        self.create_group(CreateGroupRequest { name: req.name, description: None, member_account_ids: wanted, avatar_path: None, settings: None }).await
    }

    pub async fn create_group(&self, req: CreateGroupRequest) -> Result<Conversation> {
        self.create_group_with(req, None).await
    }

    /// Creates an ordinary (v1) group whatever the server's default (conferences: invite links
    /// are v1-only).
    pub(super) async fn create_group_v1(&self, req: CreateGroupRequest) -> Result<Conversation> {
        self.create_group_with(req, Some(1)).await
    }

    /// Creates a private group (v2) whatever the server's default (fails if it has none).
    pub async fn create_group_v2(&self, req: CreateGroupRequest) -> Result<Conversation> {
        self.create_group_with(req, Some(2)).await
    }

    async fn create_group_with(&self, req: CreateGroupRequest, version: Option<u8>) -> Result<Conversation> {
        let v2 = self.create_as_v2(version)?;
        let name: String = req.name.trim().chars().take(100).collect();
        if name.is_empty() {
            return Err(CoreError::invalid("group name is required"));
        }
        let me = self.me()?;
        let mut settings = req.settings.clone().unwrap_or_default();
        // Groups we create start with our default timer unless the request chooses one.
        if settings.disappearing_seconds.is_none() {
            settings.disappearing_seconds = Some(self.default_disappearing_seconds()).filter(|d| *d > 0);
        }
        settings.validate()?;
        self.require_profile_name_for(settings.member_names.as_deref().unwrap_or("number"))?;
        let members: Vec<String> = req
            .member_account_ids
            .into_iter()
            .filter(|m| *m != me)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if members.len() > 255 {
            return Err(CoreError::invalid("too many members"));
        }
        let avatar = match &req.avatar_path {
            Some(p) if !p.is_empty() => Some(self.upload_avatar_from_path(p, "group-new").await?),
            _ => None,
        };
        let md = GroupMetadata {
            name: name.clone(),
            description: req.description.unwrap_or_default().trim().chars().take(2000).collect(),
            avatar: avatar.as_ref().map(|(_, a)| a.clone()),
            invite: None,
            conference: None,
            call_link: None,
        };
        let (gid, key) = if v2 {
            self.create_group_v2_on_server(&md, &settings, &members).await?
        } else {
            let key = crypto::random_bytes::<32>();
            #[derive(Deserialize)]
            struct Created {
                group_id: String,
            }
            let created: Created = self
                .session()?
                .api
                .post(
                    "/v1/groups",
                    &json!({
                        "metadata": self.seal_metadata(&key, &md)?,
                        "avatar_id": avatar.as_ref().map(|(_, a)| a.cdn_id.clone()),
                        "members": members,
                        "settings": settings,
                    }),
                )
                .await?;
            (created.group_id, key)
        };
        self.store_group_key(&gid, &key)?;
        if let Some((path, a)) = &avatar {
            self.db.borrow().conn.execute(
                "UPDATE groups SET avatar_id = ?2, avatar_path = ?3 WHERE group_id = ?1",
                params![gid, a.cdn_id, path],
            )?;
        }
        self.attest_local(&gid, |a| {
            a.tofu = false;
            a.members = members.iter().map(|m| (m.clone(), "member".to_string())).collect();
            a.members.insert(me.clone(), "admin".into());
        })?;
        self.sync_group(&gid, None).await?;
        let rev = self.group_row(&gid)?.map(|g| g.revision).unwrap_or(1);
        self.attest_local(&gid, |a| a.revision = rev)?;
        let conv = self.create_group_conversation(&gid)?;
        self.mark_accepted(&conv)?;
        let id = self.broadcast_group_control(&gid, GroupChange::Created, &[])?;
        self.insert_system_message(&conv, "group_created", Some(me.clone()), vec![], Some(name), Some(format!("grp-{id}")), now_ms())?;
        self.note_group_timer(&conv, &me, &id)?;
        self.share_profile_key_in_group(&gid, None)?;
        self.vault_put_conversation(&conv);
        self.get_conversation(&conv)
    }

    /// A new group with the members and rules of an existing one ("clone"): we are its only
    /// admin, the members are the ones this device's attested list confirms (anyone the server
    /// alone lists is left out), and it is a group of the same kind (private or not). The
    /// history, the invite link and the avatar are not copied.
    pub async fn clone_group(&self, conv_id: &str, name: Option<String>) -> Result<Conversation> {
        let gid = self.require_group_conv(conv_id)?;
        let g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        if g.left {
            return Err(CoreError::new(ErrorCode::Forbidden, "you are no longer a member of this group"));
        }
        if g.conference.is_some() {
            return Err(CoreError::invalid("a conference cannot be copied"));
        }
        if self.call_link_meta(&gid).is_some() {
            return Err(CoreError::invalid("a call link cannot be copied"));
        }
        let me = self.me()?;
        let admin = self.my_group_role(&gid)?.as_deref() == Some("admin");
        if g.hide_members && !admin {
            // The copy would show the members to each other.
            return Err(CoreError::new(ErrorCode::Forbidden, "only admins can copy a group whose member list is hidden"));
        }
        let members: Vec<String> = g
            .members
            .iter()
            .map(|m| m.account_id.clone())
            .filter(|a| *a != me && self.is_attested_member(&gid, a) && !self.is_blocked(a))
            .collect();
        let settings = GroupSettingsPatch {
            only_admins_send: Some(g.only_admins_send),
            only_admins_edit: Some(g.only_admins_edit),
            disappearing_seconds: Some(g.disappearing_seconds),
            hide_members: Some(g.hide_members),
            member_names: Some(g.member_names.clone()),
        };
        let name = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or(g.name.clone());
        let req = CreateGroupRequest { name, description: Some(g.description.clone()), member_account_ids: members, avatar_path: None, settings: Some(settings) };
        let version = if self.is_group_v2(&gid) { 2 } else { 1 };
        self.create_group_with(req, Some(version)).await
    }

    pub(super) fn require_group_conv(&self, conv_id: &str) -> Result<String> {
        self.conversation_row(conv_id)?.group_id.ok_or_else(|| CoreError::invalid("not a group"))
    }

    pub(super) fn require_admin(&self, group_id: &str) -> Result<()> {
        if self.my_group_role(group_id)?.as_deref() != Some("admin") {
            return Err(CoreError::new(ErrorCode::Forbidden, "only admins can do this"));
        }
        Ok(())
    }

    pub async fn update_group(&self, req: UpdateGroupRequest) -> Result<GroupInfo> {
        let gid = self.require_group_conv(&req.conversation_id)?;
        self.require_not_ended(&gid)?;
        let g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        let key = self.group_key(&gid)?;
        let api = self.session()?.api.clone();
        if let Some(settings) = &req.settings {
            settings.validate()?;
            self.require_admin(&gid)?;
            if let Some(n) = &settings.member_names {
                self.require_profile_name_for(n)?;
            }
            if self.is_group_v2(&gid) {
                self.set_settings_v2(&gid, settings).await?;
            } else {
                // All the rules as this device holds them, with the change: the members take the
                // server's whole copy after an admin's change (`rules_to_store`), and that copy
                // may hold values no admin chose.
                let full = GroupSettingsPatch {
                    only_admins_send: settings.only_admins_send.or(Some(g.only_admins_send)),
                    only_admins_edit: settings.only_admins_edit.or(Some(g.only_admins_edit)),
                    disappearing_seconds: settings.disappearing_seconds.or(Some(g.disappearing_seconds)),
                    hide_members: settings.hide_members.or(Some(g.hide_members)),
                    member_names: settings.member_names.clone().or_else(|| Some(g.member_names.clone())),
                };
                let _: serde_json::Value = api.put(&format!("/v1/groups/{gid}/settings"), &full).await?;
            }
            self.sync_group_after_admin(&gid).await?;
            let id = self.broadcast_group_control(&gid, GroupChange::SettingsChanged, &[])?;
            self.note_group_timer(&req.conversation_id, &self.me()?, &id)?;
            self.share_profile_key_in_group(&gid, None)?;
            self.emit_conversation(&req.conversation_id);
        }
        let changes_metadata = req.name.is_some() || req.description.is_some() || req.avatar_path.is_some();
        if changes_metadata {
            if g.only_admins_edit {
                self.require_admin(&gid)?;
            }
            let current_avatar: Option<AvatarRef> = self.current_group_avatar(&gid, &key).await;
            let mut md = GroupMetadata {
                name: g.name.clone(),
                description: g.description.clone(),
                avatar: current_avatar,
                invite: g.invite_secret.clone(),
                conference: g.conference.clone(),
                call_link: self.call_link_meta(&gid),
            };
            let mut change = None;
            if let Some(n) = &req.name {
                let n: String = n.trim().chars().take(100).collect();
                if n.is_empty() {
                    return Err(CoreError::invalid("group name is required"));
                }
                if n != md.name {
                    md.name = n.clone();
                    change = Some(GroupChange::Renamed { name: n });
                }
            }
            if let Some(d) = &req.description {
                md.description = d.trim().chars().take(2000).collect();
                change.get_or_insert(GroupChange::DescriptionChanged);
            }
            let mut new_avatar_path = None;
            if let Some(p) = &req.avatar_path {
                if p.is_empty() {
                    md.avatar = None;
                } else {
                    let (path, a) = self.upload_avatar_from_path(p, &gid).await?;
                    md.avatar = Some(a);
                    new_avatar_path = Some(path);
                }
                change = Some(GroupChange::AvatarChanged);
            }
            if self.is_group_v2(&gid) {
                self.set_attributes_v2(&gid, &md).await?;
            } else {
                let _: serde_json::Value = api
                    .put(
                        &format!("/v1/groups/{gid}/metadata"),
                        &json!({ "metadata": self.seal_metadata(&key, &md)?, "avatar_id": md.avatar.as_ref().map(|a| a.cdn_id.clone()) }),
                    )
                    .await?;
            }
            if let (Some(path), Some(a)) = (new_avatar_path, &md.avatar) {
                self.db.borrow().conn.execute(
                    "UPDATE groups SET avatar_id = ?2, avatar_path = ?3 WHERE group_id = ?1",
                    params![gid, a.cdn_id, path],
                )?;
            }
            self.sync_group(&gid, None).await?;
            if let Some(change) = change {
                let value = if let GroupChange::Renamed { name } = &change { Some(name.clone()) } else { None };
                let kind = match &change {
                    GroupChange::Renamed { .. } => Some("group_renamed"),
                    GroupChange::AvatarChanged => Some("group_avatar_changed"),
                    _ => None,
                };
                let id = self.broadcast_group_control(&gid, change, &[])?;
                if let Some(kind) = kind {
                    self.insert_system_message(&req.conversation_id, kind, Some(self.me()?), vec![], value, Some(format!("grp-{id}")), now_ms())?;
                }
            }
        } else {
            self.sync_group(&gid, None).await?;
        }
        self.group_info(&req.conversation_id)
    }

    /// Decrypts the avatar reference currently stored in the server metadata.
    pub(super) async fn current_group_avatar(&self, group_id: &str, key: &[u8; 32]) -> Option<AvatarRef> {
        if self.is_group_v2(group_id) {
            return self.current_attributes_v2(group_id).await?.avatar;
        }
        let dto: GroupDto = self.session().ok()?.api.get(&format!("/v1/groups/{group_id}")).await.ok()?;
        let plain = crypto::aead_open(key, &unb64(&dto.metadata).ok()?, METADATA_AAD).ok()?;
        serde_json::from_slice::<GroupMetadata>(&plain).ok()?.avatar
    }

    pub async fn add_group_members(&self, conv_id: &str, account_ids: Vec<String>) -> Result<GroupInfo> {
        let gid = self.require_group_conv(conv_id)?;
        self.require_admin(&gid)?;
        self.require_not_ended(&gid)?;
        let existing: HashSet<String> = self.group_member_ids(&gid)?.into_iter().collect();
        let new: Vec<String> = account_ids.into_iter().filter(|a| !existing.contains(a)).collect();
        if new.is_empty() {
            return self.group_info(conv_id);
        }
        if self.is_group_v2(&gid) {
            self.add_members_v2(&gid, &new).await?;
        } else {
            let _: serde_json::Value = self
                .session()?
                .api
                .post(&format!("/v1/groups/{gid}/members"), &json!({ "account_ids": new }))
                .await?;
        }
        self.sync_group(&gid, None).await?;
        self.attest_added(&gid, &new)?;
        let id = self.broadcast_group_control(&gid, GroupChange::MembersAdded { accounts: new.clone() }, &[])?;
        self.share_profile_key_in_group(&gid, Some(new.clone()))?;
        self.send_labels_to(&gid, &new)?;
        self.insert_system_message(conv_id, "group_member_added", Some(self.me()?), new, None, Some(format!("grp-{id}")), now_ms())?;
        self.group_info(conv_id)
    }

    /// We (an admin) added these accounts: they become attested at the synced revision.
    pub(super) fn attest_added(&self, gid: &str, accounts: &[String]) -> Result<()> {
        let rev = self.group_row(gid)?.map(|g| g.revision).unwrap_or(0);
        self.attest_local(gid, |a| {
            a.tofu = false;
            a.revision = rev;
            for acc in accounts {
                a.members.entry(acc.clone()).or_insert_with(|| "member".into());
                a.removed.remove(acc);
            }
        })
    }

    pub async fn remove_group_member(&self, conv_id: &str, account_id: &str) -> Result<GroupInfo> {
        let gid = self.require_group_conv(conv_id)?;
        let me = self.me()?;
        if account_id == me {
            self.leave_group(conv_id).await?;
            return self.group_info(conv_id);
        }
        self.require_admin(&gid)?;
        if self.is_group_v2(&gid) {
            return self.remove_group_member_v2(conv_id, &gid, account_id).await;
        }
        let api = self.session()?.api.clone();
        api.delete::<()>(&format!("/v1/groups/{gid}/members/{account_id}"), None).await?;
        // Rotate the metadata key so the removed member cannot read future metadata.
        let g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        let old_key = self.group_key(&gid)?;
        let avatar = self.current_group_avatar(&gid, &old_key).await;
        let new_key = crypto::random_bytes::<32>();
        // The removed member may know the invite link: it is replaced by a new one. A conference
        // keeps the link its creator handed out (the removed account is banned from joining
        // with it, the server no longer gives it the blob, the members refuse it, see
        // engine/attest.rs, and the creator can replace the link); its blob still gets the new
        // key.
        // A call link likewise (engine/call_links.rs).
        let keeps_link = g.conference.is_some() || self.call_link_meta(&gid).is_some();
        let new_secret = match (keeps_link, g.invite_on) {
            (true, true) => g.invite_secret.clone(),
            (false, true) => Some(super::invites::new_invite_secret()),
            _ => None,
        };
        let md = GroupMetadata {
            name: g.name,
            description: g.description,
            avatar,
            invite: new_secret.clone().or(g.invite_secret),
            conference: g.conference.clone(),
            call_link: self.call_link_meta(&gid),
        };
        let _: serde_json::Value = api
            .put(
                &format!("/v1/groups/{gid}/metadata"),
                &json!({ "metadata": self.seal_metadata(&new_key, &md)?, "avatar_id": md.avatar.as_ref().map(|a| a.cdn_id.clone()) }),
            )
            .await?;
        self.store_group_key(&gid, &new_key)?;
        if let Some(secret) = &new_secret {
            self.db.borrow().conn.execute("UPDATE groups SET invite_secret = ?2 WHERE group_id = ?1", params![gid, secret])?;
            self.publish_invite(&gid, secret, g.invite_approval).await?;
        }
        self.sync_group(&gid, None).await?;
        self.rotate_distribution(&gid)?;
        let rev = self.group_row(&gid)?.map(|g| g.revision).unwrap_or(0);
        self.attest_local(&gid, |a| {
            a.tofu = false;
            a.revision = rev;
            a.remove_by_admin(account_id);
        })?;
        let id = self.broadcast_group_control(&gid, GroupChange::MemberRemoved { account: account_id.to_string() }, &[])?;
        self.insert_system_message(conv_id, "group_member_removed", Some(me), vec![account_id.to_string()], None, Some(format!("grp-{id}")), now_ms())?;
        self.group_info(conv_id)
    }

    pub async fn set_group_admin(&self, conv_id: &str, account_id: &str, admin: bool) -> Result<GroupInfo> {
        let gid = self.require_group_conv(conv_id)?;
        self.require_admin(&gid)?;
        if self.is_group_v2(&gid) {
            self.set_role_v2(&gid, account_id, admin).await?;
        } else {
            let _: serde_json::Value = self
                .session()?
                .api
                .put(
                    &format!("/v1/groups/{gid}/members/{account_id}/role"),
                    &json!({ "role": if admin { "admin" } else { "member" } }),
                )
                .await?;
        }
        self.sync_group(&gid, None).await?;
        let rev = self.group_row(&gid)?.map(|g| g.revision).unwrap_or(0);
        self.attest_local(&gid, |a| {
            a.revision = rev;
            if let Some(role) = a.members.get_mut(account_id) {
                *role = if admin { "admin".into() } else { "member".into() };
            }
        })?;
        let id = self.broadcast_group_control(&gid, GroupChange::AdminChanged { account: account_id.to_string(), admin }, &[])?;
        let kind = if admin { "group_admin_granted" } else { "group_admin_revoked" };
        self.insert_system_message(conv_id, kind, Some(self.me()?), vec![account_id.to_string()], None, Some(format!("grp-{id}")), now_ms())?;
        self.group_info(conv_id)
    }

    pub async fn leave_group(&self, conv_id: &str) -> Result<()> {
        let gid = self.require_group_conv(conv_id)?;
        let me = self.me()?;
        // Tell the others first (pairwise messages do not require membership).
        let id = self.broadcast_group_control(&gid, GroupChange::Left, &[])?;
        if self.is_group_v2(&gid) {
            self.remove_member_v2(&gid, &me).await?;
        } else {
            self.session()?.api.delete::<()>(&format!("/v1/groups/{gid}/members/{me}"), None).await?;
        }
        self.db.borrow().conn.execute("UPDATE groups SET left_group = 1 WHERE group_id = ?1", [&gid])?;
        self.group_devices.borrow_mut().remove(&gid);
        self.insert_system_message(conv_id, "group_member_left", Some(me), vec![], None, Some(format!("grp-{id}")), now_ms())?;
        self.emit_group(&gid);
        Ok(())
    }

    pub fn group_info(&self, conv_id: &str) -> Result<GroupInfo> {
        let gid = self.require_group_conv(conv_id)?;
        let g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        let me = self.me()?;
        let my_role = if g.left { None } else { g.members.iter().find(|m| m.account_id == me).map(|m| m.role.clone()) };
        let is_admin = my_role.as_deref() == Some("admin");
        // Hidden list: members only learn how many there are (admins still manage them).
        let members_hidden = g.hide_members && !is_admin;
        let first_names = g.member_names == "first_name";
        let mut members = Vec::new();
        for m in g.members.iter().filter(|m| !members_hidden || m.account_id == me) {
            let c = self.contact_model(&m.account_id)?;
            let is_me = m.account_id == me;
            members.push(GroupMember {
                account_id: m.account_id.clone(),
                number: if is_me {
                    self.session()?.account.number.clone()
                } else if first_names {
                    String::new()
                } else {
                    c.number
                },
                display_name: if is_me {
                    "You".into()
                } else if first_names {
                    first_name_of(c.profile_name.as_deref())
                } else {
                    c.display_name
                },
                avatar_path: if is_me { self.get_profile()?.avatar_path } else { c.avatar_path },
                role: m.role.clone(),
                is_me,
                verified: is_me || self.is_attested_member(&gid, &m.account_id),
                official: if is_me { self.get_profile()?.official } else { c.official },
                label: self.member_label(&gid, &m.account_id),
            });
        }
        members.sort_by_key(|m| (!m.is_me, m.role != "admin", m.display_name.to_lowercase()));
        let labels_admins_only = self.labels_admins_only(&gid);
        let ended = self.group_end_info(conv_id, &gid);
        Ok(GroupInfo {
            conference: self.conference_of(conv_id, &gid),
            conversation_id: conv_id.to_string(),
            group_id: gid,
            name: if g.name.is_empty() { "Group".into() } else { g.name },
            description: g.description,
            avatar_path: g.avatar_path,
            members,
            member_count: g.members.len(),
            members_hidden,
            my_role,
            settings: GroupSettings {
                only_admins_send: g.only_admins_send,
                only_admins_edit: g.only_admins_edit,
                disappearing_seconds: g.disappearing_seconds,
                hide_members: g.hide_members,
                member_names: g.member_names,
                labels_admins_only,
            },
            ended,
            created_by: g.created_by,
            created_at: g.created_at,
            public_link: g.public_name.as_deref().and_then(|n| self.public_group_link(n)),
            public_name: g.public_name.clone(),
            invite_link: if is_admin && g.invite_on {
                g.invite_secret.as_deref().map(|s| self.invite_link_of(s))
            } else {
                None
            },
            invite_approval: g.invite_approval,
            join_requests: if is_admin { g.join_requests } else { 0 },
        })
    }
}

/// First word of a profile name ("Member" when there is none).
fn first_name_of(profile_name: Option<&str>) -> String {
    profile_name
        .and_then(|n| n.split_whitespace().next())
        .map(|n| n.chars().take(40).collect())
        .unwrap_or_else(|| "Member".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::groups_v2::SettingsBlob;

    /// A member's client can claim any change; only what the member may do is shown.
    #[test]
    fn admin_changes_are_announced_by_admins_only() {
        let bob = || "bob".to_string();
        for c in [
            GroupChange::Created,
            GroupChange::MembersAdded { accounts: vec![bob()] },
            GroupChange::MemberRemoved { account: bob() },
            GroupChange::AdminChanged { account: bob(), admin: true },
        ] {
            assert!(notice_shown(&c, true, true) && notice_shown(&c, true, false));
            assert!(!notice_shown(&c, false, true) && !notice_shown(&c, false, false), "{c:?}");
        }
        for c in [GroupChange::Renamed { name: "x".into() }, GroupChange::AvatarChanged] {
            assert!(notice_shown(&c, true, true) && notice_shown(&c, false, false));
            assert!(!notice_shown(&c, false, true), "{c:?}");
        }
        for c in [GroupChange::Left, GroupChange::JoinedByLink] {
            assert!(notice_shown(&c, false, true));
        }
    }

    /// F-d5303bbc07: a v1 group's rules from the server are stored only when the sync follows
    /// an admin's change (or is the first); otherwise the ones stored here stay.
    #[test]
    fn server_rules_need_an_admins_change() {
        let server = GroupSettingsDto { only_admins_send: false, only_admins_edit: false, disappearing_seconds: 0, hide_members: false, member_names: None };
        let kept = SettingsBlob {
            only_admins_send: true,
            disappearing_seconds: 3600,
            hide_members: true,
            member_names: "first_name".into(),
            created_by: Some("ana".into()),
            created_at: 5,
        };
        let r = rules_to_store(&server, Some(kept.clone()));
        assert!(r.only_admins_send && r.hide_members);
        assert_eq!((r.disappearing_seconds, r.member_names.as_str()), (3600, "first_name"));
        let r = rules_to_store(&server, None);
        assert!(!r.only_admins_send && !r.hide_members);
        assert_eq!((r.disappearing_seconds, r.member_names.as_str()), (0, "number"));
        // Equal rules compare equal whatever the creator fields (used to log a server change).
        assert_eq!(rules_to_store(&server, Some(SettingsBlob { member_names: "number".into(), ..Default::default() })), rules_to_store(&server, None));
    }

    struct NoEvents;
    impl crate::engine::EventSink for NoEvents {
        fn emit(&self, _: &str, _: serde_json::Value) {}
    }

    const ME: &str = "11111111-1111-4111-8111-111111111111";
    const EVE: &str = "22222222-2222-4222-8222-222222222222";
    const GROUP: &str = "33333333-3333-4333-8333-333333333333";

    async fn with_core<F, Fut>(f: F)
    where
        F: FnOnce(std::rc::Rc<Inner>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<()>> + 'static,
    {
        let dir = tempfile::tempdir().unwrap();
        let core = crate::engine::Core::start(crate::engine::CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [6u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: std::sync::Arc::new(NoEvents),
        })
        .unwrap();
        core.run(|i| async move {
            let account = AccountInfo { account_id: ME.into(), number: "100".into(), device_id: 1, server_url: "http://127.0.0.1:9".into() };
            i.set_session(account, "token".into(), &crypto::AccountSecret([3u8; 32]), 1)?;
            f(i).await
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// The state the server hands out at `revision` (we are its only member).
    fn state(revision: i64) -> GroupDto {
        serde_json::from_value(json!({
            "group_id": GROUP, "revision": revision, "metadata": "", "created_by": ME, "created_at": 1,
            "settings": { "only_admins_send": false, "only_admins_edit": false, "disappearing_seconds": 0, "hide_members": false },
            "members": [{ "account_id": ME, "role": "admin", "joined_at": 1 }],
        }))
        .unwrap()
    }

    /// A name sealed with the current key but from an older state is not taken back.
    #[tokio::test]
    async fn an_older_state_does_not_bring_back_the_old_name() {
        with_core(|i| async move {
            let named = |n: &str| Some(GroupMetadata { name: n.into(), ..Default::default() });
            let name = |i: &Inner| i.group_row(GROUP).unwrap().unwrap().name;
            i.apply_group_state(GROUP, &state(3), named("before"), true).await?;
            i.apply_group_state(GROUP, &state(5), named("after"), true).await?;
            i.apply_group_state(GROUP, &state(3), named("before"), true).await?;
            assert_eq!(name(&i), "after");
            // Going back in two steps does not help: the highest revision stays known.
            i.apply_group_state(GROUP, &state(4), named("before"), true).await?;
            assert_eq!((name(&i).as_str(), i.group_revision_seen(GROUP)?), ("after", 5));
            // The same revision again (the key came later) and newer ones are applied.
            i.apply_group_state(GROUP, &state(5), named("same"), true).await?;
            assert_eq!(name(&i), "same");
            i.apply_group_state(GROUP, &state(6), named("next"), true).await?;
            assert_eq!(name(&i), "next");
            Ok(())
        })
        .await;
    }

    /// An admin's snapshot with a made-up revision does not shut out the other admins.
    #[tokio::test]
    async fn a_made_up_revision_does_not_outlive_the_sync() {
        with_core(|i| async move {
            use crate::content::AttestedMember;
            i.apply_group_state(GROUP, &state(7), None, true).await?;
            let members = [(ME, "admin"), (EVE, "admin")];
            i.attest_local(GROUP, |a| {
                a.revision = 7;
                a.members = members.iter().map(|(a, r)| (a.to_string(), r.to_string())).collect();
            })?;
            i.settle_attested_revision(GROUP)?;
            assert_eq!(i.attested(GROUP).unwrap().revision, 7);
            let ctrl = |revision: i64, members: &[(&str, &str)]| GroupControl {
                group_id: GROUP.into(),
                group_key: String::new(),
                revision,
                change: GroupChange::Snapshot,
                id: new_id(),
                members: Some(members.iter().map(|(a, r)| AttestedMember { account: a.to_string(), role: r.to_string() }).collect()),
                join_proof: None,
                removed: None,
                readmitted: vec![],
            };
            i.apply_control_attestation(EVE, &ctrl(i64::MAX, &members))?;
            assert!(i.attested_ahead(GROUP)?);
            // What the sync that follows does.
            i.apply_group_state(GROUP, &state(8), None, false).await?;
            i.settle_attested_revision(GROUP)?;
            assert_eq!(i.attested(GROUP).unwrap().revision, 8);
            // The next honest snapshot, removing her, counts.
            i.apply_control_attestation(ME, &ctrl(9, &[(ME, "admin")]))?;
            assert!(!i.is_attested_member(GROUP, EVE));
            Ok(())
        })
        .await;
    }

    const ANA: &str = "44444444-4444-4444-8444-444444444444";
    const CRIS: &str = "55555555-5555-4555-8555-555555555555";

    /// Ana's snapshot for us, or our other device's list in the vault, written before its
    /// author heard that Cris joined by the link, reaches us after Cris told us: Cris stays.
    /// A removal, a departure, a replaced link and a new group key still count.
    #[tokio::test]
    async fn a_link_join_outlives_the_lists_that_crossed_it() {
        with_core(|i| async move {
            use crate::content::AttestedMember;
            let secret = super::super::invites::new_invite_secret();
            let key = [4u8; 32];
            let without = [(ANA, "admin"), (ME, "member")];
            let with = [(ANA, "admin"), (ME, "member"), (CRIS, "member")];
            let list = |m: &[(&str, &str)]| m.iter().map(|(a, r)| (a.to_string(), r.to_string())).collect::<std::collections::BTreeMap<_, _>>();
            // What we hold after joining ourselves, with Cris on the server's list already.
            let reset = |i: &Inner| -> Result<()> {
                let members: Vec<StoredMember> =
                    with.iter().map(|(a, r)| StoredMember { account_id: a.to_string(), role: r.to_string(), joined_at: 1, added_by: None }).collect();
                i.ensure_group_row(GROUP)?;
                i.db.borrow().conn.execute(
                    "UPDATE groups SET group_key = ?2, invite_secret = ?3, invite_on = 1, revision = 5, members_json = ?4 WHERE group_id = ?1",
                    params![GROUP, key.to_vec(), secret, serde_json::to_string(&members)?],
                )?;
                i.set_attested(GROUP, &super::super::attest::Attested { revision: 4, members: list(&without), tofu: true, ..Default::default() })
            };
            let ctrl = |change: GroupChange, members: Option<&[(&str, &str)]>| GroupControl {
                group_id: GROUP.into(),
                group_key: b64(key),
                revision: 5,
                change,
                id: new_id(),
                members: members.map(|m| m.iter().map(|(a, r)| AttestedMember { account: a.to_string(), role: r.to_string() }).collect()),
                join_proof: None,
                removed: members.map(|_| vec![]),
                readmitted: vec![],
            };
            let join = GroupControl {
                join_proof: Some(b64(crypto::join_proof(&super::super::invites::parse_invite_link(&secret)?, GROUP, CRIS))),
                ..ctrl(GroupChange::JoinedByLink, None)
            };
            let stale = ctrl(GroupChange::Snapshot, Some(&without));
            let cris = |i: &Inner| i.is_attested_member(GROUP, CRIS);

            reset(&i)?;
            i.apply_control_attestation(CRIS, &join)?;
            i.apply_control_attestation(ANA, &stale)?;
            assert!(cris(&i), "Ana had not heard of Cris yet");
            assert!(!i.attested(GROUP).unwrap().tofu, "the rest of the snapshot counts");

            // Our other device's list.
            let record = |members: &[(&str, &str)]| {
                serde_json::to_vec(&json!({ "r": "group", "group_id": GROUP, "group_key": b64(key), "attested": { "revision": 5, "members": list(members) } })).unwrap()
            };
            let none = HashSet::new();
            i.restore_backup_record(&record(&without), &none).await?;
            assert!(cris(&i), "our other device had not heard of Cris yet");
            // It has now: from then on its list without Cris counts.
            i.restore_backup_record(&record(&with), &none).await?;
            i.restore_backup_record(&record(&without), &none).await?;
            assert!(!cris(&i));

            // Ana removes Cris, or names Cris first and then no longer.
            let again = |i: &Inner| -> Result<()> {
                reset(i)?;
                i.apply_control_attestation(CRIS, &join)?;
                assert!(cris(i));
                Ok(())
            };
            again(&i)?;
            i.apply_control_attestation(ANA, &ctrl(GroupChange::Snapshot, Some(&with)))?;
            i.apply_control_attestation(ANA, &stale)?;
            assert!(!cris(&i));
            // Cris leaves: the proof kept from the join does not hold it in the list.
            again(&i)?;
            i.apply_control_attestation(CRIS, &ctrl(GroupChange::Left, None))?;
            i.apply_control_attestation(ANA, &stale)?;
            i.restore_backup_record(&record(&without), &none).await?;
            assert!(!cris(&i));
            // The group has a new key (someone was removed): Ana would refuse the old join.
            again(&i)?;
            i.apply_control_attestation(ANA, &GroupControl { group_key: b64([9u8; 32]), ..stale.clone() })?;
            assert!(!cris(&i));
            // The link was replaced, or the server no longer lists Cris.
            for sql in ["UPDATE groups SET invite_secret = 'AAAAAAAAAAAAAAAAAAAAAA'", "UPDATE groups SET members_json = '[]'"] {
                again(&i)?;
                i.db.borrow().conn.execute(sql, [])?;
                i.apply_control_attestation(ANA, &stale)?;
                assert!(!cris(&i), "{sql}");
            }
            // An admin's client that does not say whom it removed.
            again(&i)?;
            i.apply_control_attestation(ANA, &GroupControl { removed: None, ..stale.clone() })?;
            assert!(!cris(&i));
            // The removal, also to the lists and the join that arrive after it.
            again(&i)?;
            let removal = GroupChange::MemberRemoved { account: CRIS.into() };
            i.apply_control_attestation(ANA, &GroupControl { removed: Some(vec![CRIS.into()]), ..ctrl(removal, Some(&without)) })?;
            assert!(!cris(&i));
            i.apply_control_attestation(ANA, &stale)?;
            i.restore_backup_record(&record(&without), &none).await?;
            i.apply_control_attestation(CRIS, &join)?;
            assert!(!cris(&i));
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn sender_keys_are_held_only_when_well_formed() {
        with_core(|i| async move {
            let held = |i: &Inner| -> i64 { i.db.borrow().conn.query_row("SELECT COUNT(*) FROM kv WHERE key LIKE 'held_skdm:%'", [], |r| r.get(0)).unwrap() };
            i.hold_sender_key("no-such-group", EVE, 1, "AAAA")?;
            i.hold_sender_key(GROUP, EVE, 1, &"A".repeat(5000))?;
            assert_eq!(held(&i), 0);
            for _ in 0..100 {
                i.hold_sender_key(&new_id(), EVE, 1, "AAAA")?;
            }
            assert_eq!(held(&i), 64);
            // What an older version held is read, kept, and used once its sender is confirmed.
            i.db.borrow().kv_set_json(&format!("held_skdm:{GROUP}"), &json!([["ana", 1, "AAAA"]]))?;
            i.hold_sender_key(GROUP, EVE, 1, "AAAA")?;
            let keys: Vec<serde_json::Value> = i.db.borrow().kv_get_json(&format!("held_skdm:{GROUP}"))?.unwrap();
            assert_eq!(keys.len(), 2);
            i.attest_local(GROUP, |a| {
                a.members = [("ana".to_string(), "admin".to_string()), (EVE.to_string(), "member".to_string())].into();
            })?;
            i.release_held_sender_keys(GROUP).await?;
            assert!(i.db.borrow().kv_get(&format!("held_skdm:{GROUP}"))?.is_none());
            Ok(())
        })
        .await;
    }
}
