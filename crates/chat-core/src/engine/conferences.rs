//! Scheduled conferences.
//!
//! A conference is an ordinary (v1) group created for it, plus a [`ConferenceMeta`] in the
//! group's end-to-end encrypted metadata: when it starts, how long it is planned for, and who
//! may record. People join with the group's invite link (engine/invites.rs): the link secret
//! never reaches the server, joiners prove they hold it to the other members (engine/attest.rs)
//! and get the group key from the link's blob. The conference itself is the group's call
//! (engine/group_calls.rs): the same full mesh, the same limit of [`MAX_PEOPLE`].
//!
//! Why a group and not a new kind of room: everything a conference needs already exists for
//! groups and is already end-to-end (membership attestation, sender keys, the invite link, the
//! call, the chat the recording is sent to, removing and banning a participant), and a client
//! from before conferences that opens the link simply joins a group and can take the call.
//!
//! What the server sees: a group with an invite link, as for any group. It does not learn
//! that the group is a conference, its title, time or recording rule.
//!
//! What only honest clients enforce (the server knows none of it): the limit of people who
//! join with the link, the time from which the call can be started, the end of the link's
//! validity for joiners, and the recording rule. The creator's own device turns the link off
//! on the server once the conference is over, and the creator can replace it at any time;
//! the call itself never takes more than [`MAX_PEOPLE`] devices whatever a client does.

use std::rc::Rc;
use std::time::Duration;

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::invites::SetInviteRequest;
use super::Inner;
use crate::content::{ConferenceMeta, GroupChange, GroupMetadata};
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::{CreateGroupRequest, GroupSettingsPatch};
use crate::util::now_ms;

/// People in a conference (the call is a full mesh, see engine/group_calls.rs).
pub const MAX_PEOPLE: usize = super::group_calls::MAX_PARTICIPANTS;
/// The call can be started this long before the planned start (the creator: at any time).
pub const OPENS_EARLY_MS: i64 = 15 * 60_000;
/// The link lets people in until this long after the planned end.
pub const LINK_GRACE_MS: i64 = 60 * 60_000;
/// "Starts soon" reminder.
pub const REMINDER_MS: i64 = 10 * 60_000;
/// The "it started" reminder is not shown later than this after the start.
const START_REMINDER_WINDOW_MS: i64 = 5 * 60_000;
const MAX_AHEAD_MS: i64 = 366 * 86_400_000;
const TICK: Duration = Duration::from_secs(20);
const EXPIRE_RETRY_MS: i64 = 10 * 60_000;

pub const RECORDING_RULES: &[&str] = &["none", "creator", "all"];

/// A conference as received: unknown recording rules mean "nobody", times are kept in range.
/// None when it is not usable at all.
pub fn clean_meta(m: &ConferenceMeta) -> Option<ConferenceMeta> {
    if m.starts_at <= 0 || !crate::util::is_id(&m.created_by) {
        return None;
    }
    Some(ConferenceMeta {
        starts_at: m.starts_at,
        duration_min: m.duration_min.clamp(5, 24 * 60),
        recording: if RECORDING_RULES.contains(&m.recording.as_str()) { m.recording.clone() } else { "none".into() },
        created_by: m.created_by.clone(),
        cancelled: m.cancelled,
    })
}

pub fn ends_at(m: &ConferenceMeta) -> i64 {
    m.starts_at.saturating_add(m.duration_min.saturating_mul(60_000))
}

/// "cancelled" | "upcoming" | "open" (the call can be started) | "ended".
pub fn state_at(m: &ConferenceMeta, now: i64) -> &'static str {
    if m.cancelled {
        "cancelled"
    } else if now > ends_at(m) {
        "ended"
    } else if now >= m.starts_at - OPENS_EARLY_MS {
        "open"
    } else {
        "upcoming"
    }
}

