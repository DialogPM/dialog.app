//! Group invite links.
//!
//! A link carries a random 16-byte secret S. On the official server it is a web address,
//! `https://dialog.pm/join/#<base64url S>`, that can be posted anywhere: S is in the fragment,
//! which a browser never sends, so the website does not see it; its page hands S to the
//! installed app as `dialog://join/<S>`. On any other server the link is
//! `chatapp://join/<S>` (the web page could not tell which server it means). Two keys are
//! derived from it: a token, sent to the server (which stores only its hash), and a blob key,
//! which never leaves the clients. The blob, stored by the server and returned to anyone who
//! presents the token, is encrypted with the blob key and previews the group (name,
//! description); when no approval is needed it also holds the group key, so the new member
//! can read the group metadata right away. With approval, the request carries the
//! requester's name and profile key encrypted with the blob key, and the approving admin
//! delivers the group key pairwise (end-to-end) like any added member.
//!
//! A public group is a group whose admins published the link under a name (@name): the server
//! then holds S and hands it to anyone who asks for the name (`find_public_group`), so such a
//! group is open to everyone, the server included. What members write is still encrypted to
//! the members; whoever wants to read it has to join, and shows in the member list.
//!
//! S lives in the encrypted group metadata, so every admin's device can show and update the
//! link. Removing a member replaces the link (the removed member knew it); a conference or a
//! call link keeps its own, and the server then no longer gives the blob to that account.

use std::rc::Rc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::Inner;
use crate::content::{AvatarRef, GroupChange};
use crate::crypto::{self, b64, unb64};
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::GroupInfo;
use crate::util::{is_id, now_ms};

const LINK_PREFIX: &str = "chatapp://join/";
/// The web form of a link, for groups on [`WEB_LINK_SERVER`] (the site's /join/ page).
const WEB_LINK_PREFIX: &str = "https://dialog.pm/join/#";
/// The server whose groups the web links (and the public group names) belong to.
pub(crate) const WEB_LINK_SERVER: &str = "https://chat.dialog.pm";
const BLOB_AAD: &[u8] = b"chatapp-invite-blob-v1";
const INTRO_AAD: &[u8] = b"chatapp-invite-intro-v1";

/// What the blob reveals to whoever holds the link.
#[derive(Serialize, Deserialize)]
struct InviteBlob {
    group_id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    avatar: Option<AvatarRef>,
    /// Only when joining needs no approval.
    #[serde(default)]
    group_key: Option<String>,
    /// The group is a scheduled conference (engine/conferences.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conference: Option<crate::content::ConferenceMeta>,
    /// The group is a call link (engine/call_links.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call_link: Option<crate::content::CallLinkMeta>,
}