/// Whether `account` may record under the conference's rule.
pub fn may_record(m: &ConferenceMeta, account: &str) -> bool {
    match m.recording.as_str() {
        "all" => true,
        "creator" => m.created_by == account,
        _ => false,
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateConferenceRequest {
    pub title: String,
    /// UTC milliseconds.
    pub starts_at: i64,
    pub duration_min: i64,
    /// "none" | "creator" | "all"
    pub recording: String,
}

/// A conference we are in (also part of `GroupInfo`).
#[derive(Debug, Clone, Serialize)]
pub struct Conference {
    pub conversation_id: String,
    pub group_id: String,
    pub title: String,
    pub starts_at: i64,
    pub duration_min: i64,
    pub ends_at: i64,
    /// From when the call can be started by anyone in it.
    pub opens_at: i64,
    pub recording: String,
    pub created_by: String,
    /// We created it.
    pub mine: bool,
    pub cancelled: bool,
    /// See [`state_at`].
    pub state: String,
    /// The join link (admins, while it is on).
    pub link: Option<String>,
    pub member_count: usize,
    pub max_people: usize,
    /// The recording rule lets us record.
    pub can_record: bool,
}

/// What a link says about its conference before joining (part of `InvitePreview`).
#[derive(Debug, Clone, Serialize)]
pub struct ConferencePreview {
    pub starts_at: i64,
    pub duration_min: i64,
    pub ends_at: i64,
    pub recording: String,
    pub cancelled: bool,
    /// The link no longer lets people in (the conference is over).
    pub ended: bool,
    pub full: bool,
    pub max_people: usize,
}

/// Payload of the `conference_reminder` event.
#[derive(Debug, Clone, Serialize)]
pub struct ConferenceReminder {
    pub conversation_id: String,
    pub group_id: String,
    pub title: String,
    pub starts_at: i64,
    /// "soon" (starts within [`REMINDER_MS`]) | "start" (it starts now)
    pub kind: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Reminded {
    starts_at: i64,
    soon: bool,
    start: bool,
}

pub fn preview_of(m: &ConferenceMeta, member_count: i64, now: i64) -> ConferencePreview {
    ConferencePreview {
        starts_at: m.starts_at,
        duration_min: m.duration_min,
        ends_at: ends_at(m),
        recording: m.recording.clone(),
        cancelled: m.cancelled,
        ended: now > ends_at(m) + LINK_GRACE_MS,
        full: member_count >= MAX_PEOPLE as i64,
        max_people: MAX_PEOPLE,
    }
}

/// Why someone who is not in the conference yet cannot join with its link now, if so.
pub fn join_refusal(m: &ConferenceMeta, member_count: i64, now: i64) -> Option<CoreError> {
    if m.cancelled {
        Some(CoreError::new(ErrorCode::ConferenceCancelled, "this conference was cancelled"))
    } else if now > ends_at(m) + LINK_GRACE_MS {
        Some(CoreError::new(ErrorCode::ConferenceEnded, "this conference is over"))
    } else if member_count >= MAX_PEOPLE as i64 {
        Some(CoreError::new(ErrorCode::ConferenceFull, "this conference is full"))
    } else {
        None
    }
}

impl Inner {
    /// The conference of a group, if it is one.
    pub(super) fn conference_meta(&self, group_id: &str) -> Option<ConferenceMeta> {
        self.group_row(group_id).ok().flatten().and_then(|g| g.conference)
    }

    pub(super) fn conference_of(&self, conv_id: &str, group_id: &str) -> Option<Conference> {
        let g = self.group_row(group_id).ok().flatten()?;
        let m = g.conference.clone()?;
        let me = self.me().ok()?;
        let admin = !g.is_left() && g.members.iter().any(|x| x.account_id == me && x.role == "admin");
        Some(Conference {
            conversation_id: conv_id.to_string(),
            group_id: group_id.to_string(),
            title: g.name.clone(),
            starts_at: m.starts_at,
            duration_min: m.duration_min,
            ends_at: ends_at(&m),
            opens_at: m.starts_at - OPENS_EARLY_MS,
            recording: m.recording.clone(),
            mine: m.created_by == me,
            state: state_at(&m, now_ms()).to_string(),
            link: if admin && g.invite_on { g.invite_secret.as_deref().map(|s| self.invite_link_of(s)) } else { None },
            member_count: g.members.len(),
            max_people: MAX_PEOPLE,
            can_record: may_record(&m, &me),
            cancelled: m.cancelled,
            created_by: m.created_by,
        })
    }

    /// The conferences we are in, soonest first.
    pub fn list_conferences(&self) -> Result<Vec<Conference>> {
        let ids: Vec<String> = self
            .db
            .borrow()
            .conn
            .prepare("SELECT group_id FROM groups WHERE conference_json IS NOT NULL AND left_group = 0")
            .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())?;
        let mut out = Vec::new();
        for gid in ids {
            let Some(conv) = self.conversation_id_for_group(&gid)? else { continue };
            if let Some(c) = self.conference_of(&conv, &gid) {
                out.push(c);
            }
        }
        out.sort_by_key(|c| c.starts_at);
        Ok(out)
    }

    pub fn get_conference(&self, conv_id: &str) -> Result<Option<Conference>> {
        let Some(gid) = self.conversation_row(conv_id)?.group_id else { return Ok(None) };
        Ok(self.conference_of(conv_id, &gid))
    }

    /// Rewrites the group's metadata with this invite secret and conference (the local row
    /// follows at the next sync, which also notes what changed).
    async fn put_conference_metadata(&self, gid: &str, invite: Option<String>, conference: Option<ConferenceMeta>) -> Result<()> {
        let g = self.group_row(gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        let key = self.group_key(gid)?;
        let avatar = self.current_group_avatar(gid, &key).await;
        let md = GroupMetadata { name: g.name, description: g.description, avatar, invite, conference, call_link: self.call_link_meta(gid) };
        let _: serde_json::Value = self
            .session()?
            .api
            .put(
                &format!("/v1/groups/{gid}/metadata"),
                &json!({ "metadata": self.seal_metadata(&key, &md)?, "avatar_id": md.avatar.as_ref().map(|a| a.cdn_id.clone()) }),
            )
            .await?;
        Ok(())
    }

    /// Creates a conference: its group (only us in it), the join link, the schedule.
    pub async fn create_conference(&self, req: CreateConferenceRequest) -> Result<Conference> {
        let now = now_ms();
        if !RECORDING_RULES.contains(&req.recording.as_str()) {
            return Err(CoreError::invalid("recording must be \"none\", \"creator\" or \"all\""));
        }
        if !(5..=24 * 60).contains(&req.duration_min) {
            return Err(CoreError::invalid("the duration must be between 5 minutes and 24 hours"));
        }
        if req.starts_at < now - 5 * 60_000 || req.starts_at > now + MAX_AHEAD_MS {
            return Err(CoreError::invalid("the start must be between now and a year from now"));
        }
        let me = self.me()?;
        let meta = ConferenceMeta {
            starts_at: req.starts_at,
            duration_min: req.duration_min,
            recording: req.recording,
            created_by: me,
            cancelled: false,
        };
        // An ordinary group (invite links are not available for private v2 groups yet). Only
        // admins may rewrite its metadata (the server enforces it), so a participant cannot
        // change the recording rule; messages there do not disappear by default, so that a
        // recording sent to it stays.
        let settings = GroupSettingsPatch { only_admins_edit: Some(true), disappearing_seconds: Some(0), ..Default::default() };
        let conv = self
            .create_group_v1(CreateGroupRequest {
                name: req.title,
                description: None,
                member_account_ids: vec![],
                avatar_path: None,
                settings: Some(settings),
            })
            .await?;
        let gid = conv.group_id.clone().ok_or_else(|| CoreError::internal("group without id"))?;
        let secret = super::invites::new_invite_secret();
        let published = async {
            self.put_conference_metadata(&gid, Some(secret.clone()), Some(meta.clone())).await?;
            // The blob (preview for whoever holds the link) reads the conference from the row.
            self.db.borrow().conn.execute(
                "UPDATE groups SET invite_secret = ?2, conference_json = ?3 WHERE group_id = ?1",
                params![gid, secret, serde_json::to_string(&meta)?],
            )?;
            self.publish_invite(&gid, &secret, false).await?;
            self.sync_group(&gid, None).await
        }
        .await;
        if let Err(e) = published {
            // Not half a conference: the group we just made is left again.
            if let Err(e2) = self.leave_group(&conv.id).await {
                log::warn!("conference cleanup: {e2}");
            }
            let _ = self.delete_conversation(&conv.id);
            return Err(e.context("conference"));
        }
        self.emit_group(&gid);
        self.conference_of(&conv.id, &gid).ok_or_else(|| CoreError::internal("conference not stored"))
    }

    /// Cancels the conference (its creator, or another admin): the link stops working and
    /// everyone in it sees it cancelled. The group and its chat stay.
    pub async fn cancel_conference(&self, conv_id: &str) -> Result<Conference> {
        let gid = self.require_group_conv(conv_id)?;
        self.require_admin(&gid)?;
        let g = self.group_row(&gid)?.ok_or_else(|| CoreError::not_found("group"))?;
        let mut meta = g.conference.clone().ok_or_else(|| CoreError::invalid("not a conference"))?;
        if g.invite_on {
            self.session()?.api.delete::<()>(&format!("/v1/groups/{gid}/invite"), None).await?;
        }
        meta.cancelled = true;
        self.put_conference_metadata(&gid, None, Some(meta)).await?;
        self.sync_group(&gid, None).await?;
        // Members read the new metadata when they get this.
        self.broadcast_group_control(&gid, GroupChange::DescriptionChanged, &[])?;
        self.conference_of(conv_id, &gid).ok_or_else(|| CoreError::internal("conference not stored"))
    }

    /// Called when a sync read the group's metadata: tells the chat when the conference was
    /// cancelled.
    pub(super) fn note_conference_change(&self, group_id: &str, old: Option<&ConferenceMeta>, new: Option<&ConferenceMeta>) -> Result<()> {
        let Some(new) = new else { return Ok(()) };
        if new.cancelled && !old.is_some_and(|o| o.cancelled) {
            if let Some(conv) = self.conversation_id_for_group(group_id)? {
                self.insert_system_message(
                    &conv,
                    "conference_cancelled",
                    Some(new.created_by.clone()),
                    vec![],
                    None,
                    Some(format!("conf-cancelled-{group_id}")),
                    now_ms(),
                )?;
            }
        }
        Ok(())
    }

    /// Whether a new call may be started in this group now (always, for an ordinary group).
    pub(super) fn conference_call_gate(&self, group_id: &str) -> Result<()> {
        let Some(m) = self.conference_meta(group_id) else { return Ok(()) };
        if m.cancelled {
            return Err(CoreError::new(ErrorCode::ConferenceCancelled, "this conference was cancelled"));
        }
        if now_ms() < m.starts_at - OPENS_EARLY_MS && self.me()? != m.created_by {
            return Err(CoreError::new(ErrorCode::ConferenceNotOpen, "this conference has not opened yet"));
        }
        Ok(())
    }

    /// Whether the recording rule of the group's conference lets us record (never in an
    /// ordinary group call).
    pub(super) fn may_record_in(&self, group_id: &str) -> bool {
        match (self.conference_meta(group_id), self.me()) {
            (Some(m), Ok(me)) => may_record(&m, &me),
            _ => false,
        }
    }

    /// Reminders, and the end of the link once the conference is over.
    pub(super) async fn conference_loop(self: Rc<Self>) {
        loop {
            self.conference_tick().await;
            crate::platform::rt::sleep(TICK).await;
        }
    }

    async fn conference_tick(&self) {
        let Ok(list) = self.list_conferences() else { return };
        let now = now_ms();
        for c in list {
            if c.cancelled {
                continue;
            }
            let key = format!("conf_reminded:{}", c.group_id);
            let mut r: Reminded = self.db.borrow().kv_get_json(&key).ok().flatten().unwrap_or_default();
            if r.starts_at != c.starts_at {
                r = Reminded { starts_at: c.starts_at, ..Default::default() };
            }
            let kind = if !r.start && now >= c.starts_at && now < c.starts_at + START_REMINDER_WINDOW_MS {
                r.start = true;
                r.soon = true;
                Some("start")
            } else if !r.soon && now >= c.starts_at - REMINDER_MS && now < c.starts_at {
                r.soon = true;
                Some("soon")
            } else {
                None
            };
            if let Some(kind) = kind {
                if let Err(e) = self.db.borrow().kv_set_json(&key, &r) {
                    log::warn!("conference reminder: {e}");
                    continue;
                }
                self.emit(
                    "conference_reminder",
                    &ConferenceReminder {
                        conversation_id: c.conversation_id.clone(),
                        group_id: c.group_id.clone(),
                        title: c.title.clone(),
                        starts_at: c.starts_at,
                        kind: kind.to_string(),
                    },
                );
            }
            // Over, nobody in the call: the creator's device turns the link off on the server.
            let live = self.group_calls.borrow().get(&c.group_id).is_some_and(|g| g.is_live());
            if c.mine && c.link.is_some() && !live && now > c.ends_at + LINK_GRACE_MS {
                let try_key = format!("conf_expire_try:{}", c.group_id);
                let last = self.db.borrow().kv_get_json::<i64>(&try_key).ok().flatten().unwrap_or(0);
                if now - last < EXPIRE_RETRY_MS {
                    continue;
                }
                let _ = self.db.borrow().kv_set_json(&try_key, &now);
                let req = SetInviteRequest { conversation_id: c.conversation_id.clone(), enabled: false, approval: None, reset: false };
                match self.set_group_invite(req).await {
                    Ok(_) => log::info!("conference {}: the link is off (the conference is over)", c.group_id),
                    Err(e) => log::warn!("conference {}: turning the link off: {e}", c.group_id),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(recording: &str) -> ConferenceMeta {
        ConferenceMeta {
            starts_at: 1_800_000_000_000,
            duration_min: 60,
            recording: recording.into(),
            created_by: "11111111-1111-4111-8111-111111111111".into(),
            cancelled: false,
        }
    }

    #[test]
    fn states_follow_the_clock() {
        let m = meta("none");
        let start = m.starts_at;
        assert_eq!(state_at(&m, start - OPENS_EARLY_MS - 1), "upcoming");
        assert_eq!(state_at(&m, start - OPENS_EARLY_MS), "open");
        assert_eq!(state_at(&m, start + 60 * 60_000), "open");
        assert_eq!(state_at(&m, start + 60 * 60_000 + 1), "ended");
        let cancelled = ConferenceMeta { cancelled: true, ..m };
        assert_eq!(state_at(&cancelled, start), "cancelled");
    }

    #[test]
    fn recording_rule() {
        let creator = "11111111-1111-4111-8111-111111111111";
        let other = "22222222-2222-4222-8222-222222222222";
        assert!(!may_record(&meta("none"), creator));
        assert!(!may_record(&meta("none"), other));
        assert!(may_record(&meta("creator"), creator));
        assert!(!may_record(&meta("creator"), other));
        assert!(may_record(&meta("all"), creator));
        assert!(may_record(&meta("all"), other));
        // A rule this version does not know lets nobody record.
        let odd = clean_meta(&meta("moderators")).unwrap();
        assert_eq!(odd.recording, "none");
        assert!(!may_record(&odd, creator));
    }

    #[test]
    fn link_lets_people_in_until_the_end() {
        let m = meta("none");
        let end = ends_at(&m);
        assert!(join_refusal(&m, 1, m.starts_at - 30 * 86_400_000).is_none(), "long before: people can sign up");
        assert!(join_refusal(&m, 7, end + LINK_GRACE_MS).is_none());
        assert_eq!(join_refusal(&m, 7, end + LINK_GRACE_MS + 1).unwrap().code, ErrorCode::ConferenceEnded);
        // The ninth person.
        assert_eq!(join_refusal(&m, MAX_PEOPLE as i64, m.starts_at).unwrap().code, ErrorCode::ConferenceFull);
        let cancelled = ConferenceMeta { cancelled: true, ..m.clone() };
        assert_eq!(join_refusal(&cancelled, 1, m.starts_at).unwrap().code, ErrorCode::ConferenceCancelled);
        let p = preview_of(&m, MAX_PEOPLE as i64, m.starts_at);
        assert!(p.full && !p.ended && !p.cancelled);
    }

    #[test]
    fn unusable_metadata_is_dropped() {
        assert!(clean_meta(&ConferenceMeta { starts_at: 0, ..meta("all") }).is_none());
        assert!(clean_meta(&ConferenceMeta { created_by: "someone".into(), ..meta("all") }).is_none());
        assert_eq!(clean_meta(&ConferenceMeta { duration_min: 1_000_000, ..meta("all") }).unwrap().duration_min, 24 * 60);
        // Metadata from before conferences has none; with one, older clients still read the rest.
        let md: GroupMetadata = serde_json::from_str(r#"{"name":"G"}"#).unwrap();
        assert!(md.conference.is_none());
        let with = GroupMetadata { name: "G".into(), conference: Some(meta("all")), ..Default::default() };
        let json = serde_json::to_string(&with).unwrap();
        #[derive(Deserialize)]
        struct OldMetadata {
            name: String,
        }
        assert_eq!(serde_json::from_str::<OldMetadata>(&json).unwrap().name, "G");
    }
}