/// The requester introduces themselves to the admins (approval links).
#[derive(Serialize, Deserialize)]
struct Intro {
    name: String,
    profile_key: String,
    /// The requester's own account id: the server pairs intros with account ids when it lists
    /// requests, so an admin only takes a profile key from an intro that names its account.
    /// Absent in intros of older clients (their name is shown, their key is not stored).
    #[serde(default)]
    account_id: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InvitePreview {
    pub group_id: String,
    pub name: String,
    pub description: String,
    pub member_count: i64,
    /// Joining needs an admin's approval.
    pub approval: bool,
    pub is_member: bool,
    /// We already asked to join.
    pub requested: bool,
    /// An admin removed us (or rejected our request): joining by link is refused.
    pub banned: bool,
    /// The group's conversation, when we are a member.
    pub conversation_id: Option<String>,
    /// The link leads to a scheduled conference.
    pub conference: Option<super::conferences::ConferencePreview>,
    /// The link leads to a call link (its call rather than a chat).
    pub call_link: Option<super::call_links::CallLinkPreview>,
}

/// A public group found by its name ([`Inner::find_public_group`]).
#[derive(Debug, Clone, Serialize)]
pub struct PublicGroup {
    pub name: String,
    pub group_id: String,
    pub member_count: i64,
    /// Its invite link: preview and join with it as with any other.
    pub link: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct JoinResult {
    /// "joined", "requested" or "member" (already in the group).
    pub status: String,
    pub conversation_id: Option<String>,
    pub group_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct JoinRequest {
    pub account_id: String,
    /// The name the requester gave (their profile name).
    pub name: String,
    pub avatar_path: Option<String>,
    pub requested_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetInviteRequest {
    pub conversation_id: String,
    /// false turns the link off.
    pub enabled: bool,
    /// Joining needs an admin's approval (unchanged when omitted).
    #[serde(default)]
    pub approval: Option<bool>,
    /// Replace the link with a new one (the old one stops working).
    #[serde(default)]
    pub reset: bool,
}

pub fn new_invite_secret() -> String {
    URL_SAFE_NO_PAD.encode(crypto::random_bytes::<16>())
}

pub fn invite_link(secret: &str) -> String {
    format!("{LINK_PREFIX}{secret}")
}

/// Whether accounts of `server_url` get web links (https://dialog.pm/join/#...).
pub(crate) fn web_links_for(server_url: &str) -> bool {
    server_url.trim_end_matches('/').eq_ignore_ascii_case(WEB_LINK_SERVER)
}

/// The link of `secret` as an account on `server_url` shares it.
pub fn invite_link_on(server_url: &str, secret: &str) -> String {
    if web_links_for(server_url) {
        format!("{WEB_LINK_PREFIX}{secret}")
    } else {
        invite_link(secret)
    }
}

/// The secret of a link in any of its forms (`chatapp://join/S`, `dialog://join/S`,
/// `https://dialog.pm/join/#S`; also the bare secret, or the link inside other text).
pub fn parse_invite_link(text: &str) -> Result<[u8; 16]> {
    let t = text.trim();
    let candidate = match t.find("join/") {
        Some(i) => t[i + 5..].trim_start_matches('#'),
        None => t,
    };
    let secret: String = candidate.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    let bytes = URL_SAFE_NO_PAD.decode(secret.as_bytes()).map_err(|_| invalid_link())?;
    bytes.try_into().map_err(|_| invalid_link())
}

fn invalid_link() -> CoreError {
    CoreError::invalid("this is not a group invite link")
}

fn decode_secret(secret: &str) -> Result<[u8; 16]> {
    parse_invite_link(secret)
}

impl Inner {
    /// The link of `secret` as this account shares it (see the module documentation).
    pub(super) fn invite_link_of(&self, secret: &str) -> String {
        match self.session() {
            Ok(s) => invite_link_on(&s.account.server_url, secret),
            Err(_) => invite_link(secret),
        }
    }

    /// Uploads the link's token and blob (creating, resetting or updating the invite).
    pub(super) async fn publish_invite(&self, gid: &str, secret: &str, approval: bool) -> Result<()> {
        let (token, blob_key) = crypto::invite_keys(&decode_secret(secret)?);
        let g = self.group_row(gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        let key = self.group_key(gid)?;
        let blob = InviteBlob {
            group_id: gid.to_string(),
            name: g.name.clone(),
            description: g.description.clone(),
            avatar: self.current_group_avatar(gid, &key).await,
            group_key: (!approval).then(|| b64(key)),
            conference: g.conference.clone(),
            call_link: self.call_link_meta(gid),
        };
        let sealed = crypto::aead_seal(&blob_key, &serde_json::to_vec(&blob)?, BLOB_AAD)?;
        let _: serde_json::Value = self
            .session()?
            .api
            .put(&format!("/v1/groups/{gid}/invite"), &json!({ "token": b64(token), "approval": approval, "blob": b64(sealed) }))
            .await?;
        // A public group's name leads to the link: it follows a link that was replaced.
        if let Some(name) = &g.public_name {
            if let Err(e) = self.put_public_name(gid, name, secret).await {
                log::warn!("public group: the name could not follow the new link: {e}");
            }
        }
        Ok(())
    }

    async fn put_public_name(&self, gid: &str, name: &str, secret: &str) -> Result<()> {
        let secret = decode_secret(secret)?;
        let _: serde_json::Value = self.session()?.api.put(&format!("/v1/groups/{gid}/public"), &json!({ "name": name, "secret": b64(secret) })).await?;
        Ok(())
    }

    /// The web address of the public group `name` (https://dialog.pm/@name), for accounts on
    /// the server those addresses name.
    pub(super) fn public_group_link(&self, name: &str) -> Option<String> {
        let s = self.session().ok()?;
        web_links_for(&s.account.server_url).then(|| format!("https://dialog.pm/@{name}"))
    }

    /// Makes the group public under `name` (anyone finds it by that name and joins with its
    /// invite link, which is turned on if it was off), changes the name, or with None makes
    /// the group private again (the link stays). Admins. The server learns the link's secret:
    /// see the server's api/group_names.rs.
    pub async fn set_group_public(&self, conv_id: &str, name: Option<String>) -> Result<GroupInfo> {
        let gid = self.require_group_conv(conv_id)?;
        self.require_admin(&gid)?;
        if self.is_group_v2(&gid) {
            return Err(CoreError::new(ErrorCode::Forbidden, "a private group (v2) cannot be made public"));
        }
        match name.map(|n| n.trim().trim_start_matches('@').to_ascii_lowercase()).filter(|n| !n.is_empty()) {
            None => match self.session()?.api.delete::<()>(&format!("/v1/groups/{gid}/public"), None).await {
                Ok(()) => {}
                Err(e) if e.code == ErrorCode::NotFound => {}
                Err(e) => return Err(e),
            },
            Some(name) => {
                self.require_not_ended(&gid)?;
                let mut g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
                if g.conference.is_some() {
                    return Err(CoreError::invalid("a conference cannot be made public"));
                }
                if self.is_call_link_group(&gid) {
                    return Err(CoreError::invalid("a call link cannot be made public"));
                }
                if !g.invite_on || g.invite_secret.is_none() {
                    self.set_group_invite(SetInviteRequest { conversation_id: conv_id.to_string(), enabled: true, approval: None, reset: false }).await?;
                    g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
                }
                let secret = g.invite_secret.ok_or_else(|| CoreError::internal("no invite link"))?;
                self.put_public_name(&gid, &name, &secret).await?;
            }
        }
        self.sync_group(&gid, None).await?;
        self.group_info(conv_id)
    }

    /// The public group named `name` (with or without "@"), or None. Its link opens the same
    /// preview and join as any invite link.
    pub async fn find_public_group(&self, name: &str) -> Result<Option<PublicGroup>> {
        let name = name.trim().trim_start_matches('@').to_ascii_lowercase();
        if name.len() < 3 || name.len() > 32 || !name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'.') {
            return Ok(None);
        }
        let res: serde_json::Value = match self.session()?.api.get(&format!("/v1/directory/group/{name}")).await {
            Ok(v) => v,
            Err(e) if e.code == ErrorCode::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let secret: [u8; 16] = unb64(res["secret"].as_str().unwrap_or_default())?.try_into().map_err(|_| invalid_link())?;
        Ok(Some(PublicGroup {
            name: res["name"].as_str().unwrap_or(&name).to_string(),
            group_id: res["group_id"].as_str().unwrap_or_default().to_string(),
            member_count: res["member_count"].as_i64().unwrap_or(0),
            link: self.invite_link_of(&URL_SAFE_NO_PAD.encode(secret)),
        }))
    }

    /// Re-seals the group metadata with the invite secret (or without it).
    async fn put_invite_secret(&self, gid: &str, secret: Option<String>) -> Result<()> {
        let g = self.group_row(gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        let key = self.group_key(gid)?;
        let avatar = self.current_group_avatar(gid, &key).await;
        let md = crate::content::GroupMetadata { name: g.name, description: g.description, avatar, invite: secret.clone(), conference: g.conference, call_link: self.call_link_meta(gid) };
        let _: serde_json::Value = self
            .session()?
            .api
            .put(
                &format!("/v1/groups/{gid}/metadata"),
                &json!({ "metadata": self.seal_metadata(&key, &md)?, "avatar_id": md.avatar.as_ref().map(|a| a.cdn_id.clone()) }),
            )
            .await?;
        self.db.borrow().conn.execute("UPDATE groups SET invite_secret = ?2 WHERE group_id = ?1", params![gid, secret])?;
        Ok(())
    }

    /// Creates, resets, updates or turns off the group's invite link (admins).
    pub async fn set_group_invite(&self, req: SetInviteRequest) -> Result<GroupInfo> {
        let gid = self.require_group_conv(&req.conversation_id)?;
        self.require_admin(&gid)?;
        if self.is_group_v2(&gid) {
            // Invite links for private groups are stage 5 of docs/ZKGROUP-DESIGN.md.
            return Err(CoreError::new(crate::error::ErrorCode::Forbidden, "invite links are not available for this group yet"));
        }
        let g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        if !req.enabled {
            if g.invite_on {
                self.session()?.api.delete::<()>(&format!("/v1/groups/{gid}/invite"), None).await?;
            }
            if g.invite_secret.is_some() {
                self.put_invite_secret(&gid, None).await?;
            }
        } else {
            self.require_not_ended(&gid)?;
            let approval = req.approval.unwrap_or(if g.invite_on { g.invite_approval } else { false });
            let secret = match (&g.invite_secret, req.reset || !g.invite_on) {
                (Some(s), false) => s.clone(),
                _ => new_invite_secret(),
            };
            // Metadata first: if publishing fails, the next attempt replaces the secret anyway.
            if g.invite_secret.as_deref() != Some(secret.as_str()) {
                self.put_invite_secret(&gid, Some(secret.clone())).await?;
            }
            self.publish_invite(&gid, &secret, approval).await?;
        }
        self.sync_group(&gid, None).await?;
        self.group_info(&req.conversation_id)
    }

    /// Asks the server what a link leads to. No blob: an admin removed us from the group (or
    /// rejected our request), and the server keeps from us what the link opens.
    async fn lookup_invite(&self, secret: &[u8; 16]) -> Result<(serde_json::Value, Option<InviteBlob>, [u8; 32])> {
        let (token, blob_key) = crypto::invite_keys(secret);
        let res: serde_json::Value = self.session()?.api.post("/v1/invites/lookup", &json!({ "token": b64(token) })).await?;
        let sealed = unb64(res["blob"].as_str().unwrap_or_default())?;
        if sealed.is_empty() && res["banned"].as_bool().unwrap_or(false) && res["group_id"].as_str().is_some_and(is_id) {
            return Ok((res, None, token));
        }
        let plain = crypto::aead_open(&blob_key, &sealed, BLOB_AAD).map_err(|_| invalid_link())?;
        let mut blob: InviteBlob = serde_json::from_slice(&plain)?;
        blob.name = crate::sanitize::clean_display_text(&blob.name, 100);
        blob.conference = blob.conference.as_ref().and_then(super::conferences::clean_meta);
        blob.call_link = blob.call_link.as_ref().and_then(super::call_links::clean_meta);
        if Some(blob.group_id.as_str()) != res["group_id"].as_str() {
            return Err(invalid_link());
        }
        Ok((res, Some(blob), token))
    }

    /// What a link leads to, before joining.
    pub async fn preview_group_invite(&self, link: &str) -> Result<InvitePreview> {
        let secret = parse_invite_link(link)?;
        let (res, blob, _) = self.lookup_invite(&secret).await?;
        let Some(blob) = blob else { return self.banned_preview(&res) };
        let is_member = res["is_member"].as_bool().unwrap_or(false);
        let conversation_id = if is_member { self.conversation_id_for_group(&blob.group_id)? } else { None };
        let member_count = res["member_count"].as_i64().unwrap_or(0);
        self.note_join_request_state(&blob.group_id, &res)?;
        Ok(InvitePreview {
            conference: blob.conference.as_ref().map(|c| super::conferences::preview_of(c, member_count, now_ms())),
            call_link: blob.call_link.as_ref().map(|c| super::call_links::preview_of(c, now_ms())),
            group_id: blob.group_id,
            name: blob.name,
            description: blob.description,
            member_count,
            approval: res["approval"].as_bool().unwrap_or(false),
            is_member,
            requested: res["requested"].as_bool().unwrap_or(false),
            banned: res["banned"].as_bool().unwrap_or(false),
            conversation_id,
        })
    }

    /// The preview for someone the group's admins keep out: that they do, with what this device
    /// already knew of the group.
    fn banned_preview(&self, res: &serde_json::Value) -> Result<InvitePreview> {
        let gid = res["group_id"].as_str().unwrap_or_default();
        let name = self.group_row(gid)?.map(|g| g.name).filter(|n| !n.is_empty());
        let call_link = self.call_link_meta(gid);
        self.note_join_request_state(gid, res)?;
        Ok(InvitePreview {
            conference: None,
            call_link: call_link.as_ref().map(|c| super::call_links::preview_of(c, now_ms())),
            group_id: gid.to_string(),
            name: name.unwrap_or_else(|| "Group".into()),
            description: String::new(),
            member_count: res["member_count"].as_i64().unwrap_or(0),
            approval: res["approval"].as_bool().unwrap_or(false),
            is_member: false,
            requested: false,
            banned: true,
            conversation_id: None,
        })
    }

    /// Joins with a link (or asks the admins, when the link requires approval).
    pub async fn join_group_by_link(&self, link: &str) -> Result<JoinResult> {
        let secret = parse_invite_link(link)?;
        let (found, blob, token) = self.lookup_invite(&secret).await?;
        let Some(blob) = blob else {
            self.note_join_request_state(found["group_id"].as_str().unwrap_or_default(), &found)?;
            return Err(CoreError::new(ErrorCode::Banned, "an admin removed you from this group"));
        };
        let (_, blob_key) = crypto::invite_keys(&secret);
        // A conference takes a limited number of people, until it is over (the server knows
        // neither: honest clients stop here, see engine/conferences.rs).
        if let (Some(c), false) = (&blob.conference, found["is_member"].as_bool().unwrap_or(false)) {
            if let Some(e) = super::conferences::join_refusal(c, found["member_count"].as_i64().unwrap_or(0), now_ms()) {
                return Err(e);
            }
        }
        // A call link, until it expires or is deleted (engine/call_links.rs).
        if let (Some(c), false) = (&blob.call_link, found["is_member"].as_bool().unwrap_or(false)) {
            if let Some(e) = super::call_links::refusal(c, now_ms()) {
                return Err(e);
            }
        }
        self.note_join_request_state(&blob.group_id, &found)?;
        let s = self.session()?;
        let intro = Intro { name: self.get_profile()?.name, profile_key: self.profile_key_b64()?, account_id: Some(self.me()?) };
        let intro = crypto::aead_seal(&blob_key, &serde_json::to_vec(&intro)?, INTRO_AAD)?;
        let res: serde_json::Value =
            s.api.post("/v1/invites/join", &json!({ "token": b64(token), "intro": b64(intro) })).await?;
        let status = res["status"].as_str().unwrap_or_default().to_string();
        let gid = blob.group_id.clone();
        let mut conversation_id = None;
        match status.as_str() {
            "joined" => {
                if let Some(k) = &blob.group_key {
                    self.store_group_key(&gid, &unb64(k)?)?;
                }
                // The blob's name until the metadata can be read.
                self.ensure_group_row(&gid)?;
                // A call link is not listed among the chats from the first moment.
                self.store_call_link_meta(&gid, blob.call_link.as_ref())?;
                self.db.borrow().conn.execute(
                    "UPDATE groups SET name = ?2, description = ?3 WHERE group_id = ?1 AND name = ''",
                    params![gid, blob.name, blob.description],
                )?;
                // We asked to join: not a pending invite.
                self.mark_accepted(&self.create_group_conversation(&gid)?)?;
                // Joining: the group's rules are what the server has (nothing else to go by).
                self.sync_group_after_admin(&gid).await?;
                // Until an admin sends us the attested list, start from the server's (TOFU).
                if self.attested(&gid).is_none() {
                    self.attest_from_server(&gid)?;
                }
                let conv = self.create_group_conversation(&gid)?;
                if blob.group_key.is_some() {
                    let proof = self.join_proof_for(&gid, &secret)?;
                    let id = self.broadcast_group_control_with(&gid, GroupChange::JoinedByLink, &[], Some(proof))?;
                    self.insert_system_message(&conv, "group_member_joined_link", Some(self.me()?), vec![], None, Some(format!("grp-{id}")), now_ms())?;
                    self.share_profile_key_in_group(&gid, None)?;
                }
                self.db.borrow().kv_delete(&format!("join_requested:{gid}"))?;
                conversation_id = Some(conv);
            }
            "requested" => {
                self.db.borrow().kv_set_json(&format!("join_requested:{gid}"), &now_ms())?;
                self.store_call_link_meta(&gid, blob.call_link.as_ref())?;
            }
            _ => {
                self.sync_group(&gid, None).await?;
                conversation_id = self.conversation_id_for_group(&gid)?;
                if let Some(conv) = &conversation_id {
                    self.mark_accepted(conv)?;
                }
            }
        }
        Ok(JoinResult { status, conversation_id, group_id: gid })
    }

    /// Withdraws our request to join.
    pub async fn cancel_join_request(&self, group_id: &str) -> Result<()> {
        let me = self.me()?;
        match self.session()?.api.delete::<()>(&format!("/v1/groups/{group_id}/requests/{me}"), None).await {
            Ok(()) => {}
            Err(e) if e.code == ErrorCode::NotFound => {}
            Err(e) => return Err(e),
        }
        self.forget_join_request(group_id)
    }

    /// What the server says of us when a link is looked up: neither in the group nor waiting to
    /// be let in means a request of ours was turned down (nobody tells the one who asked).
    fn note_join_request_state(&self, group_id: &str, lookup: &serde_json::Value) -> Result<()> {
        let waiting = |k: &str| lookup[k].as_bool().unwrap_or(false);
        if !waiting("is_member") && !waiting("requested") {
            self.forget_join_request(group_id)?;
        }
        Ok(())
    }

    /// We are no longer waiting to be let into the group: neither the request is remembered
    /// nor the call link its link named when we asked (engine/call_links.rs).
    fn forget_join_request(&self, group_id: &str) -> Result<()> {
        self.db.borrow().kv_delete(&format!("join_requested:{group_id}"))?;
        self.forget_requested_call_link(group_id)
    }

    /// Pending requests to join (admins), with the names the requesters gave.
    pub async fn group_join_requests(self: &Rc<Self>, conv_id: &str) -> Result<Vec<JoinRequest>> {
        let gid = self.require_group_conv(conv_id)?;
        self.require_admin(&gid)?;
        let g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        let blob_key = g.invite_secret.as_deref().and_then(|s| decode_secret(s).ok()).map(|s| crypto::invite_keys(&s).1);
        #[derive(Deserialize)]
        struct Req {
            account_id: String,
            #[serde(default)]
            intro: Option<String>,
            requested_at: i64,
        }
        #[derive(Deserialize)]
        struct Resp {
            requests: Vec<Req>,
        }
        let resp: Resp = self.session()?.api.get(&format!("/v1/groups/{gid}/requests")).await?;
        let mut out = Vec::new();
        for r in resp.requests {
            // The intro opens with the current link's key (requests made with an older link
            // show the name we know, if any).
            let intro: Option<Intro> = match (&blob_key, &r.intro) {
                (Some(k), Some(i)) => unb64(i)
                    .ok()
                    .and_then(|i| crypto::aead_open(k, &i, INTRO_AAD).ok())
                    .and_then(|p| serde_json::from_slice(&p).ok()),
                _ => None,
            };
            // An intro naming another account than the one the server attached it to is
            // discarded entirely (name included); one without an account id (older client)
            // is shown but its profile key is not trusted for this account.
            let intro = intro.filter(|i| i.account_id.as_deref().is_none_or(|a| a == r.account_id));
            let _ = self.ensure_contact(&r.account_id).await;
            if let Some(i) = intro.as_ref().filter(|i| i.account_id.is_some()) {
                self.update_profile_key(&r.account_id, &i.profile_key).await;
            }
            let c = self.contact_model(&r.account_id)?;
            let name = intro
                .map(|i| crate::sanitize::clean_display_text(&i.name, 100))
                .filter(|n| !n.is_empty())
                .unwrap_or(c.display_name);
            out.push(JoinRequest { account_id: r.account_id, name, avatar_path: c.avatar_path, requested_at: r.requested_at });
        }
        Ok(out)
    }

    /// Lets a requester in: they get the group key pairwise like any added member.
    pub async fn approve_join_request(&self, conv_id: &str, account_id: &str) -> Result<GroupInfo> {
        let gid = self.require_group_conv(conv_id)?;
        self.require_admin(&gid)?;
        self.require_not_ended(&gid)?;
        let _: serde_json::Value =
            self.session()?.api.post(&format!("/v1/groups/{gid}/requests/{account_id}/approve"), &json!({})).await?;
        self.sync_group(&gid, None).await?;
        let new = vec![account_id.to_string()];
        self.attest_added(&gid, &new)?;
        let id = self.broadcast_group_control(&gid, GroupChange::MembersAdded { accounts: new.clone() }, &[])?;
        self.share_profile_key_in_group(&gid, Some(new.clone()))?;
        self.send_labels_to(&gid, &new)?;
        self.insert_system_message(conv_id, "group_member_added", Some(self.me()?), new, None, Some(format!("grp-{id}")), now_ms())?;
        // Let in from the lobby of a call in progress (a call link, engine/call_links.rs): they
        // hear of the call now, so that they join it rather than start another.
        self.announce_call_to(&gid, account_id).await;
        self.group_info(conv_id)
    }

    pub async fn reject_join_request(&self, conv_id: &str, account_id: &str) -> Result<GroupInfo> {
        let gid = self.require_group_conv(conv_id)?;
        self.require_admin(&gid)?;
        self.session()?.api.delete::<()>(&format!("/v1/groups/{gid}/requests/{account_id}"), None).await?;
        // A call link lets them ask again with its next link (engine/call_links.rs).
        self.note_call_link_denied(&gid, account_id)?;
        self.sync_group(&gid, None).await?;
        self.group_info(conv_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_round_trip() {
        let s = new_invite_secret();
        let link = invite_link(&s);
        assert!(link.starts_with("chatapp://join/"));
        let bytes = parse_invite_link(&link).unwrap();
        assert_eq!(URL_SAFE_NO_PAD.encode(bytes), s);
        // Inside other text, or bare.
        assert_eq!(parse_invite_link(&format!("Join us: {link} !")).unwrap(), bytes);
        assert_eq!(parse_invite_link(&s).unwrap(), bytes);
        assert!(parse_invite_link("chatapp://join/abc").is_err());
        // The web form on the official server, and what its page hands to the app.
        let web = invite_link_on("https://chat.dialog.pm/", &s);
        assert_eq!(web, format!("https://dialog.pm/join/#{s}"));
        assert_eq!(parse_invite_link(&web).unwrap(), bytes);
        assert_eq!(parse_invite_link(&format!("see {web}.")).unwrap(), bytes);
        assert_eq!(parse_invite_link(&format!("dialog://join/{s}")).unwrap(), bytes);
        assert_eq!(invite_link_on("https://chat.example.org", &s), link);
        assert!(parse_invite_link("hello").is_err());
        // Token and blob key differ and are stable.
        let (t1, k1) = crypto::invite_keys(&bytes);
        let (t2, k2) = crypto::invite_keys(&bytes);
        assert_eq!((t1, k1), (t2, k2));
        assert_ne!(t1, k1);
    }
}
