//! Group voice and video calls: full mesh by default, through the media server for large calls.
//!
//! Every pair of participants has its own WebRTC peer connection (DTLS-SRTP, the fingerprint
//! travels in the end-to-end encrypted SDP); media never touches our server except through the
//! TURN relay. That keeps calls small: at most [`MAX_PARTICIPANTS`] devices.
//!
//! Large calls (up to [`SFU_MAX_PARTICIPANTS`]) go through the media server (server-sfu/) when
//! the server has one and the one who starts the call asks for it (the UI does so for large
//! groups, or on request). Every device then has one connection to the media server, which
//! copies the streams between them; the frames are end-to-end encrypted by their senders with
//! keys the media server never sees (engine/sfu_keys.rs). Such a call is marked in every
//! presence (`group_join`): `sfu: {"v": 1, "s": <base64 32-byte call secret>, "n": room
//! number}` (the media server's room is derived from the secret, see `sfu_keys::room_id`) and
//! `tag` with `tn`, the device's stream tag on the media server and the nonce it was made with
//! (`sfu_keys::tag_for`: a tag is bound to its device, nobody can announce another's). Keys go
//! pairwise as `group_key` `{"k": <base64 32 bytes>, "i": index, "t": the sender's tag}`, never
//! in a group envelope. All the signaling-level features (recording, hands, reactions, mute
//! requests, removal by an admin, camera and screen announcements) stay on this encrypted path;
//! a removal or departure gives everyone left a new key. A device whose presence has no valid
//! `tag` in such a call (an app from before large calls) is listed as `outdated`: it cannot
//! take part, and it is told so with a `group_hangup` `{"reason": "update"}`. An app that
//! cannot encrypt frames (some webviews) does not join (`sfu_capable`).
//!
//! More of large calls, all pairwise (to one device, never in a group envelope):
//! * `group_key_request` `{}`: "send me your key again", from a participant whose key of ours
//!   fell out of the ratchet window (the app asks with `group_call_key_request`), or that sees
//!   a later room number than its own. Answered (key, and the room certificate if any) only to
//!   a device that is in the call with a tag, not removed, and was given our key before; at
//!   most [`KEY_REQUESTS_PER_WINDOW`] per requester in [`KEY_REQUEST_WINDOW_MS`].
//! * `group_room` (a room certificate, `sfu_keys::RoomCert`): when an admin takes an account
//!   out of a large call, the call moves to another room of the media server. The admin makes a
//!   new room secret, signs it together with the list of everyone removed so far (its account's
//!   identity key) and gives it to every participant left; the removed account gets nothing
//!   and cannot work out the new room. Every participant passes the newest certificate on to
//!   whoever joins later (in its presence reply, `room`); it is accepted from any member that
//!   is not removed, because what counts is the signature of an admin of our own attested
//!   list. So someone who joins later learns both the room and who was removed, also when the
//!   admin is gone, and gives neither keys nor the room to a removed account. An admin's
//!   presence reply also lists the removed accounts as `removed` (any call, also mesh).
//!   A device that knows from the presences that the call is in a later room than the one it
//!   has waits up to [`ROOM_WAIT_MS`] for the certificate before it uses the media server or
//!   gives out its key (`sfu_ready`).
//! * In a large call a request to mute counts only from a group admin.
//!
//! Signaling reuses the call transport (`Content::Call`) with `group_id` set and kinds that
//! older clients do not know (they drop them instead of ringing a one-to-one call):
//! * `group_join` (to the whole group, sender keys): a device joins; `ring: true` from the one
//!   who starts the call rings the members. Participants repeat it every [`HEARTBEAT_MS`]
//!   (`heartbeat: true`, ephemeral) so crashed devices drop out. A participant that sees a new
//!   one answers with a targeted `group_join` so the newcomer learns who is there.
//! * `group_leave` (to the whole group): a device leaves.
//! * `group_decline` (to our own devices): stop ringing elsewhere.
//! * `group_offer` / `group_answer` / `group_ice` / `group_hangup` / `group_media` (pairwise,
//!   to one device): WebRTC signaling of one pair. To avoid glare, the device with the
//!   smaller `(account_id, device_id)` makes the offer; offers from the other side are dropped.
//!   `group_media` says what a device's video is: `{"camera": bool}` and `{"screen": bool}`
//!   (a computer shares its screen on the pair's video section, in place of its camera; every
//!   pair has that section, also in a voice call, so no new offer is needed).
//!
//! Only end-to-end attested members (engine/attest.rs) take part: signals from anyone else are
//! dropped. Calls ring only in accepted conversations that are not muted, and not during do not
//! disturb (engine/dnd.rs), and never while calls are turned off (engine/call_settings.rs), which
//! also keeps this device from starting or joining one; otherwise the UI just shows that a call
//! is in progress. With relay-only calls every pair says `relay`. When the
//! last participant leaves, every member's history gets a "group call" entry.
//!
//! Recording (conferences only, engine/conferences.rs): a device that records the call on its
//! own disk says so in its presence, `group_join` with `rec: true` (sent at once when it starts
//! or stops, repeated in every heartbeat and in the reply to a newcomer), so everyone in the
//! call, also who joins later, sees who records for as long as they do. The conference's rule
//! decides who may; this device refuses to record against it. Nothing can stop a modified
//! client from recording without saying so, as with any call. Clients from before recording
//! ignore `rec`.
//!
//! Consent to a recording: every recording has an id, `rid` next to `rec`. A device whose app
//! asks its user says `consent` in `caps`; while someone the rule allows records and the user
//! has not agreed, the app holds back its microphone and camera and asks. Agreed: the presence
//! names the recording in `agree: [rid]`, and the recorder mixes that device in from then on
//! (`GroupCallParticipant::recorded`). Not agreed within the server's `consent_seconds`
//! (call_rules.rs): this device leaves the call. The conference's creator, who made the rule, is not asked. A device without
//! `consent` (an older version) is told by `rec` and recorded, as before all this.
//!
//! In the call (clients from before these ignore them; none rings or counts as presence):
//! * A raised hand is part of the presence like recording: `group_join` with `hand: true`, sent
//!   at once when it goes up or down. A device's hand is listed with the time we first saw it
//!   up, which orders the queue. Hands raised too often by one device are ignored.
//! * `group_react` (to the whole group, online only): `{"emoji"}`, exactly one emoji; at most
//!   [`REACTIONS_PER_WINDOW`] per sender device in [`REACTION_WINDOW_MS`], the rest is dropped.
//! * `group_mute` (pairwise): asks that device to mute its microphone; its UI mutes and says
//!   who asked. Nothing unmutes anyone else. Limited per sender.
//! * `group_remove` (to the whole group): `{"account_id"}`, a group admin takes an account out
//!   of the call. Every receiver checks the sender against its own admin list (the attested
//!   one, engine/attest.rs), never against what the signal claims. The removed account's
//!   devices leave and neither ring nor join again for this call; everyone else drops its
//!   devices and ignores their signals for this call, and tells those devices so with a
//!   pairwise `group_hangup` `{"reason": "removed"}` (all that an app from before removals
//!   acts on: it closes that connection). Someone who joins later learns of the
//!   removal from an admin in the call (`removed` in its presence reply) and, in a large call,
//!   from anyone in it (the room certificate above).
//!
//! Calls without captures (engine/call_privacy.rs has the one-to-one kind), also part of the
//! presence, so mesh and large calls have them alike and whoever joins later knows at once:
//! * `caps: ["no_capture"]`: this device can keep the call out of screenshots and recordings. A
//!   device whose presence does not say so (an older version, a browser, Linux) cannot.
//! * `protect: true`: the call is kept out of captures. Any participant may ask; everyone who
//!   heard it repeats it in their own presence, so it outlives the one who asked. There is no
//!   way back: it holds until the call is over. Nobody records such a call either.
//! * `group_protect` `{"captured": "screenshot" | "recording"}` (to the whole group, online
//!   only): a capture was seen on the sender's device all the same.
//! A one-to-one call without captures that continues here starts protected (`carry`).
//!
//! In a conference the organiser decides (`GroupCall::decides`): its creator, or while the
//! creator is not in the call, the group admins in it. `protect` counts from them only (from
//! others just for someone who is not in the call yet, or when nobody who decides is there:
//! they repeat what was decided before). Everyone else asks with `ask: true` in the presence,
//! so an organiser who comes later learns it too; the answer is `protect`, or a pairwise
//! `group_protect` `{"declined": true}`, after which the same person cannot ask again for
//! [`ASK_AGAIN_MS`].

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::send::Job;
use super::call_privacy;
use super::calls::{CAPTURES_PER_WINDOW, CAPTURE_WINDOW_MS};
use super::sfu_keys::{self, KeyAction, KeyState, RoomCert, SenderKey};
use super::{call_checks, conferences, Inner};
use crate::content::{CallSignal, ConferenceMeta, Content};
use crate::error::{CoreError, ErrorCode, Result};
use crate::util::{new_id, now_ms};

/// Devices in one call (each pair is a peer connection, so this stays small).
pub const MAX_PARTICIPANTS: usize = 8;
/// Devices in a call through the media server.
pub const SFU_MAX_PARTICIPANTS: usize = 50;
/// A ring older than this (server time) does not ring anymore.
const RING_MAX_AGE_MS: i64 = 60_000;
/// Unanswered rings stop after this long.
const RING_TIMEOUT_MS: i64 = 45_000;
/// Participants repeat their presence this often...
const HEARTBEAT_MS: i64 = 20_000;
/// ...and are dropped after this long without it.
const PRESENCE_TIMEOUT_MS: i64 = 60_000;
/// Our own device leaves when the UI stopped confirming the call for this long (crashed or
/// reloaded webview).
const UI_TIMEOUT_MS: i64 = 60_000;
/// Other signals older than this belong to a call that is over.
const SIGNAL_MAX_AGE_MS: i64 = 120_000;
const SWEEP_EVERY: Duration = Duration::from_secs(5);

/// Pairwise kinds as the UI names them (sent as `group_<kind>`). "mute" asks that device to
/// mute its microphone.
const PAIR_KINDS: &[&str] = &["offer", "answer", "ice", "hangup", "media", "mute"];
/// Kinds of the UI for the whole call: "hand" (`{"up": bool}`, sent in our presence),
/// "react" (`{"emoji"}`, sent as `group_react`) and "remove" (a group admin takes the account
/// `account_id` out of the call, sent as `group_remove`), "protect" (`{"on": true}` keeps the call
/// out of captures, or asks a conference's organiser to, sent in our presence; `{"captured"}`, sent
/// as `group_protect`; `{"decline": true}`: the organiser says no to the account `account_id`),
/// "consent" (`{"agree": true}`: we agree to be recorded, sent in our presence).
const CALL_KINDS: &[&str] = &["hand", "react", "remove", "protect", "consent"];
/// Reactions per sender device and window; more are dropped (the UI shows repeats as "×n").
pub const REACTIONS_PER_WINDOW: usize = 5;
pub const REACTION_WINDOW_MS: i64 = 3_000;
/// A reaction older than this (server time) is not shown anymore.
const REACTION_MAX_AGE_MS: i64 = 10_000;
/// Requests to mute per sender device and window.
const MUTES_PER_WINDOW: usize = 3;
const MUTE_WINDOW_MS: i64 = 10_000;
/// Hands raised per device and window; more are ignored (nobody floods the others with
/// "raised a hand").
const HANDS_PER_WINDOW: usize = 5;
const HAND_WINDOW_MS: i64 = 60_000;
/// A device that joins with this many others in the call starts muted (the UI mutes it and
/// says so). Lower than the mesh's limit of [`MAX_PARTICIPANTS`]: from there on, one more open
/// microphone is mostly noise.
pub const AUTO_MUTE_FROM: usize = 4;
/// After the organiser declined a conference without captures, the same person may ask again
/// this much later.
pub const ASK_AGAIN_MS: i64 = 5 * 60_000;
/// Requests to the organiser per device and window.
const ASKS_PER_WINDOW: usize = 3;
const ASK_WINDOW_MS: i64 = 60_000;
/// More recordings than this at once are not something our apps agree to.
const MAX_AGREED: usize = MAX_PARTICIPANTS;
/// Requests for our key answered per requester device and window (large calls).
pub const KEY_REQUESTS_PER_WINDOW: usize = 3;
pub const KEY_REQUEST_WINDOW_MS: i64 = 10_000;
/// We ask one sender for its key at most once in this long.
pub const KEY_REQUEST_EVERY_MS: i64 = 5_000;
/// How long a device that enters a large call waits for the certificate of the room the
/// presences speak of, before it goes on with the room it knows.
pub const ROOM_WAIT_MS: i64 = 5_000;
/// A device that enters a large call gives its key out this long after it entered: by then
/// those in the call told it who was removed (their replies come at once), so that a removed
/// account that got to it first, alone, gets nothing. It receives the others' keys meanwhile.
pub const KEY_SETTLE_MS: i64 = 1_500;

/// Whether one more signal fits in a burst limit: `times` are the earlier ones (pruned here),
/// at most `max` within `window` ms. The signal is counted when it fits.
pub fn burst_ok(times: &mut Vec<i64>, now: i64, max: usize, window: i64) -> bool {
    times.retain(|t| now - t < window);
    if times.len() >= max {
        return false;
    }
    times.push(now);
    true
}

/// Whether the device `a` makes the offer to `b` (the smaller one does).
pub fn is_offerer(a: (&str, u32), b: (&str, u32)) -> bool {
    a < b
}

/// A group call's id is what `group_call_start` makes with `new_id` (a random UUID, in lower
/// case) and nothing else: an id picked by hand to sort before the others is not one.
fn valid_call_id(id: &str) -> bool {
    crate::util::is_id(id)
        && !id.bytes().any(|c| c.is_ascii_uppercase())
        && uuid::Uuid::parse_str(id).is_ok_and(|u| u.get_version_num() == 4)
}

/// Two calls started in the same group count as started at once (and the smaller id wins)
/// only when the second shows up this soon after the first.
const GLARE_WINDOW_MS: i64 = 30_000;

/// Whether the call in progress stays when a join for another call arrives. Between two calls
/// started at once every device keeps the smaller id. A call that has been running for a while
/// is not given up for another one, whatever its id: otherwise any member could end it for
/// everyone, at any time, by announcing a call with a smaller id.
fn keeps_running_call(running_id: &str, running_since: i64, other_id: &str, now: i64) -> bool {
    running_id < other_id || now - running_since > GLARE_WINDOW_MS
}

#[derive(Debug, Clone)]
pub struct GroupCall {
    call_id: String,
    group_id: String,
    conversation_id: String,
    started_by: String,
    started_at: i64,
    video: bool,
    /// (account, device) -> last time we heard from it.
    participants: BTreeMap<(String, u32), i64>,
    /// This device is in the call.
    joined: bool,
    /// This device was in the call at some point (for the history entry).
    was_joined: bool,
    /// Another of our devices was in the call at some point: answered there, not missed here.
    joined_elsewhere: bool,
    /// We said no to the call, here or on another of our devices (for the history entry;
    /// `declined` also stands for "does not ring anymore", as after an admin removed us).
    refused: bool,
    /// Last time the UI confirmed it is still in the call.
    ui_seen: i64,
    heartbeat_at: i64,
    ringing: bool,
    ring_at: i64,
    declined: bool,
    /// Devices in the call that say they are recording it -> the recording's id ("" from an
    /// app that gives none).
    recording: BTreeMap<(String, u32), String>,
    /// Devices whose app asks its user before they are recorded.
    can_consent: BTreeSet<(String, u32)>,
    /// Devices -> the recordings they agreed to (ours included).
    agreed: BTreeMap<(String, u32), BTreeSet<String>>,
    /// We are asked to agree to a recording: until when (ms).
    consent_until: Option<i64>,
    /// Devices with a raised hand -> when we first saw it up (our clock).
    hands: BTreeMap<(String, u32), i64>,
    /// The call is kept out of captures: someone in it asked, until it is over.
    protected: bool,
    /// We are (one of) those who asked.
    asked_by_me: bool,
    /// Devices in the call -> whether they can keep it out of captures, from their presence.
    can_protect: BTreeMap<(String, u32), bool>,
    /// Conference: we asked the organiser to keep it out of captures, no answer yet.
    asking: bool,
    /// The organiser declined our request at this time (ms).
    declined_us: Option<i64>,
    /// Conference: devices that ask the organiser to keep it out of captures.
    asks: BTreeSet<(String, u32)>,
    /// Accounts whose request was declined here -> when (ms).
    declined_asks: BTreeMap<String, i64>,
    /// Accounts a group admin took out of this call.
    removed: BTreeSet<String>,
    /// Large call: the secret the media server's room is derived from (None: mesh).
    sfu: Option<[u8; 32]>,
    /// Stream tags on the media server, from the presences.
    tags: BTreeMap<(String, u32), String>,
    /// Our own tag while we are in a large call, and the nonce it was made with.
    my_tag: Option<String>,
    my_tag_nonce: Option<[u8; 16]>,
    /// Our sending key and who has it (large calls).
    keys: Option<KeyState>,
    /// Our key as the UI was last told (it encrypts with this one), with its `seq`. Behind
    /// `keys` while a fresh key is on its way to the others.
    my_key_ui: Option<(SenderKey, u64)>,
    /// A fresh key of ours waits for its messages to go out: the UI is told at this time (ms)
    /// at the latest.
    switch_by: Option<i64>,
    /// Newcomers wait for our key's next ratchet step (a timer runs).
    ratchet_timer: bool,
    /// The others' keys as they gave them to us, each with its `seq`.
    peer_keys: BTreeMap<(String, u32), (SenderKey, u64)>,
    /// Counts the key events of this call (`GroupCallKeyEvent::seq`).
    key_seq: u64,
    /// Devices in a large call whose app cannot take part (no tag): told once to update.
    outdated: BTreeSet<(String, u32)>,
    /// Keys that came before the presence that announces their sender's tag (pairwise and group
    /// messages travel separately), with that tag and when they came: used once a presence
    /// names that very tag.
    pending_keys: BTreeMap<(String, u32), (SenderKey, String, i64)>,
    /// The newest room certificate (large calls, after an admin removed someone).
    room: Option<RoomCert>,
    /// The highest room number the presences of this call spoke of. Not trusted for more than
    /// waiting a moment for its certificate.
    room_seen: u32,
    /// We entered while the presences spoke of a later room than ours: until the certificate
    /// comes or this time (ms) passes, no media server and no keys.
    room_waiting: bool,
    room_wait_until: i64,
    /// Our key is not given out before this time (ms), see [`KEY_SETTLE_MS`]; a timer runs.
    keys_hold_until: i64,
    keys_hold_timer: bool,
}

#[derive(Debug, Serialize)]
pub struct GroupCallParticipant {
    pub account_id: String,
    pub device_id: u32,
    /// This very device.
    pub me: bool,
    /// Their pair must use the TURN relay only (our setting, or the server's for people we
    /// are not in contact with).
    pub relay: bool,
    /// This device says it is recording the call.
    pub recording: bool,
    /// Its hand is raised: since when (ms, our clock; orders the queue).
    pub hand: Option<i64>,
    /// It can keep the call out of captures; null until its presence said.
    pub no_capture: Option<bool>,
    /// While we record: it is part of our recording (its user agreed, or its app is from before
    /// asking and was told).
    pub recorded: bool,
    /// Its stream tag on the media server (large calls). Only streams with the tag of a
    /// participant listed here belong to the call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// In a large call with an app that cannot take part in it (shown as "needs an update").
    pub outdated: bool,
}

/// Where a group call stands with captures.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct GroupCallPrivacy {
    /// Someone in the call asked: every device that can keeps it out of captures until it ends.
    pub protected: bool,
    pub asked_by_me: bool,
    /// We asked the conference's organiser, who has not answered yet.
    pub asking: bool,
    /// Asking turns it on (always, outside conferences); else it goes to the organiser.
    pub decides: bool,
}

/// What this device says about captures as it enters a call.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub struct GroupCallPrivacyRequest {
    /// This device can keep the call out of captures.
    pub can: bool,
    /// We ask for it from the start.
    pub ask: bool,
    /// We come from a one-to-one call that was kept out of captures: so is this one.
    pub carry: bool,
    /// This app asks its user before they are recorded, and leaves when they do not agree.
    pub consent: bool,
}

/// State of a group call (also the payload of the `group_call` event).
#[derive(Debug, Serialize)]
pub struct GroupCallInfo {
    pub group_id: String,
    pub conversation_id: String,
    pub call_id: String,
    pub started_by: String,
    pub started_at: i64,
    pub video: bool,
    pub participants: Vec<GroupCallParticipant>,
    pub joined: bool,
    /// This device should ring now.
    pub ringing: bool,
    /// The call is over (last event for it).
    pub ended: bool,
    pub max_participants: usize,
    /// Who may record: "none" | "creator" | "all" for a conference, None for an ordinary group
    /// call (nobody records those).
    pub recording_rule: Option<String>,
    /// The rule lets this account record.
    pub can_record: bool,
    pub privacy: GroupCallPrivacy,
    /// People who ask us, who decide in this conference, to keep it out of captures.
    pub capture_requests: Vec<String>,
    /// People who record and wait for us to agree: until then the app sends no sound or video
    /// of ours.
    pub consent_to: Vec<String>,
    /// We are a group admin: we may take someone out of the call.
    pub can_remove: bool,
    /// A group admin took us out of this call: no ring, no joining it again.
    pub removed: bool,
    /// Joining with this many others already in the call starts muted.
    pub auto_mute_from: usize,
    /// The call goes through the media server (large call).
    pub sfu: bool,
    /// Large call we are in: the room is known, the app may connect to the media server
    /// (`group_call_sfu_join`). False for a moment after entering a call that moved rooms.
    pub sfu_ready: bool,
    /// Which room of the media server the call is in (it changes when an admin removes
    /// someone). When it changes while we are connected (`group_call_room` event), the app
    /// drops its connection to the media server and joins again.
    pub sfu_epoch: u32,
    /// How many ratchet steps ahead a receiver tries before it asks the sender for its key
    /// (`group_call_key_request`): the one value for every platform.
    pub ratchet_window: u32,
}

/// Payload of the `group_call_room` event: the large call we are in moved to another room of
/// the media server (an admin removed someone). The app closes its connection to the media
/// server and joins again (`group_call_sfu_join` / `group_call_sfu`), keeping its keys.
#[derive(Debug, Serialize)]
pub struct GroupCallRoomEvent {
    pub conversation_id: String,
    pub call_id: String,
    pub epoch: u32,
}

/// `group_call_key_request`: asks one participant of the large call we are in for its media
/// key again (its frames stopped decrypting, beyond the ratchet window).
#[derive(Debug, Deserialize)]
pub struct GroupCallKeyRequest {
    pub conversation_id: String,
    pub account_id: String,
    pub device_id: u32,
}

/// Payload of the `group_call_key` event (and of `group_call_keys`): a sender's media key in a
/// large call. `me`: our own, which the UI starts encrypting with after `switch_in_ms`.
#[derive(Debug, Serialize)]
pub struct GroupCallKeyEvent {
    pub conversation_id: String,
    pub call_id: String,
    pub account_id: String,
    pub device_id: u32,
    pub tag: String,
    /// Base64 of the 32-byte key material.
    pub key: String,
    pub index: u8,
    pub me: bool,
    pub switch_in_ms: i64,
    /// Orders what the core says about keys in one call: an event or an entry of
    /// `group_call_keys` with a lower `seq` than one already applied for that device is old.
    pub seq: u64,
}

#[derive(Debug, Deserialize)]
pub struct GroupCallSfuJoinRequest {
    pub conversation_id: String,
    /// Our SDP offer for the media server.
    pub offer: String,
}

/// Answer of `group_call_sfu_join`: the media server's SDP answer, and our tag.
#[derive(Debug, Serialize)]
pub struct GroupCallSfuAnswer {
    pub answer: String,
    pub tag: String,
    /// The room this connection is for (`GroupCallInfo::sfu_epoch` at the time).
    pub epoch: u32,
}

/// Answer of `group_call_sfu`: where and how to connect to the media server.
#[derive(Debug, Serialize, Deserialize)]
pub struct GroupCallSfuAccess {
    pub url: String,
    /// Good for one connection: ask again for every (re)connect.
    pub token: String,
    pub tag: String,
    /// The room this token is for (`GroupCallInfo::sfu_epoch` at the time).
    #[serde(default)]
    pub epoch: u32,
}

#[derive(Debug, Deserialize)]
pub struct GroupCallRecordingRequest {
    pub conversation_id: String,
    pub on: bool,
    /// A line for the conference's chat, in the user's language ("recording started"): people
    /// on a version from before recording see at least that. Not sent when empty.
    #[serde(default)]
    pub notice: Option<String>,
}

/// Payload of the `group_call_signal` event: WebRTC signaling of one pair.
#[derive(Debug, Serialize)]
pub struct GroupCallSignalEvent {
    pub group_id: String,
    pub conversation_id: String,
    pub call_id: String,
    pub account_id: String,
    pub device_id: u32,
    /// "offer" | "answer" | "ice" | "hangup" | "media" | "mute" (asks us to mute), or for the
    /// whole call "react" (`{"emoji"}`) | "remove" (`{"account_id"}` was taken out of the call
    /// by the sender, a group admin) | "protect" (`{"captured"}`: seen on the sender's device;
    /// `{"declined": true}`: the organiser said no to our request) | "consent" (`{"left":
    /// true}`: we did not agree to a recording in time and are out of the call)
    pub kind: String,
    pub data: Value,
    pub relay: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct GroupCallStartRequest {
    pub conversation_id: String,
    #[serde(default)]
    pub video: bool,
    /// Ask for a large call through the media server (used when the server has one).
    #[serde(default)]
    pub sfu: bool,
    /// This app can encrypt frames and join large calls: when a call is already on in the
    /// group, starting joins it, whatever its kind. (`sfu` says so too.)
    #[serde(default)]
    pub sfu_capable: bool,
    #[serde(default)]
    pub privacy: GroupCallPrivacyRequest,
}

#[derive(Debug, Default, Deserialize)]
pub struct GroupCallJoinRequest {
    pub conversation_id: String,
    pub call_id: String,
    #[serde(default)]
    pub video: bool,
    /// This app can encrypt frames and join large calls.
    #[serde(default)]
    pub sfu_capable: bool,
    #[serde(default)]
    pub privacy: GroupCallPrivacyRequest,
}

#[derive(Debug, Deserialize)]
pub struct GroupCallSignalRequest {
    pub conversation_id: String,
    pub call_id: String,
    pub account_id: String,
    pub device_id: u32,
    pub kind: String,
    #[serde(default)]
    pub data: Value,
}

impl GroupCall {
    fn new(call_id: &str, group_id: &str, conversation_id: &str, started_by: &str, started_at: i64, video: bool) -> Self {
        GroupCall {
            call_id: call_id.to_string(),
            group_id: group_id.to_string(),
            conversation_id: conversation_id.to_string(),
            started_by: started_by.to_string(),
            started_at,
            video,
            participants: BTreeMap::new(),
            joined: false,
            was_joined: false,
            joined_elsewhere: false,
            refused: false,
            ui_seen: 0,
            heartbeat_at: 0,
            ringing: false,
            ring_at: 0,
            declined: false,
            recording: BTreeMap::new(),
            can_consent: BTreeSet::new(),
            agreed: BTreeMap::new(),
            consent_until: None,
            hands: BTreeMap::new(),
            protected: false,
            asked_by_me: false,
            can_protect: BTreeMap::new(),
            asking: false,
            declined_us: None,
            asks: BTreeSet::new(),
            declined_asks: BTreeMap::new(),
            removed: BTreeSet::new(),
            sfu: None,
            tags: BTreeMap::new(),
            my_tag: None,
            my_tag_nonce: None,
            keys: None,
            my_key_ui: None,
            switch_by: None,
            ratchet_timer: false,
            peer_keys: BTreeMap::new(),
            key_seq: 0,
            outdated: BTreeSet::new(),
            pending_keys: BTreeMap::new(),
            room: None,
            room_seen: 0,
            room_waiting: false,
            room_wait_until: 0,
            keys_hold_until: 0,
            keys_hold_timer: false,
        }
    }

    /// The number of the room the call is in as far as we know (0: the first one).
    fn room_n(&self) -> u32 {
        self.room.as_ref().map_or(0, |r| r.n)
    }

    /// The media server's room of the call as far as we know.
    fn room_id(&self) -> Option<String> {
        self.sfu.as_ref().map(|secret| sfu_keys::room_id(secret, self.room.as_ref().map(|r| &r.secret)))
    }

    /// Whether we may use the media server and give out keys: not while we wait for the
    /// certificate of a later room (and with it, the list of who was removed).
    fn sfu_ready(&self, now: i64) -> bool {
        self.sfu.is_some() && !(self.room_waiting && self.room_n() < self.room_seen && now < self.room_wait_until)
    }

    /// Whether `tag` is taken by another device of the call, or is ours.
    fn tag_taken(&self, by: &(String, u32), tag: &str) -> bool {
        self.my_tag.as_deref() == Some(tag) || self.tags.iter().any(|(k, t)| k != by && t == tag)
    }

    fn next_seq(&mut self) -> u64 {
        self.key_seq += 1;
        self.key_seq
    }

    /// Takes a key that waited for the presence announcing `tag`, if there is one for it.
    fn take_pending_key(&mut self, key: &(String, u32), tag: &str) -> Option<(SenderKey, u64)> {
        if self.pending_keys.get(key).is_none_or(|(_, t, _)| t != tag) {
            return None;
        }
        let (k, _, _) = self.pending_keys.remove(key)?;
        let seq = self.next_seq();
        self.peer_keys.insert(key.clone(), (k.clone(), seq));
        Some((k, seq))
    }

    /// A media key from `key` for its streams tagged `tag`: Some when it counts now (the device
    /// is in the call under that tag), else it waits for a presence that announces that tag
    /// (not from a removed account; a bounded number of them).
    fn take_key(&mut self, key: &(String, u32), k: SenderKey, tag: String, now: i64) -> Option<u64> {
        if self.removed.contains(&key.0) {
            return None;
        }
        if self.participants.contains_key(key) && self.tags.get(key) == Some(&tag) {
            let seq = self.next_seq();
            self.peer_keys.insert(key.clone(), (k, seq));
            return Some(seq);
        }
        if self.pending_keys.contains_key(key) || self.pending_keys.len() < SFU_MAX_PARTICIPANTS {
            self.pending_keys.insert(key.clone(), (k, tag, now));
        }
        None
    }

    /// A presence of `key` in a large call announced the (checked) tag `tag`. A device that
    /// entered again has a new tag and a new key: what we had of it is forgotten, it needs our
    /// key anew, and a key of its that came ahead of this presence counts now.
    fn take_tag(&mut self, key: &(String, u32), tag: String) -> Option<(SenderKey, u64)> {
        self.outdated.remove(key);
        if self.tags.get(key).is_some_and(|old| *old != tag) {
            if let Some(k) = self.keys.as_mut() {
                k.given.remove(key);
                k.delivered.remove(key);
            }
            self.peer_keys.remove(key);
        }
        let early = self.take_pending_key(key, &tag);
        self.tags.insert(key.clone(), tag);
        early
    }

    /// Everyone taken out of the call, sorted.
    fn removed_list(&self) -> Vec<String> {
        self.removed.iter().cloned().collect()
    }

    /// Our presence as the reply to a newcomer (pairwise, to its device only): with the room
    /// certificate, which must never go to the whole group, and from an admin the list of
    /// removed accounts.
    fn reply_presence(&self, me: &(String, u32), admin: bool) -> Value {
        let mut data = self.presence(me);
        if let Some(cert) = &self.room {
            data["room"] = call_checks::room_cert_json(cert);
        }
        if admin && !self.removed.is_empty() {
            data["removed"] = json!(self.removed_list());
        }
        data
    }

    fn limit(&self) -> usize {
        if self.sfu.is_some() {
            SFU_MAX_PARTICIPANTS
        } else {
            MAX_PARTICIPANTS
        }
    }

    /// Adds what marks a large call to a presence: the call's secret and our tag.
    fn with_sfu(&self, mut data: Value) -> Value {
        if let Some(secret) = &self.sfu {
            data["sfu"] = json!({ "v": 1, "s": b64(secret), "n": self.room_n() });
            if let (Some(tag), Some(nonce)) = (&self.my_tag, &self.my_tag_nonce) {
                data["tag"] = Value::String(tag.clone());
                data["tn"] = Value::String(hex::encode(nonce));
            }
        }
        data
    }

    /// The other participants that take part through the media server.
    fn sfu_peers(&self, me: &(String, u32)) -> BTreeSet<(String, u32)> {
        self.participants.keys().filter(|k| *k != me && self.tags.contains_key(*k)).cloned().collect()
    }

    /// What our presence (`group_join` as a heartbeat) says about this device.
    fn presence(&self, me: &(String, u32)) -> Value {
        let mut data = json!({ "heartbeat": true, "video": self.video });
        if let Some(id) = self.recording.get(me) {
            data["rec"] = Value::Bool(true);
            data["rid"] = Value::String(id.clone());
        }
        if self.hands.contains_key(me) {
            data["hand"] = Value::Bool(true);
        }
        self.with_sfu(self.with_privacy(me, data))
    }

    /// Adds to a presence what this device can do about captures and recordings, that the call
    /// is to be kept out of captures (or that we ask for it), and what we agreed to.
    fn with_privacy(&self, me: &(String, u32), mut data: Value) -> Value {
        let mut caps = Vec::new();
        if self.can_protect.get(me) == Some(&true) {
            caps.push(call_privacy::CAP);
        }
        if self.can_consent.contains(me) {
            caps.push(call_privacy::CONSENT_CAP);
        }
        if !caps.is_empty() {
            data["caps"] = json!(caps);
        }
        if self.protected {
            data["protect"] = Value::Bool(true);
        } else if self.asking {
            data["ask"] = Value::Bool(true);
        }
        let agreed: Vec<&String> = self.agreed.get(me).into_iter().flatten().filter(|id| !id.is_empty()).collect();
        if !agreed.is_empty() {
            data["agree"] = json!(agreed);
        }
        data
    }

    /// Whether `account` decides if the call is kept out of captures: everyone in a group call;
    /// in a conference its creator or, while the creator is not in the call, a group admin.
    fn decides(&self, conf: Option<&ConferenceMeta>, account: &str, admin: bool) -> bool {
        conf.is_none_or(|m| account == m.created_by || (admin && !self.participants.keys().any(|(a, _)| *a == m.created_by)))
    }

    fn protect(&mut self) {
        self.protected = true;
        self.asked_by_me |= std::mem::take(&mut self.asking);
        self.asks.clear();
    }

    /// We enter the call: what this device can do, and what it asks for or brings along.
    /// `decides`: see [`GroupCall::decides`].
    fn enter_privacy(&mut self, me: &(String, u32), req: GroupCallPrivacyRequest, decides: bool) {
        self.can_protect.insert(me.clone(), req.can);
        if req.consent {
            self.can_consent.insert(me.clone());
        } else {
            self.can_consent.remove(me);
        }
        if decides {
            self.asked_by_me |= req.ask;
            if req.ask || req.carry {
                self.protect();
            }
        } else if req.ask {
            // Once: not again after the organiser said no.
            self.asked_by_me |= self.protected;
            self.asking = !self.protected && self.declined_us.is_none();
        }
    }

    /// What a presence of `key` says about captures. One without `protect` takes nothing back.
    /// `is_admin`: whether an account is a group admin.
    fn take_privacy(&mut self, key: &(String, u32), data: &Value, conf: Option<&ConferenceMeta>, is_admin: impl Fn(&str) -> bool) {
        self.can_protect.insert(key.clone(), call_privacy::can(data));
        if !call_privacy::asks(data) || self.protected {
            return;
        }
        let counts = self.decides(conf, &key.0, is_admin(&key.0)) || {
            // Someone who repeats what was decided before: not over the head of an organiser
            // who is in the call with us, and never against a recording.
            let decided_here = self.joined && self.participants.keys().any(|(a, _)| conf.is_some_and(|m| *a == m.created_by) || is_admin(a));
            !decided_here && self.recording.is_empty()
        };
        if counts {
            self.protect();
        }
    }

    /// What a presence of `key` says about recordings: its own, and the ones it agreed to.
    fn take_recording(&mut self, key: &(String, u32), data: &Value) {
        let id = |v: &Value| v.as_str().filter(|x| crate::util::is_id(x)).map(str::to_string);
        // Every time (absent: it is not recording).
        if data.get("rec").and_then(Value::as_bool).unwrap_or(false) {
            self.recording.insert(key.clone(), data.get("rid").and_then(id).unwrap_or_default());
        } else {
            self.recording.remove(key);
        }
        if call_privacy::has_cap(data, call_privacy::CONSENT_CAP) {
            self.can_consent.insert(key.clone());
        } else {
            self.can_consent.remove(key);
        }
        let agreed = data.get("agree").and_then(Value::as_array).into_iter().flatten().filter_map(id).take(MAX_AGREED).collect();
        self.agreed.insert(key.clone(), agreed);
    }

    /// Whether our recording has the device `key`.
    fn recorded(&self, me: &(String, u32), key: &(String, u32), conf: &ConferenceMeta) -> bool {
        let Some(id) = self.recording.get(me) else { return false };
        key.0 == me.0
            || key.0 == conf.created_by
            // Its presence was heard, and its app does not ask.
            || (self.can_protect.contains_key(key) && !self.can_consent.contains(key))
            || self.agreed.get(key).is_some_and(|a| a.contains(id))
    }

    /// The devices whose recording we have not agreed to and have to: the rule lets them record,
    /// and it is not for us to decide who may.
    fn consent_to(&self, me: &(String, u32), conf: Option<&ConferenceMeta>) -> Vec<(String, u32)> {
        let Some(m) = conf.filter(|m| self.joined && self.can_consent.contains(me) && m.created_by != me.0) else { return Vec::new() };
        self.recording
            .iter()
            .filter(|((a, _), id)| *a != me.0 && conferences::may_record(m, a) && !self.agreed.get(me).is_some_and(|x| x.contains(*id)))
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// We agree to every recording that is on.
    fn agree(&mut self, me: &(String, u32), conf: Option<&ConferenceMeta>) -> bool {
        let ids: Vec<String> = self.consent_to(me, conf).iter().filter_map(|k| self.recording.get(k).cloned()).collect();
        let any = !ids.is_empty();
        self.agreed.entry(me.clone()).or_default().extend(ids);
        any
    }

    /// Follows the recordings: what we agreed to ends with its recording, and the time to agree
    /// (`wait_ms`) runs while there is something to agree to.
    fn settle_consent(&mut self, me: &(String, u32), conf: Option<&ConferenceMeta>, now: i64, wait_ms: i64) {
        let on: BTreeSet<&String> = self.recording.values().collect();
        if let Some(mine) = self.agreed.get_mut(me) {
            mine.retain(|id| on.contains(id));
        }
        if self.consent_to(me, conf).is_empty() {
            self.consent_until = None;
        } else {
            self.consent_until.get_or_insert(now + wait_ms);
        }
    }

    /// Drops what devices no longer in the call said of themselves.
    fn retain_devices(&mut self, keep: impl Fn(&(String, u32)) -> bool) {
        self.recording.retain(|k, _| keep(k));
        self.can_consent.retain(&keep);
        self.agreed.retain(|k, _| keep(k));
        self.hands.retain(|k, _| keep(k));
        self.can_protect.retain(|k, _| keep(k));
        self.asks.retain(&keep);
    }

    /// The call `old`, which we were in, gave way to this one: it stays out of captures.
    fn carry_privacy(&mut self, old: &GroupCall) {
        self.protected |= old.protected;
        self.asked_by_me |= old.asked_by_me;
    }

    fn privacy(&self) -> GroupCallPrivacy {
        GroupCallPrivacy { protected: self.protected, asked_by_me: self.asked_by_me, asking: self.asking, decides: false }
    }

    /// Takes an account out of the call (a group admin's `group_remove`); false if it was
    /// already. Its devices leave the lists; when it is us, nothing rings anymore.
    fn remove_account(&mut self, account: &str, me: &str) -> bool {
        if !self.removed.insert(account.to_string()) {
            return false;
        }
        self.participants.retain(|(a, _), _| a != account);
        self.retain_devices(|(a, _)| a != account);
        self.tags.retain(|(a, _), _| a != account);
        self.outdated.retain(|(a, _)| a != account);
        self.peer_keys.retain(|(a, _), _| a != account);
        self.pending_keys.retain(|(a, _), _| a != account);
        if account == me {
            self.ringing = false;
            self.declined = true;
        }
        true
    }

    /// The devices of an account that are in the call.
    fn devices_of(&self, account: &str) -> Vec<u32> {
        self.participants.keys().filter(|(a, _)| a == account).map(|(_, d)| *d).collect()
    }

    fn live(&self) -> bool {
        self.joined || !self.participants.is_empty()
    }

    /// What the history entry says of the call once it is over (engine/call_log.rs reads it):
    /// `joined` when any of our devices was in it, else `declined` when we said no to it;
    /// neither is a missed call.
    fn history_value(&self, now: i64) -> Value {
        let joined = self.was_joined || self.joined_elsewhere;
        let mut value = json!({ "duration_ms": (now - self.started_at).max(0), "joined": joined, "video": self.video });
        if !joined && self.refused {
            value["declined"] = Value::Bool(true);
        }
        value
    }

    pub(super) fn is_live(&self) -> bool {
        self.live()
    }
}

fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn group_signal(group_id: &str, call_id: &str, kind: &str, data: Value, target_device: Option<u32>) -> Content {
    Content::Call(CallSignal {
        call_id: call_id.to_string(),
        kind: kind.to_string(),
        data,
        target_device,
        group_id: Some(group_id.to_string()),
    })
}

impl Inner {
    /// The group of a group conversation we are still in.
    fn call_group(&self, conv_id: &str) -> Result<String> {
        let row = self.conversation_row(conv_id)?;
        let gid = row.group_id.ok_or_else(|| CoreError::invalid("not a group conversation"))?;
        if self.group_left(&gid) {
            return Err(CoreError::new(ErrorCode::Forbidden, "you are not a member of this group"));
        }
        Ok(gid)
    }

    fn me_device(&self) -> Result<(String, u32)> {
        let s = self.session()?;
        Ok((s.account.account_id.clone(), s.account.device_id))
    }

    fn group_call_info(&self, c: &GroupCall, ended: bool) -> GroupCallInfo {
        let (me, dev) = self.me_device().unwrap_or_default();
        let relay_only = self.calls_relay_only();
        let mine = (me.clone(), dev);
        let conf = self.conference_meta(&c.group_id);
        let admin = self.is_group_admin(&c.group_id, &me);
        let decides = c.decides(conf.as_ref(), &me, admin);
        let people = |keys: Vec<&(String, u32)>| -> Vec<String> { keys.into_iter().map(|(a, _)| a.clone()).collect::<BTreeSet<_>>().into_iter().collect() };
        GroupCallInfo {
            group_id: c.group_id.clone(),
            conversation_id: c.conversation_id.clone(),
            call_id: c.call_id.clone(),
            started_by: c.started_by.clone(),
            started_at: c.started_at,
            video: c.video,
            participants: c
                .participants
                .keys()
                .map(|(a, d)| GroupCallParticipant {
                    account_id: a.clone(),
                    device_id: *d,
                    me: *a == me && *d == dev,
                    relay: !(*a == me && *d == dev) && (relay_only || self.relays_stranger(a)),
                    recording: c.recording.contains_key(&(a.clone(), *d)),
                    hand: c.hands.get(&(a.clone(), *d)).copied(),
                    no_capture: c.can_protect.get(&(a.clone(), *d)).copied(),
                    recorded: conf.as_ref().is_some_and(|m| c.recorded(&mine, &(a.clone(), *d), m)),
                    tag: if *a == me && *d == dev { c.my_tag.clone() } else { c.tags.get(&(a.clone(), *d)).cloned() },
                    outdated: c.outdated.contains(&(a.clone(), *d)),
                })
                .collect(),
            joined: c.joined,
            ringing: c.ringing && !ended,
            ended,
            max_participants: c.limit(),
            recording_rule: conf.as_ref().map(|m| m.recording.clone()),
            can_record: !c.protected && self.may_record_in(&c.group_id),
            privacy: GroupCallPrivacy { decides, ..c.privacy() },
            capture_requests: if c.joined && decides { people(c.asks.iter().filter(|(a, _)| *a != me).collect()) } else { Vec::new() },
            consent_to: people(c.consent_to(&mine, conf.as_ref()).iter().collect()),
            can_remove: admin,
            removed: c.removed.contains(&me),
            auto_mute_from: AUTO_MUTE_FROM,
            sfu: c.sfu.is_some(),
            sfu_ready: c.joined && c.sfu_ready(now_ms()),
            sfu_epoch: c.room_n(),
            ratchet_window: sfu_keys::RATCHET_WINDOW,
        }
    }

    fn emit_group_call(&self, group_id: &str) {
        let wait_ms = self.call_rules().consent_seconds * 1000;
        if let (Ok(me), Some(c)) = (self.me_device(), self.group_calls.borrow_mut().get_mut(group_id)) {
            c.settle_consent(&me, self.conference_meta(group_id).as_ref(), now_ms(), wait_ms);
        }
        let info = self.group_calls.borrow().get(group_id).map(|c| self.group_call_info(c, false));
        if let Some(info) = info {
            self.emit("group_call", &info);
        }
    }

    /// Ends the call once nobody is in it: history entry, last event.
    fn end_group_call_if_empty(&self, group_id: &str) {
        let ended = {
            let mut calls = self.group_calls.borrow_mut();
            match calls.get(group_id) {
                Some(c) if !c.live() => calls.remove(group_id),
                _ => None,
            }
        };
        let Some(c) = ended else { return };
        let value = c.history_value(now_ms()).to_string();
        // A call from before the call log was cleared (engine/call_log.rs) leaves no entry.
        if c.started_at <= self.call_log_cleared_at() {
            self.emit("group_call", &self.group_call_info(&c, true));
            return;
        }
        if let Err(e) = self.insert_system_message(
            &c.conversation_id,
            "group_call",
            Some(c.started_by.clone()),
            vec![],
            Some(value),
            Some(format!("group-call-{}", c.call_id)),
            c.started_at,
        ) {
            log::warn!("group call history: {e}");
        }
        self.emit_call_log();
        self.emit("group_call", &self.group_call_info(&c, true));
    }

    /// Every group call in progress (the Calls tab lists them with a "Join" button).
    pub fn group_calls_active(&self) -> Vec<GroupCallInfo> {
        let mut calls: Vec<GroupCallInfo> = self.group_calls.borrow().values().filter(|c| c.live()).map(|c| self.group_call_info(c, false)).collect();
        calls.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        calls
    }

    /// The call in progress in a group conversation, if any.
    pub fn group_call_state(&self, conv_id: &str) -> Result<Option<GroupCallInfo>> {
        let row = self.conversation_row(conv_id)?;
        let Some(gid) = row.group_id else { return Ok(None) };
        Ok(self.group_calls.borrow().get(&gid).filter(|c| c.live()).map(|c| self.group_call_info(c, false)))
    }

    /// Starts a call in the group (or joins the one already in progress) and rings the members.
    pub async fn group_call_start(self: &Rc<Self>, req: GroupCallStartRequest) -> Result<GroupCallInfo> {
        let gid = self.call_group(&req.conversation_id)?;
        let existing = self.group_calls.borrow().get(&gid).filter(|c| c.live()).map(|c| c.call_id.clone());
        if let Some(call_id) = existing {
            return self
                .group_call_join(GroupCallJoinRequest { conversation_id: req.conversation_id, call_id, video: req.video, sfu_capable: req.sfu || req.sfu_capable, privacy: req.privacy })
                .await;
        }
        // A conference's call opens shortly before its start (engine/conferences.rs).
        self.conference_call_gate(&gid)?;
        // A call link's call, until the link expires (engine/call_links.rs).
        self.call_link_call_gate(&gid)?;
        let me = self.me()?;
        // A large call only when the server has a media server; else the usual mesh.
        let sfu = req.sfu && self.server_has_sfu().await;
        let call_id = new_id();
        let mut call = GroupCall::new(&call_id, &gid, &req.conversation_id, &me, now_ms(), req.video);
        if sfu {
            call.sfu = Some(rand::random());
        }
        self.group_calls.borrow_mut().insert(gid.clone(), call);
        // A call link's members are not rung: people come by the link when they mean to.
        let ring = !self.is_call_link_group(&gid);
        self.join_group_call(&gid, &req.conversation_id, ring, req.video, req.sfu || req.sfu_capable, req.privacy)
    }

    /// Joins the call in progress in the group.
    pub async fn group_call_join(self: &Rc<Self>, req: GroupCallJoinRequest) -> Result<GroupCallInfo> {
        let gid = self.call_group(&req.conversation_id)?;
        let known = self.group_calls.borrow().get(&gid).is_some_and(|c| c.call_id == req.call_id && c.live());
        if !known {
            return Err(CoreError::not_found("this call is over"));
        }
        self.join_group_call(&gid, &req.conversation_id, false, req.video, req.sfu_capable, req.privacy)
    }

    /// Whether the server offers a media server for large calls (`sfu_enabled` in /v1/info).
    async fn server_has_sfu(&self) -> bool {
        let Ok(s) = self.session() else { return false };
        match s.api.get::<Value>("/v1/info").await {
            Ok(info) => info.get("sfu_enabled").and_then(Value::as_bool).unwrap_or(false),
            Err(e) => {
                log::warn!("server info: {e}");
                false
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn join_group_call(self: &Rc<Self>, gid: &str, conv_id: &str, ring: bool, video: bool, sfu_capable: bool, privacy: GroupCallPrivacyRequest) -> Result<GroupCallInfo> {
        if !self.calls_allowed() {
            return Err(CoreError::new(ErrorCode::Forbidden, "calls are turned off in settings"));
        }
        let me = self.me_device()?;
        let now = now_ms();
        let mut wait_for_room = false;
        let (call_id, data) = {
            let mut calls = self.group_calls.borrow_mut();
            let c = calls.get_mut(gid).ok_or_else(|| CoreError::not_found("this call is over"))?;
            if c.removed.contains(&me.0) {
                return Err(CoreError::new(ErrorCode::Forbidden, "a group admin removed you from this call"));
            }
            if c.sfu.is_some() && !sfu_capable {
                // Joining without frame encryption would send media the media server can read.
                return Err(CoreError::new(ErrorCode::Forbidden, "this app cannot join large calls"));
            }
            let others = c.participants.keys().filter(|k| **k != me).count();
            if !c.joined && others >= c.limit() {
                return Err(CoreError::new(ErrorCode::Forbidden, "the call is full"));
            }
            if let Some(secret) = c.sfu.filter(|_| !c.joined) {
                // A new tag and a fresh key for every time we enter.
                let nonce: [u8; 16] = rand::random();
                c.my_tag = Some(sfu_keys::tag_for(&secret, &me.0, me.1, &nonce));
                c.my_tag_nonce = Some(nonce);
                c.keys = Some(KeyState::new());
                c.my_key_ui = None;
                c.switch_by = None;
                c.ratchet_timer = false;
                c.peer_keys.clear();
                c.pending_keys.clear();
                // The call moved to a room we have no certificate of (someone was removed while
                // we were not in it): the others give it to us in a moment.
                c.room_waiting = c.room_n() < c.room_seen;
                c.room_wait_until = now + ROOM_WAIT_MS;
                // Alone in the call there is nobody to hear from first.
                c.keys_hold_until = if c.participants.keys().any(|k| *k != me) { now + KEY_SETTLE_MS } else { 0 };
                c.keys_hold_timer = false;
                wait_for_room = c.room_waiting;
            }
            c.joined = true;
            c.was_joined = true;
            c.ringing = false;
            c.ui_seen = now;
            c.heartbeat_at = now;
            c.hands.remove(&me);
            c.participants.insert(me.clone(), now);
            let decides = c.decides(self.conference_meta(gid).as_ref(), &me.0, self.is_group_admin(gid, &me.0));
            c.enter_privacy(&me, privacy, decides);
            (c.call_id.clone(), c.with_sfu(c.with_privacy(&me, json!({ "ring": ring, "video": video }))))
        };
        // Calling into a group we were added to accepts it.
        self.accept_on_send(conv_id)?;
        self.enqueue(&Job::Group {
            group_id: gid.to_string(),
            content: group_signal(gid, &call_id, "group_join", data, None),
        })?;
        // Our key to everyone already in a large call (and to the UI, even when alone).
        self.refresh_media_keys_with(gid, true);
        if wait_for_room {
            let (inner, gid) = (self.clone(), gid.to_string());
            crate::platform::rt::spawn_local(async move {
                crate::platform::rt::sleep(Duration::from_millis(ROOM_WAIT_MS as u64 + 50)).await;
                inner.room_settled(&gid);
            });
        }
        self.emit_group_call(gid);
        let info = self.group_calls.borrow().get(gid).map(|c| self.group_call_info(c, false));
        info.ok_or_else(|| CoreError::not_found("this call is over"))
    }

    /// Leaves the call (the others are told; the call ends when the last one leaves).
    pub fn group_call_leave(&self, conv_id: &str) -> Result<()> {
        let row = self.conversation_row(conv_id)?;
        let Some(gid) = row.group_id else { return Ok(()) };
        self.leave_group_call(&gid, true)
    }

    fn leave_group_call(&self, gid: &str, tell: bool) -> Result<()> {
        let me = self.me_device()?;
        let call_id = {
            let mut calls = self.group_calls.borrow_mut();
            let Some(c) = calls.get_mut(gid) else { return Ok(()) };
            if !c.joined {
                return Ok(());
            }
            c.joined = false;
            c.participants.remove(&me);
            c.retain_devices(|k| *k != me);
            c.asking = false;
            c.my_tag = None;
            c.my_tag_nonce = None;
            c.keys = None;
            c.my_key_ui = None;
            c.switch_by = None;
            c.ratchet_timer = false;
            c.room_waiting = false;
            c.keys_hold_until = 0;
            c.peer_keys.clear();
            c.pending_keys.clear();
            c.call_id.clone()
        };
        if tell && !self.group_left(gid) {
            self.enqueue(&Job::Group {
                group_id: gid.to_string(),
                content: group_signal(gid, &call_id, "group_leave", Value::Null, None),
            })?;
        }
        self.emit_group_call(gid);
        self.end_group_call_if_empty(gid);
        Ok(())
    }

    /// Stops ringing here and on our other devices.
    pub fn group_call_decline(&self, conv_id: &str) -> Result<()> {
        let gid = self.call_group(conv_id)?;
        let call_id = {
            let mut calls = self.group_calls.borrow_mut();
            let Some(c) = calls.get_mut(&gid) else { return Ok(()) };
            c.ringing = false;
            c.declined = true;
            c.refused = true;
            c.call_id.clone()
        };
        self.enqueue(&Job::OwnDevices { content: group_signal(&gid, &call_id, "group_decline", Value::Null, None) })?;
        self.emit_group_call(&gid);
        Ok(())
    }

    /// This device starts or stops recording the call it is in: everyone in the call is told
    /// (see the module docs). Refused when the conference's rule does not let us record.
    pub async fn group_call_recording(self: &Rc<Self>, req: GroupCallRecordingRequest) -> Result<GroupCallInfo> {
        let gid = self.call_group(&req.conversation_id)?;
        let me = self.me_device()?;
        if req.on && !self.may_record_in(&gid) {
            return Err(CoreError::new(ErrorCode::RecordingNotAllowed, "recording is not allowed in this call"));
        }
        let (call_id, presence, changed) = {
            let mut calls = self.group_calls.borrow_mut();
            let c = calls.get_mut(&gid).filter(|c| c.joined).ok_or_else(|| CoreError::not_found("not in this call"))?;
            if req.on && c.protected {
                return Err(CoreError::new(ErrorCode::RecordingNotAllowed, "this call is kept out of recordings"));
            }
            let changed = if !req.on {
                c.recording.remove(&me).is_some()
            } else if c.recording.contains_key(&me) {
                false
            } else {
                c.recording.insert(me.clone(), new_id());
                true
            };
            (c.call_id.clone(), c.presence(&me), changed)
        };
        if changed {
            // Reliable (not a heartbeat that may be dropped): the others must see it now.
            self.enqueue(&Job::Group { group_id: gid.clone(), content: group_signal(&gid, &call_id, "group_join", presence, None) })?;
            if let Some(text) = req.notice.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                let text: String = text.chars().take(200).collect();
                let msg: crate::model::SendMessageRequest =
                    serde_json::from_value(json!({ "conversation_id": req.conversation_id, "text": text }))?;
                if let Err(e) = self.send_message(msg).await {
                    log::warn!("recording notice: {e}");
                }
            }
            self.emit_group_call(&gid);
        }
        let info = self.group_calls.borrow().get(&gid).map(|c| self.group_call_info(c, false));
        info.ok_or_else(|| CoreError::not_found("this call is over"))
    }

    /// Someone just joined the group with its link while we are in its call: they are told at
    /// once that a call is on (and whether we record it) instead of at our next heartbeat, so
    /// that they join it rather than start a second one.
    pub(super) async fn announce_call_to(&self, group_id: &str, account: &str) {
        let Ok(me) = self.me_device() else { return };
        let state = self.group_calls.borrow().get(group_id).filter(|c| c.joined).map(|c| (c.call_id.clone(), c.presence(&me)));
        let Some((call_id, data)) = state else { return };
        let content = group_signal(group_id, &call_id, "group_join", data, None);
        if let Err(e) = self.send_to_account(account, &content, false).await {
            log::warn!("group call presence to {account}: {e}");
        }
    }

    /// Whether this device is in the group's call and has said it is recording it.
    pub(super) fn recording_announced(&self, group_id: &str) -> bool {
        let Ok(me) = self.me_device() else { return false };
        self.group_calls.borrow().get(group_id).is_some_and(|c| c.joined && c.recording.contains_key(&me))
    }

    /// The UI is still in the call (called every few seconds); without it this device leaves.
    pub fn group_call_heartbeat(&self, conv_id: &str) -> Result<()> {
        let row = self.conversation_row(conv_id)?;
        let Some(gid) = row.group_id else { return Ok(()) };
        if let Some(c) = self.group_calls.borrow_mut().get_mut(&gid).filter(|c| c.joined) {
            c.ui_seen = now_ms();
        }
        Ok(())
    }

    /// Records one in-call signal of `kind` from `who` in its burst limit (see `burst_ok`).
    pub(super) fn call_burst_ok(&self, kind: &str, who: &str, max: usize, window: i64) -> bool {
        let now = now_ms();
        let mut bursts = self.call_bursts.borrow_mut();
        // Forget senders that went quiet (the longest window is a minute).
        bursts.retain(|_, times| times.last().is_some_and(|t| now - t < HAND_WINDOW_MS));
        burst_ok(bursts.entry(format!("{kind}:{who}")).or_default(), now, max, window)
    }

    /// Pairwise WebRTC signaling to one participant of the call we are in, or (`CALL_KINDS`)
    /// a signal of ours to the whole call.
    pub async fn group_call_signal(self: &Rc<Self>, req: GroupCallSignalRequest) -> Result<()> {
        if CALL_KINDS.contains(&req.kind.as_str()) && valid_call_id(&req.call_id) {
            return self.group_call_action(req).await;
        }
        if !PAIR_KINDS.contains(&req.kind.as_str()) || !valid_call_id(&req.call_id) {
            return Err(CoreError::invalid("invalid call signal"));
        }
        let gid = self.call_group(&req.conversation_id)?;
        let (me, dev) = self.me_device()?;
        let peer = (req.account_id.as_str(), req.device_id);
        if peer == (me.as_str(), dev) {
            return Err(CoreError::invalid("cannot signal ourselves"));
        }
        let (in_call, removed, present, large) = self
            .group_calls
            .borrow()
            .get(&gid)
            .filter(|c| c.joined && c.call_id == req.call_id)
            .map(|c| (true, c.removed.contains(&req.account_id), c.participants.contains_key(&(req.account_id.clone(), req.device_id)), c.sfu.is_some()))
            .unwrap_or_default();
        if !in_call {
            return Err(CoreError::not_found("not in this call"));
        }
        if !self.is_attested_member(&gid, &req.account_id) {
            return Err(CoreError::new(ErrorCode::Forbidden, "not a member of this group"));
        }
        if removed {
            return Err(CoreError::new(ErrorCode::Forbidden, "removed from this call"));
        }
        let mine = (me.as_str(), dev);
        match req.kind.as_str() {
            "offer" if !is_offerer(mine, peer) => return Err(CoreError::invalid("the other device makes the offer")),
            "answer" if !is_offerer(peer, mine) => return Err(CoreError::invalid("the other device answers")),
            _ => {}
        }
        let mut data = req.data;
        if req.kind == "mute" {
            if !present {
                return Err(CoreError::not_found("not in this call"));
            }
            // In a large call only a group admin asks others to mute (the receivers check).
            if large && !self.is_group_admin(&gid, &me) {
                return Err(CoreError::new(ErrorCode::Forbidden, "only a group admin can mute someone in a large call"));
            }
            if !self.call_burst_ok("out:mute", &gid, MUTES_PER_WINDOW, MUTE_WINDOW_MS) {
                return Err(CoreError::new(ErrorCode::RateLimited, "too many requests to mute"));
            }
            data = json!({});
        }
        // Our calls are relay-only, or (when the server's setting asks for it) a pair with someone
        // who is not our contact: only relay candidates leave, so they never learn our IP
        // address.
        if self.calls_relay_only() || self.relays_stranger(&req.account_id) {
            match req.kind.as_str() {
                "offer" | "answer" => data = call_checks::relay_only_sdp_signal(&data),
                "ice" => match call_checks::relay_only_ice_signal(&data) {
                    Some(d) => data = d,
                    None => return Ok(()),
                },
                _ => {}
            }
        }
        let content = group_signal(&gid, &req.call_id, &format!("group_{}", req.kind), data, Some(req.device_id));
        self.send_to_account(&req.account_id, &content, false).await
    }

    /// A signal of ours to the whole call we are in: our hand up or down, a reaction, or (a
    /// group admin) taking someone out of the call. See the module docs.
    async fn group_call_action(self: &Rc<Self>, req: GroupCallSignalRequest) -> Result<()> {
        let gid = self.call_group(&req.conversation_id)?;
        let me = self.me_device()?;
        let in_call = self.group_calls.borrow().get(&gid).is_some_and(|c| c.joined && c.call_id == req.call_id);
        if !in_call {
            return Err(CoreError::not_found("not in this call"));
        }
        let call_id = req.call_id;
        match req.kind.as_str() {
            "hand" => {
                let up = req.data.get("up").and_then(Value::as_bool).ok_or_else(|| CoreError::invalid("invalid call signal"))?;
                let presence = {
                    let mut calls = self.group_calls.borrow_mut();
                    let Some(c) = calls.get_mut(&gid) else { return Ok(()) };
                    let changed = if up {
                        !c.hands.contains_key(&me) && c.hands.insert(me.clone(), now_ms()).is_none()
                    } else {
                        c.hands.remove(&me).is_some()
                    };
                    changed.then(|| c.presence(&me))
                };
                if let Some(data) = presence {
                    // Reliable, like recording: everyone must see it now.
                    self.enqueue(&Job::Group { group_id: gid.clone(), content: group_signal(&gid, &call_id, "group_join", data, None) })?;
                    self.emit_group_call(&gid);
                }
                Ok(())
            }
            "react" => {
                let data = call_checks::clean_reaction(&req.data).ok_or_else(|| CoreError::invalid("a reaction is one emoji"))?;
                if !self.call_burst_ok("out:react", &gid, REACTIONS_PER_WINDOW, REACTION_WINDOW_MS) {
                    return Err(CoreError::new(ErrorCode::RateLimited, "too many reactions"));
                }
                // Online only: a reaction that arrives late means nothing.
                self.send_to_group(&gid, &group_signal(&gid, &call_id, "group_react", data, None), true).await
            }
            "consent" => {
                if req.data.get("agree").and_then(Value::as_bool) != Some(true) {
                    return Err(CoreError::invalid("invalid call signal"));
                }
                let conf = self.conference_meta(&gid);
                let presence = {
                    let mut calls = self.group_calls.borrow_mut();
                    let Some(c) = calls.get_mut(&gid) else { return Ok(()) };
                    c.agree(&me, conf.as_ref()).then(|| c.presence(&me))
                };
                if let Some(data) = presence {
                    // Reliable: whoever records waits for it.
                    self.enqueue(&Job::Group { group_id: gid.clone(), content: group_signal(&gid, &call_id, "group_join", data, None) })?;
                    self.emit_group_call(&gid);
                }
                Ok(())
            }
            "protect" if req.data.get("decline").and_then(Value::as_bool) == Some(true) => {
                let (conf, admin) = (self.conference_meta(&gid), self.is_group_admin(&gid, &me.0));
                let devices: Vec<(String, u32)> = {
                    let mut calls = self.group_calls.borrow_mut();
                    let Some(c) = calls.get_mut(&gid) else { return Ok(()) };
                    if conf.is_none() || !c.decides(conf.as_ref(), &me.0, admin) {
                        return Err(CoreError::new(ErrorCode::Forbidden, "only the organiser answers this"));
                    }
                    let devices: Vec<_> = c.asks.iter().filter(|(a, _)| *a == req.account_id).cloned().collect();
                    if !devices.is_empty() {
                        c.asks.retain(|(a, _)| *a != req.account_id);
                        c.declined_asks.insert(req.account_id.clone(), now_ms());
                    }
                    devices
                };
                for (account_id, device) in devices {
                    let content = group_signal(&gid, &call_id, "group_protect", json!({ "declined": true }), Some(device));
                    self.enqueue(&Job::Account { account_id, content })?;
                }
                self.emit_group_call(&gid);
                Ok(())
            }
            "protect" => {
                let data = call_privacy::clean_protect(&req.data).ok_or_else(|| CoreError::invalid("invalid call signal"))?;
                if data.get("captured").is_some() {
                    // Told only in a call that should have none; a burst is one notice.
                    let protected = self.group_calls.borrow().get(&gid).is_some_and(|c| c.protected);
                    if !protected || !self.call_burst_ok("out:captured", &gid, CAPTURES_PER_WINDOW, CAPTURE_WINDOW_MS) {
                        return Ok(());
                    }
                    return self.send_to_group(&gid, &group_signal(&gid, &call_id, "group_protect", data, None), true).await;
                }
                let (conf, admin) = (self.conference_meta(&gid), self.is_group_admin(&gid, &me.0));
                let presence = {
                    let mut calls = self.group_calls.borrow_mut();
                    let Some(c) = calls.get_mut(&gid) else { return Ok(()) };
                    let changed = if c.protected {
                        c.asked_by_me = true;
                        false
                    } else if c.decides(conf.as_ref(), &me.0, admin) {
                        c.asked_by_me = true;
                        c.protect();
                        true
                    } else {
                        // For the organiser to say; one request at a time.
                        if c.declined_us.is_some_and(|at| now_ms() - at < ASK_AGAIN_MS) {
                            return Err(CoreError::new(ErrorCode::RateLimited, "the organiser declined a moment ago"));
                        }
                        !std::mem::replace(&mut c.asking, true)
                    };
                    changed.then(|| c.presence(&me))
                };
                if let Some(data) = presence {
                    // Reliable, like recording: everyone must know now.
                    self.enqueue(&Job::Group { group_id: gid.clone(), content: group_signal(&gid, &call_id, "group_join", data, None) })?;
                }
                self.emit_group_call(&gid);
                Ok(())
            }
            "remove" => {
                let target = req.account_id;
                if !crate::util::is_id(&target) || target == me.0 {
                    return Err(CoreError::invalid("invalid call signal"));
                }
                if !self.is_group_admin(&gid, &me.0) {
                    return Err(CoreError::new(ErrorCode::Forbidden, "only a group admin can remove someone from the call"));
                }
                let (removed, large, devices) = {
                    let mut calls = self.group_calls.borrow_mut();
                    let Some(c) = calls.get_mut(&gid) else { return Ok(()) };
                    if !c.participants.keys().any(|(a, _)| *a == target) {
                        return Err(CoreError::not_found("not in this call"));
                    }
                    let devices = c.devices_of(&target);
                    (c.remove_account(&target, &me.0), c.sfu.is_some(), devices)
                };
                if removed {
                    // Before the removal itself (the outbox keeps the order).
                    self.hang_up_on_removed(&gid, &call_id, &target, &devices)?;
                    self.enqueue(&Job::Group {
                        group_id: gid.clone(),
                        content: group_signal(&gid, &call_id, "group_remove", json!({ "account_id": target }), None),
                    })?;
                    if large {
                        // Everyone left moves to a room the removed account cannot find.
                        self.issue_room_cert(&gid)?;
                    }
                    self.refresh_media_keys(&gid);
                    self.emit_group_call(&gid);
                }
                Ok(())
            }
            _ => Err(CoreError::invalid("invalid call signal")),
        }
    }

    /// Tells the devices of an account taken out of the call that our connection to each of
    /// them is over: a pairwise `group_hangup` `{"reason": "removed"}`, from the admin who
    /// removed it and from everyone in the call who learns of it. For apps from before
    /// removals, which do not know `group_remove`: they would keep the connections of a call
    /// they are no longer in until each one timed out. A hangup is all such an app knows: it
    /// closes its connection to the sender and shows that participant as not connected. It
    /// does not leave (nothing sent to it makes it do that; its user hangs up), and what it
    /// sends for this call afterwards is dropped here. An app that knows removals leaves on
    /// the `group_remove`, and the hangup, before or after it, changes nothing for it.
    fn hang_up_on_removed(&self, gid: &str, call_id: &str, account: &str, devices: &[u32]) -> Result<()> {
        for device in devices {
            let content = group_signal(gid, call_id, "group_hangup", json!({ "reason": "removed" }), Some(*device));
            self.enqueue(&Job::Account { account_id: account.to_string(), content })?;
        }
        Ok(())
    }

    /// A group call signal from the network (`s.group_id` is set). `env_group` is the group of
    /// a sender-key envelope (None for pairwise ones).
    pub(super) async fn handle_group_call_signal(
        self: &Rc<Self>,
        from: &str,
        device: u32,
        sent_at: i64,
        env_group: Option<&str>,
        mut s: CallSignal,
    ) -> Result<()> {
        let Some(gid) = s.group_id.clone() else { return Ok(()) };
        let (me, my_dev) = self.me_device()?;
        if s.target_device.is_some_and(|d| d != my_dev) || (from == me && device == my_dev) {
            return Ok(());
        }
        if env_group.is_some_and(|g| g != gid) || !valid_call_id(&s.call_id) {
            return Ok(());
        }
        let from_me = from == me;
        // Only members an admin vouched for take part; never someone we blocked.
        if self.group_left(&gid) || !self.is_attested_member(&gid, from) || (!from_me && self.is_blocked(from)) {
            log::warn!("dropping group call signal from {from}: not a member of {gid}");
            return Ok(());
        }
        let Some(conv_id) = self.conversation_id_for_group(&gid)? else { return Ok(()) };
        let Some(age) = call_checks::signal_age(now_ms(), sent_at) else { return Ok(()) };
        let key = (from.to_string(), device);
        match s.kind.as_str() {
            "group_join" => {
                if age > PRESENCE_TIMEOUT_MS {
                    return Ok(());
                }
                // A call link's call never rings (people come by the link when they mean to):
                // only an unmodified sender leaves `ring` out, so it is not for the sender to say.
                let ring = s.data.get("ring").and_then(Value::as_bool).unwrap_or(false) && !self.is_call_link_group(&gid);
                let video = s.data.get("video").and_then(Value::as_bool).unwrap_or(false);
                let sfu_presence = call_checks::sfu_presence(&s.data);
                let targeted = s.target_device.is_some();
                let i_am_admin = self.is_group_admin(&gid, &me);
                let conf = self.conference_meta(&gid);
                let known = self.group_calls.borrow().get(&gid).is_some_and(|c| c.call_id == s.call_id);
                // New calls in a group we did not accept count against the same per-caller limit
                // as one-to-one calls from strangers.
                if ring && !from_me && !known && !self.conversation_accepted_id(&conv_id) && !self.allow_call_offer(from, &s.call_id) {
                    log::warn!("dropping group call from {from}: too many calls");
                    return Ok(());
                }
                let now = now_ms();
                let mut replaced: Option<String> = None;
                let mut newly_outdated = false;
                let mut early_key: Option<GroupCallKeyEvent> = None;
                let mut ask_for_room = false;
                let (new_participant, joined, presence, sfu) = {
                    let mut calls = self.group_calls.borrow_mut();
                    match calls.get(&gid) {
                        // Taken out of this call by a group admin: not back in.
                        Some(c) if c.call_id == s.call_id && c.removed.contains(from) => return Ok(()),
                        Some(c) if c.call_id == s.call_id => {}
                        // Two calls started at once: both sides keep the smaller call id. A
                        // call that is not new is kept.
                        Some(c) if c.live() && keeps_running_call(&c.call_id, c.started_at, &s.call_id, now) => return Ok(()),
                        other => {
                            let mut call = GroupCall::new(&s.call_id, &gid, &conv_id, from, sent_at, video);
                            if let Some(old) = other.filter(|c| c.joined) {
                                replaced = Some(old.call_id.clone());
                                call.carry_privacy(old);
                            }
                            calls.insert(gid.clone(), call);
                        }
                    }
                    let c = calls.get_mut(&gid).expect("inserted above");
                    // A large call says so in every presence (how the media server's room is
                    // found). The first presence we see of a call may be one without it (an
                    // app from before large calls that is in the call's list all the same):
                    // while we are not in the call, a later one that has it makes the call
                    // a large one for us too. Once we are in, the call keeps its kind.
                    if c.sfu.is_none() && !c.joined {
                        c.sfu = sfu_presence.map(|(secret, _)| secret);
                    }
                    // The device's tag: only one made for that very device in this call, and
                    // never one in use (see `sfu_keys::tag_for`).
                    let same_call = c.sfu.is_some() && sfu_presence.map(|(secret, _)| secret) == c.sfu;
                    let tag = c.sfu.filter(|_| same_call).and_then(|secret| call_checks::sfu_presence_tag(&s.data, &secret, from, device));
                    if tag.as_ref().is_some_and(|t| c.tag_taken(&key, t)) {
                        log::warn!("dropping group call presence from {from}/{device}: its tag is in use");
                        return Ok(());
                    }
                    let new = !c.participants.contains_key(&key);
                    if new && c.participants.len() >= c.limit() {
                        log::warn!("group call {} is full; ignoring {from}/{device}", c.call_id);
                        return Ok(());
                    }
                    c.participants.insert(key.clone(), now);
                    c.take_privacy(&key, &s.data, conf.as_ref(), |a| self.is_group_admin(&gid, a));
                    c.take_recording(&key, &s.data);
                    // Asks the conference's organiser: one request per person, not again right
                    // after a no.
                    if conf.is_none() || c.protected || !s.data.get("ask").and_then(Value::as_bool).unwrap_or(false) {
                        c.asks.remove(&key);
                    } else if !c.asks.contains(&key)
                        && !c.declined_asks.get(from).is_some_and(|at| now - at < ASK_AGAIN_MS)
                        && self.call_burst_ok("ask", &format!("{from}:{device}"), ASKS_PER_WINDOW, ASK_WINDOW_MS)
                    {
                        c.asks.insert(key.clone());
                    }
                    // The same for a raised hand; one raised too often stays down.
                    if !s.data.get("hand").and_then(Value::as_bool).unwrap_or(false) {
                        c.hands.remove(&key);
                    } else if !c.hands.contains_key(&key) && self.call_burst_ok("hand", &format!("{from}:{device}"), HANDS_PER_WINDOW, HAND_WINDOW_MS) {
                        c.hands.insert(key.clone(), now);
                    }
                    if from_me {
                        // Joined on another of our devices: stop ringing here, and the call
                        // was answered (not missed) on every device of ours.
                        c.ringing = false;
                        c.joined_elsewhere = true;
                    } else if ring && !c.joined && !c.declined && age <= RING_MAX_AGE_MS && self.call_rings_in(&conv_id) {
                        c.ringing = true;
                        c.ring_at = now;
                    }
                    if c.sfu.is_some() {
                        match tag {
                            Some(t) => {
                                // Its key came first: it counts now.
                                if let Some((k, seq)) = c.take_tag(&key, t.clone()) {
                                    early_key = Some(GroupCallKeyEvent {
                                        conversation_id: conv_id.clone(),
                                        call_id: s.call_id.clone(),
                                        account_id: from.to_string(),
                                        device_id: device,
                                        tag: t,
                                        key: b64(&k.material),
                                        index: k.index,
                                        me: false,
                                        switch_in_ms: 0,
                                        seq,
                                    });
                                }
                                // Which room it is in: a later one than ours means someone was
                                // removed and the certificate has not reached us. We ask for it.
                                let n = sfu_presence.map_or(0, |(_, n)| n);
                                c.room_seen = c.room_seen.max(n);
                                ask_for_room = c.joined && n > c.room_n();
                            }
                            None => {
                                c.tags.remove(&key);
                                c.peer_keys.remove(&key);
                                newly_outdated = c.outdated.insert(key.clone());
                            }
                        }
                    }
                    // The reply to a newcomer is for its device alone: it carries what the
                    // group must not see (the room certificate).
                    (new, c.joined, c.reply_presence(&(me.clone(), my_dev), i_am_admin), c.sfu.is_some())
                };
                if let Some(old) = replaced {
                    // We were in the call that lost: leave it; the UI moves to the winner.
                    self.enqueue(&Job::Group { group_id: gid.clone(), content: group_signal(&gid, &old, "group_leave", Value::Null, None) })?;
                }
                if let Some(ev) = early_key.filter(|_| joined) {
                    self.emit("group_call_key", &ev);
                }
                // What a presence sent to us alone may also say: who was removed (an admin's
                // word), and the room certificate (anyone's: an admin signed it).
                if targeted && env_group.is_none() {
                    if self.is_group_admin(&gid, from) {
                        if let Some(list) = s.data.get("removed").and_then(call_checks::removed_list) {
                            self.take_removed_list(&gid, &conv_id, &s.call_id, from, device, &list)?;
                        }
                    }
                    if let Some(room) = s.data.get("room") {
                        self.accept_room_cert(&gid, &conv_id, &s.call_id, from, room).await?;
                    }
                }
                if ask_for_room {
                    self.ask_for_key(&gid, &s.call_id, &key);
                }
                if joined && sfu {
                    self.refresh_media_keys(&gid);
                    if newly_outdated {
                        // An app from before large calls: it cannot connect to anyone here.
                        let hangup = group_signal(&gid, &s.call_id, "group_hangup", json!({ "reason": "update" }), Some(device));
                        let (inner, to) = (self.clone(), from.to_string());
                        crate::platform::rt::spawn_local(async move {
                            if let Err(e) = inner.send_to_account(&to, &hangup, false).await {
                                log::warn!("group call update notice to {to}: {e}");
                            }
                        });
                    }
                }
                if new_participant && joined && !targeted {
                    // Tell the newcomer we are here (it may have missed our join).
                    let reply = group_signal(&gid, &s.call_id, "group_join", presence, Some(device));
                    let (inner, to) = (self.clone(), from.to_string());
                    crate::platform::rt::spawn_local(async move {
                        if let Err(e) = inner.send_to_account(&to, &reply, false).await {
                            log::warn!("group call presence to {to}: {e}");
                        }
                    });
                }
                self.emit_group_call(&gid);
            }
            "group_leave" => {
                if age > SIGNAL_MAX_AGE_MS {
                    return Ok(());
                }
                let removed = {
                    let mut calls = self.group_calls.borrow_mut();
                    calls.get_mut(&gid).filter(|c| c.call_id == s.call_id).is_some_and(|c| {
                        c.retain_devices(|k| *k != key);
                        c.tags.remove(&key);
                        c.outdated.remove(&key);
                        c.peer_keys.remove(&key);
                        c.participants.remove(&key).is_some()
                    })
                };
                if removed {
                    // Our key changes: the device that left must not decrypt what follows.
                    self.refresh_media_keys(&gid);
                    self.emit_group_call(&gid);
                    self.end_group_call_if_empty(&gid);
                }
            }
            "group_decline" => {
                if !from_me || age > SIGNAL_MAX_AGE_MS {
                    return Ok(());
                }
                let changed = {
                    let mut calls = self.group_calls.borrow_mut();
                    match calls.get_mut(&gid).filter(|c| c.call_id == s.call_id) {
                        Some(c) => {
                            c.declined = true;
                            c.refused = true;
                            std::mem::replace(&mut c.ringing, false)
                        }
                        None => false,
                    }
                };
                if changed {
                    self.emit_group_call(&gid);
                }
            }
            "group_react" => {
                if age > REACTION_MAX_AGE_MS {
                    return Ok(());
                }
                let Some(data) = call_checks::clean_reaction(&s.data) else { return Ok(()) };
                let in_call = self.group_calls.borrow().get(&gid).is_some_and(|c| {
                    c.joined && c.call_id == s.call_id && c.participants.contains_key(&key) && !c.removed.contains(from)
                });
                if !in_call || !self.call_burst_ok("react", &format!("{from}:{device}"), REACTIONS_PER_WINDOW, REACTION_WINDOW_MS) {
                    return Ok(());
                }
                self.emit_call_signal(&gid, conv_id, s.call_id, from, device, "react", data);
            }
            "group_protect" => {
                if age > SIGNAL_MAX_AGE_MS {
                    return Ok(());
                }
                if s.data.get("declined").and_then(Value::as_bool) == Some(true) {
                    let (conf, admin) = (self.conference_meta(&gid), self.is_group_admin(&gid, from));
                    let presence = {
                        let mut calls = self.group_calls.borrow_mut();
                        let Some(c) = calls.get_mut(&gid).filter(|c| c.joined && c.asking && c.call_id == s.call_id && c.participants.contains_key(&key)) else {
                            return Ok(());
                        };
                        if s.target_device != Some(my_dev) || conf.is_none() || !c.decides(conf.as_ref(), from, admin) {
                            return Ok(());
                        }
                        c.asking = false;
                        c.declined_us = Some(now_ms());
                        c.presence(&(me.clone(), my_dev))
                    };
                    // The request goes away for whoever else decides too.
                    self.enqueue(&Job::Group { group_id: gid.clone(), content: group_signal(&gid, &s.call_id, "group_join", presence, None) })?;
                    self.emit_group_call(&gid);
                    self.emit_call_signal(&gid, conv_id, s.call_id, from, device, "protect", json!({ "declined": true }));
                    return Ok(());
                }
                // Asking travels in the presence; else this only tells of a capture.
                let Some(data) = call_privacy::clean_protect(&s.data).filter(|d| d.get("captured").is_some()) else { return Ok(()) };
                let counts = self.group_calls.borrow().get(&gid).is_some_and(|c| {
                    c.joined && c.protected && c.call_id == s.call_id && c.participants.contains_key(&key) && !c.removed.contains(from)
                });
                if !counts || !self.call_burst_ok("captured", &format!("{from}:{device}"), CAPTURES_PER_WINDOW, CAPTURE_WINDOW_MS) {
                    return Ok(());
                }
                self.emit_call_signal(&gid, conv_id, s.call_id, from, device, "protect", data);
            }
            "group_remove" => {
                if age > SIGNAL_MAX_AGE_MS {
                    return Ok(());
                }
                let Some(target) = s.data.get("account_id").and_then(Value::as_str).filter(|a| crate::util::is_id(a)).map(str::to_string) else {
                    return Ok(());
                };
                // Only a group admin, by our own list (never by what the signal says), from
                // inside the call, about someone else.
                if target == from || !self.is_group_admin(&gid, from) {
                    log::warn!("dropping call removal from {from}: not an admin of {gid}");
                    return Ok(());
                }
                let (removed, joined, devices) = {
                    let mut calls = self.group_calls.borrow_mut();
                    match calls.get_mut(&gid).filter(|c| c.call_id == s.call_id && c.participants.contains_key(&key)) {
                        Some(c) => {
                            let devices = c.devices_of(&target);
                            (c.remove_account(&target, &me), c.joined, devices)
                        }
                        None => return Ok(()),
                    }
                };
                if !removed {
                    return Ok(());
                }
                if joined && target != me {
                    // Our connections to its devices close here; an older app is told so.
                    self.hang_up_on_removed(&gid, &s.call_id, &target, &devices)?;
                }
                if joined {
                    self.emit_call_signal(&gid, conv_id, s.call_id.clone(), from, device, "remove", json!({ "account_id": target }));
                }
                if target == me {
                    // Our devices leave the call (the UI says who removed us).
                    self.leave_group_call(&gid, true)?;
                } else {
                    // A large call: the removed devices must not decrypt anything after this.
                    self.refresh_media_keys(&gid);
                }
                self.emit_group_call(&gid);
                self.end_group_call_if_empty(&gid);
            }
            "group_key" => {
                // Pairwise only: a key in a group envelope would reach every member's device.
                if s.target_device != Some(my_dev) || env_group.is_some() || age > SIGNAL_MAX_AGE_MS {
                    return Ok(());
                }
                let Some((material, index, tag)) = call_checks::sfu_key_signal(&s.data) else { return Ok(()) };
                let event = {
                    let mut calls = self.group_calls.borrow_mut();
                    let Some(c) = calls.get_mut(&gid).filter(|c| c.joined && c.sfu.is_some() && c.call_id == s.call_id) else { return Ok(()) };
                    // Only from someone in the call, for the tag it announced (its streams). A key
                    // that comes before the presence with that tag waits for it (a minute at
                    // most); never from a removed account.
                    let Some(seq) = c.take_key(&key, SenderKey { material, index }, tag.clone(), now_ms()) else { return Ok(()) };
                    GroupCallKeyEvent {
                        conversation_id: conv_id,
                        call_id: s.call_id,
                        account_id: from.to_string(),
                        device_id: device,
                        tag,
                        key: b64(&material),
                        index,
                        me: false,
                        switch_in_ms: 0,
                        seq,
                    }
                };
                self.emit("group_call_key", &event);
            }
            "group_key_request" => {
                if s.target_device != Some(my_dev) || env_group.is_some() || age > SIGNAL_MAX_AGE_MS {
                    return Ok(());
                }
                self.answer_key_request(&gid, &s.call_id, &key);
            }
            "group_room" => {
                if s.target_device != Some(my_dev) || env_group.is_some() || age > SIGNAL_MAX_AGE_MS {
                    return Ok(());
                }
                self.accept_room_cert(&gid, &conv_id, &s.call_id, from, &s.data).await?;
            }
            kind => {
                let Some(pair_kind) = kind.strip_prefix("group_").filter(|k| PAIR_KINDS.contains(k)) else { return Ok(()) };
                if s.target_device != Some(my_dev) || age > SIGNAL_MAX_AGE_MS {
                    return Ok(());
                }
                let from_admin = self.is_group_admin(&gid, from);
                // Glare rule: offers only from the smaller device, answers from the larger.
                let ours = (me.as_str(), my_dev);
                let theirs = (from, device);
                match pair_kind {
                    "offer" if !is_offerer(theirs, ours) => {
                        log::warn!("dropping group call offer from {from}/{device}: we make that offer");
                        return Ok(());
                    }
                    "answer" if !is_offerer(ours, theirs) => return Ok(()),
                    "offer" | "answer" if !call_checks::valid_sdp_signal(&s.data) => return Ok(()),
                    "ice" => match call_checks::clean_ice_signal(&s.data) {
                        Some(d) => s.data = d,
                        None => return Ok(()),
                    },
                    "mute" => {
                        if !self.call_burst_ok("mute", &format!("{from}:{device}"), MUTES_PER_WINDOW, MUTE_WINDOW_MS) {
                            return Ok(());
                        }
                        s.data = json!({});
                    }
                    _ => {}
                }
                {
                    let mut calls = self.group_calls.borrow_mut();
                    let Some(c) = calls.get_mut(&gid).filter(|c| c.joined && c.call_id == s.call_id) else { return Ok(()) };
                    if c.removed.contains(from) {
                        return Ok(());
                    }
                    // In a large call only a group admin (by our own list) mutes others.
                    if c.sfu.is_some() && pair_kind == "mute" && !from_admin {
                        log::warn!("dropping request to mute from {from}: not an admin of {gid}");
                        return Ok(());
                    }
                    // A large call has no peer-to-peer connections (an older app may still offer).
                    if c.sfu.is_some() && matches!(pair_kind, "offer" | "answer" | "ice") {
                        return Ok(());
                    }
                    if !c.participants.contains_key(&key) {
                        // Its join may still be on the way: an offer or answer counts it in
                        // if there is room; anything else from outside the call is dropped.
                        if !matches!(pair_kind, "offer" | "answer") || c.participants.len() >= c.limit() {
                            return Ok(());
                        }
                        c.participants.insert(key.clone(), now_ms());
                    }
                }
                self.emit_call_signal(&gid, conv_id, s.call_id, from, device, pair_kind, s.data);
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_call_signal(&self, gid: &str, conv_id: String, call_id: String, from: &str, device: u32, kind: &str, data: Value) {
        self.emit(
            "group_call_signal",
            &GroupCallSignalEvent {
                group_id: gid.to_string(),
                conversation_id: conv_id,
                call_id,
                account_id: from.to_string(),
                device_id: device,
                kind: kind.to_string(),
                data,
                relay: self.calls_relay_only() || self.relays_stranger(from),
            },
        );
    }

    /// Large calls: after the participants changed, ratchets or replaces our media key as
    /// engine/sfu_keys.rs says and gives it to whoever needs it (pairwise); the UI is told.
    fn refresh_media_keys(self: &Rc<Self>, gid: &str) {
        self.refresh_media_keys_with(gid, false)
    }

    /// `always`: tell the UI our key even when nothing changed (when we enter the call).
    fn refresh_media_keys_with(self: &Rc<Self>, gid: &str, always: bool) {
        let Ok(me) = self.me_device() else { return };
        let now = now_ms();
        let mut ratchet_in: Option<i64> = None;
        let mut switch_timer = false;
        let mut ui: Option<GroupCallKeyEvent> = None;
        let mut hold_for: Option<i64> = None;
        let (call_id, to, rotation) = {
            let mut calls = self.group_calls.borrow_mut();
            let Some(c) = calls.get_mut(gid).filter(|c| c.joined && c.sfu.is_some()) else { return };
            // Not before we know the call's room, and with it who was removed.
            if !c.sfu_ready(now) {
                return;
            }
            // Just entered: the app gets our key, the others a moment later (`KEY_SETTLE_MS`).
            let held = now < c.keys_hold_until;
            if held && !std::mem::replace(&mut c.keys_hold_timer, true) {
                hold_for = Some(c.keys_hold_until - now);
            }
            let present = if held { BTreeSet::new() } else { c.sfu_peers(&me) };
            let Some(keys) = c.keys.as_mut() else { return };
            let action = keys.plan(&present, now);
            if let KeyAction::Later(ms) = action {
                // Joins close together share one ratchet step: one timer for all of them.
                if !std::mem::replace(&mut c.ratchet_timer, true) {
                    ratchet_in = Some(ms);
                }
            }
            let before = keys.key.clone();
            let rotate = matches!(action, KeyAction::Rotate(_));
            let to = keys.apply(&action, now);
            let (key, rotation) = (keys.key.clone(), keys.rotation);
            if rotate && !to.is_empty() && c.my_key_ui.is_some() {
                // A fresh key: we go on with the old one until the others were sent the new
                // one, for a bounded time. A wait that is already on keeps its end.
                if c.switch_by.is_none() {
                    c.switch_by = Some(now + sfu_keys::SWITCH_MAX_WAIT_MS);
                    switch_timer = true;
                }
            } else if rotate || ((key != before || always) && c.switch_by.is_none()) {
                // Nobody to wait for (or a ratchet step, which the others follow by themselves).
                c.switch_by = None;
                let seq = c.next_seq();
                c.my_key_ui = Some((key.clone(), seq));
                ui = Some(GroupCallKeyEvent {
                    conversation_id: c.conversation_id.clone(),
                    call_id: c.call_id.clone(),
                    account_id: me.0.clone(),
                    device_id: me.1,
                    tag: c.my_tag.clone().unwrap_or_default(),
                    key: b64(&key.material),
                    index: key.index,
                    me: true,
                    switch_in_ms: 0,
                    seq,
                });
            }
            (c.call_id.clone(), to, rotation)
        };
        if let Some(ev) = ui {
            self.emit("group_call_key", &ev);
        }
        for device in to {
            self.send_media_key(gid, &call_id, device, rotation);
        }
        if let Some(ms) = hold_for {
            let (inner, gid) = (self.clone(), gid.to_string());
            crate::platform::rt::spawn_local(async move {
                crate::platform::rt::sleep(Duration::from_millis(ms.max(1) as u64 + 20)).await;
                inner.refresh_media_keys(&gid);
            });
        }
        if let Some(ms) = ratchet_in {
            let (inner, gid) = (self.clone(), gid.to_string());
            crate::platform::rt::spawn_local(async move {
                crate::platform::rt::sleep(Duration::from_millis(ms.max(1) as u64)).await;
                if let Some(c) = inner.group_calls.borrow_mut().get_mut(&gid) {
                    c.ratchet_timer = false;
                }
                inner.refresh_media_keys(&gid);
            });
        }
        if switch_timer {
            let (inner, gid, call_id) = (self.clone(), gid.to_string(), call_id.clone());
            crate::platform::rt::spawn_local(async move {
                crate::platform::rt::sleep(Duration::from_millis(sfu_keys::SWITCH_MAX_WAIT_MS as u64)).await;
                inner.finish_key_switch(&gid, &call_id, true);
            });
        }
    }

    /// Tells the UI to encrypt with our fresh key: once its messages to the others went out
    /// (`timer` false; the UI waits `SWITCH_GRACE_MS` more), or when the time to wait for that
    /// is over (`timer`).
    fn finish_key_switch(&self, gid: &str, call_id: &str, timer: bool) {
        let Ok(me) = self.me_device() else { return };
        let now = now_ms();
        let ev = {
            let mut calls = self.group_calls.borrow_mut();
            let Some(c) = calls.get_mut(gid).filter(|c| c.joined && c.call_id == call_id) else { return };
            let (Some(by), Some(keys)) = (c.switch_by, c.keys.as_ref()) else { return };
            // The timer of a wait that ended early says nothing about a later one.
            let due = if timer { now >= by - 200 } else { keys.all_delivered() };
            if !due {
                return;
            }
            let key = keys.key.clone();
            c.switch_by = None;
            let seq = c.next_seq();
            c.my_key_ui = Some((key.clone(), seq));
            GroupCallKeyEvent {
                conversation_id: c.conversation_id.clone(),
                call_id: c.call_id.clone(),
                account_id: me.0.clone(),
                device_id: me.1,
                tag: c.my_tag.clone().unwrap_or_default(),
                key: b64(&key.material),
                index: key.index,
                me: true,
                switch_in_ms: if timer { 0 } else { sfu_keys::SWITCH_GRACE_MS },
                seq,
            }
        };
        self.emit("group_call_key", &ev);
    }

    /// Sends one pairwise signal of a large call (a key, a room certificate).
    async fn send_call_secret(&self, account: &str, content: &Content) -> Result<()> {
        #[cfg(feature = "insecure-test-hooks")]
        if test_hooks::fail_next_send() {
            return Err(CoreError::new(ErrorCode::Network, "test: the send failed"));
        }
        self.send_to_account(account, content, false).await
    }

    /// Gives `to` our media key of `rotation`: sent again (with growing pauses) until it went
    /// out, for as long as that key is ours and the device is in the call. Only then does the
    /// device count as having it.
    fn send_media_key(self: &Rc<Self>, gid: &str, call_id: &str, to: (String, u32), rotation: u64) {
        let (inner, gid, call_id) = (self.clone(), gid.to_string(), call_id.to_string());
        crate::platform::rt::spawn_local(async move {
            let mut attempt = 0u32;
            loop {
                // The key as it is now: it may have been ratcheted since the last try.
                let content = {
                    let calls = inner.group_calls.borrow();
                    let Some(c) = calls.get(&gid).filter(|c| c.joined && c.call_id == call_id) else { return };
                    let (Some(k), Some(tag)) = (c.keys.as_ref(), c.my_tag.as_ref()) else { return };
                    if k.rotation != rotation || !k.given.contains(&to) || !c.participants.contains_key(&to) || c.removed.contains(&to.0) {
                        return;
                    }
                    group_signal(&gid, &call_id, "group_key", json!({ "k": b64(&k.key.material), "i": k.key.index, "t": tag }), Some(to.1))
                };
                match inner.send_call_secret(&to.0, &content).await {
                    Ok(()) => {
                        let sent = inner.group_calls.borrow_mut().get_mut(&gid).filter(|c| c.call_id == call_id).and_then(|c| c.keys.as_mut()).is_some_and(|k| k.sent(rotation, &to));
                        if sent {
                            inner.finish_key_switch(&gid, &call_id, false);
                        }
                        return;
                    }
                    Err(e) => {
                        log::warn!("group call key to {}: {e} (attempt {})", to.0, attempt + 1);
                        crate::platform::rt::sleep(Duration::from_millis(sfu_keys::retry_delay_ms(attempt))).await;
                        attempt += 1;
                    }
                }
            }
        });
    }

    /// Asks a participant of the large call we are in for its key again (`group_key_request`;
    /// it also sends the room certificate it has). At most one request per sender in
    /// [`KEY_REQUEST_EVERY_MS`] goes out; more are dropped here.
    fn ask_for_key(self: &Rc<Self>, gid: &str, call_id: &str, to: &(String, u32)) {
        if !self.call_burst_ok("out:keyreq", &format!("{gid}:{}:{}", to.0, to.1), 1, KEY_REQUEST_EVERY_MS) {
            return;
        }
        let content = group_signal(gid, call_id, "group_key_request", json!({}), Some(to.1));
        let (inner, account) = (self.clone(), to.0.clone());
        crate::platform::rt::spawn_local(async move {
            if let Err(e) = inner.send_to_account(&account, &content, false).await {
                log::warn!("group call key request to {account}: {e}");
            }
        });
    }

    /// The app could not decrypt a participant's frames, beyond the ratchet window: ask that
    /// device for its key again.
    pub fn group_call_key_request(self: &Rc<Self>, req: GroupCallKeyRequest) -> Result<()> {
        let gid = self.call_group(&req.conversation_id)?;
        let to = (req.account_id, req.device_id);
        if to == self.me_device()? {
            return Err(CoreError::invalid("cannot ask ourselves"));
        }
        let call_id = {
            let calls = self.group_calls.borrow();
            let c = calls.get(&gid).filter(|c| c.joined && c.sfu.is_some()).ok_or_else(|| CoreError::not_found("not in a large call"))?;
            if c.removed.contains(&to.0) || !c.participants.contains_key(&to) || !c.tags.contains_key(&to) {
                return Err(CoreError::not_found("not in this call"));
            }
            c.call_id.clone()
        };
        if !self.is_attested_member(&gid, &to.0) {
            return Err(CoreError::new(ErrorCode::Forbidden, "not a member of this group"));
        }
        self.ask_for_key(&gid, &call_id, &to);
        Ok(())
    }

    /// A participant asks for our key again. Only one that is in the call with a tag, is not
    /// removed and was given this key before gets it (a newcomer still waiting for the next
    /// ratchet step must not get the key from before it joined); a few per requester.
    fn answer_key_request(self: &Rc<Self>, gid: &str, call_id: &str, from: &(String, u32)) {
        let now = now_ms();
        let (key_msg, room_msg, rotation) = {
            let calls = self.group_calls.borrow();
            let Some(c) = calls.get(gid).filter(|c| c.joined && c.sfu.is_some() && c.call_id == call_id && c.sfu_ready(now)) else { return };
            if c.removed.contains(&from.0) || !c.participants.contains_key(from) || !c.tags.contains_key(from) {
                log::warn!("dropping key request from {}/{}: not in the call", from.0, from.1);
                return;
            }
            let (Some(k), Some(tag)) = (c.keys.as_ref(), c.my_tag.as_ref()) else { return };
            if !k.given.contains(from) {
                return;
            }
            (
                group_signal(gid, call_id, "group_key", json!({ "k": b64(&k.key.material), "i": k.key.index, "t": tag }), Some(from.1)),
                c.room.as_ref().map(|r| group_signal(gid, call_id, "group_room", call_checks::room_cert_json(r), Some(from.1))),
                k.rotation,
            )
        };
        if !self.call_burst_ok("keyreq", &format!("{}:{}", from.0, from.1), KEY_REQUESTS_PER_WINDOW, KEY_REQUEST_WINDOW_MS) {
            return;
        }
        let (inner, gid, call_id, from) = (self.clone(), gid.to_string(), call_id.to_string(), from.clone());
        crate::platform::rt::spawn_local(async move {
            if let Some(room) = room_msg {
                if let Err(e) = inner.send_call_secret(&from.0, &room).await {
                    log::warn!("group call room to {}: {e}", from.0);
                }
            }
            match inner.send_call_secret(&from.0, &key_msg).await {
                Ok(()) => {
                    let sent = inner.group_calls.borrow_mut().get_mut(&gid).filter(|c| c.call_id == call_id).and_then(|c| c.keys.as_mut()).is_some_and(|k| k.sent(rotation, &from));
                    if sent {
                        inner.finish_key_switch(&gid, &call_id, false);
                    }
                }
                Err(e) => log::warn!("group call key to {}: {e}", from.0),
            }
        });
    }

    /// We entered a large call while waiting for its room's certificate: once it is here (or
    /// the wait is over), the app may connect and our key goes out.
    fn room_settled(self: &Rc<Self>, gid: &str) {
        let now = now_ms();
        let go = {
            let mut calls = self.group_calls.borrow_mut();
            match calls.get_mut(gid).filter(|c| c.joined && c.room_waiting) {
                Some(c) if c.sfu_ready(now) => {
                    c.room_waiting = false;
                    true
                }
                _ => false,
            }
        };
        if go {
            self.refresh_media_keys_with(gid, true);
            self.emit_group_call(gid);
        }
    }

    /// An admin's list of the accounts taken out of the call, from its presence reply to us
    /// (the caller checked that the sender is an admin by our own list).
    fn take_removed_list(self: &Rc<Self>, gid: &str, conv_id: &str, call_id: &str, from: &str, device: u32, list: &[String]) -> Result<()> {
        let (me, _) = self.me_device()?;
        let (newly, joined) = {
            let mut calls = self.group_calls.borrow_mut();
            let Some(c) = calls.get_mut(gid).filter(|c| c.call_id == call_id) else { return Ok(()) };
            let newly: Vec<String> = list.iter().filter(|a| a.as_str() != from && c.remove_account(a, &me)).cloned().collect();
            (newly, c.joined)
        };
        self.after_removals(gid, conv_id, call_id, from, device, &newly, joined)
    }

    /// What follows when accounts were taken out of the call by `from`'s word: the UI is told,
    /// we leave when it is us, else our key changes; the call ends when nobody is left.
    #[allow(clippy::too_many_arguments)]
    fn after_removals(self: &Rc<Self>, gid: &str, conv_id: &str, call_id: &str, from: &str, device: u32, newly: &[String], joined: bool) -> Result<()> {
        if newly.is_empty() {
            return Ok(());
        }
        let (me, _) = self.me_device()?;
        if joined {
            for target in newly {
                self.emit_call_signal(gid, conv_id.to_string(), call_id.to_string(), from, device, "remove", json!({ "account_id": target }));
            }
        }
        if newly.contains(&me) {
            self.leave_group_call(gid, true)?;
        } else {
            self.refresh_media_keys(gid);
        }
        self.emit_group_call(gid);
        self.end_group_call_if_empty(gid);
        Ok(())
    }

    /// The identity key of an account (pinned when we first got its keys; fetched, and checked
    /// against the key transparency log, when we never did).
    async fn account_identity(&self, account: &str) -> Option<libsignal_protocol::IdentityKey> {
        use libsignal_protocol::{DeviceId, IdentityKeyStore, ProtocolAddress};
        let address = ProtocolAddress::new(account.to_string(), DeviceId::new(1).ok()?);
        if let Ok(Some(k)) = self.signal_store().ok()?.get_identity(&address).await {
            return Some(k);
        }
        if let Err(e) = self.fetch_sessions(account, None).await {
            log::warn!("identity of {account}: {e}");
            return None;
        }
        self.signal_store().ok()?.get_identity(&address).await.ok().flatten()
    }

    /// We, a group admin, took someone out of the large call: a new room for everyone left,
    /// signed, with the list of everyone removed so far. Given to each participant pairwise.
    fn issue_room_cert(self: &Rc<Self>, gid: &str) -> Result<()> {
        let me = self.me_device()?;
        let identity = self.session()?.keys.identity;
        let (call_id, conv_id, n, to) = {
            let mut calls = self.group_calls.borrow_mut();
            let Some(c) = calls.get_mut(gid).filter(|c| c.joined && c.sfu.is_some() && !c.removed.is_empty()) else { return Ok(()) };
            let n = c.room_n().max(c.room_seen) + 1;
            if n > call_checks::MAX_ROOM_NUMBER {
                return Err(CoreError::invalid("too many removals in this call"));
            }
            let secret: [u8; 32] = rand::random();
            let removed = c.removed_list();
            let msg = RoomCert::signed_bytes(&c.call_id, gid, n, &secret, &removed);
            let sig = identity.private_key().calculate_signature(&msg, &mut rand::rng())?.to_vec();
            c.room = Some(RoomCert { n, secret, removed, by: me.0.clone(), sig });
            c.room_seen = n;
            c.room_waiting = false;
            (c.call_id.clone(), c.conversation_id.clone(), n, c.sfu_peers(&me))
        };
        self.emit("group_call_room", &GroupCallRoomEvent { conversation_id: conv_id, call_id: call_id.clone(), epoch: n });
        for device in to {
            self.send_room_cert(gid, &call_id, device, n);
        }
        Ok(())
    }

    /// Gives `to` the room certificate number `n`: sent again until it went out, for as long as
    /// that is the call's room and the device is in the call.
    fn send_room_cert(self: &Rc<Self>, gid: &str, call_id: &str, to: (String, u32), n: u32) {
        let (inner, gid, call_id) = (self.clone(), gid.to_string(), call_id.to_string());
        crate::platform::rt::spawn_local(async move {
            let mut attempt = 0u32;
            loop {
                let content = {
                    let calls = inner.group_calls.borrow();
                    let Some(c) = calls.get(&gid).filter(|c| c.joined && c.call_id == call_id) else { return };
                    let Some(room) = c.room.as_ref().filter(|r| r.n == n) else { return };
                    if !c.participants.contains_key(&to) || c.removed.contains(&to.0) {
                        return;
                    }
                    group_signal(&gid, &call_id, "group_room", call_checks::room_cert_json(room), Some(to.1))
                };
                match inner.send_call_secret(&to.0, &content).await {
                    Ok(()) => return,
                    Err(e) => {
                        log::warn!("group call room to {}: {e} (attempt {})", to.0, attempt + 1);
                        crate::platform::rt::sleep(Duration::from_millis(sfu_keys::retry_delay_ms(attempt))).await;
                        attempt += 1;
                    }
                }
            }
        });
    }

    /// A room certificate reached us (pairwise) from the member `from`. It counts when an admin
    /// of our own attested list signed it for this call; who passed it on does not matter, as
    /// long as it is not an account we know was removed. Its list of removed accounts is taken
    /// over (also when it names us: we leave), and its room when it is newer than ours.
    async fn accept_room_cert(self: &Rc<Self>, gid: &str, conv_id: &str, call_id: &str, from: &str, v: &Value) -> Result<()> {
        let Some(cert) = call_checks::room_cert(v) else { return Ok(()) };
        let me = self.me_device()?;
        let wanted = self
            .group_calls
            .borrow()
            .get(gid)
            .is_some_and(|c| c.call_id == call_id && c.sfu.is_some() && !c.removed.contains(from) && c.room.as_ref() != Some(&cert));
        if !wanted {
            return Ok(());
        }
        if !self.is_group_admin(gid, &cert.by) {
            log::warn!("dropping call room from {from}: {} is not an admin of {gid}", cert.by);
            return Ok(());
        }
        let msg = RoomCert::signed_bytes(call_id, gid, cert.n, &cert.secret, &cert.removed);
        let signed = match self.account_identity(&cert.by).await {
            Some(identity) => identity.public_key().verify_signature(&msg, &cert.sig),
            None => false,
        };
        if !signed {
            log::warn!("dropping call room from {from}: the signature of {} does not verify", cert.by);
            return Ok(());
        }
        let i_am_admin = self.is_group_admin(gid, &me.0);
        let (newly, joined, moved, reissue) = {
            let mut calls = self.group_calls.borrow_mut();
            let Some(c) = calls.get_mut(gid).filter(|c| c.call_id == call_id && c.sfu.is_some()) else { return Ok(()) };
            let newly: Vec<String> = cert.removed.iter().filter(|a| c.remove_account(a, &me.0)).cloned().collect();
            let moved = cert.newer_than(c.room.as_ref());
            if moved {
                c.room_seen = c.room_seen.max(cert.n);
                c.room = Some(cert.clone());
            }
            // We removed someone this room's admin did not know of: that account knows this
            // room. Another one, for the accounts of both lists.
            let covered = c.room.as_ref().is_some_and(|r| c.removed.iter().all(|a| r.removed.contains(a)));
            let reissue = i_am_admin && c.joined && !covered && !c.removed.contains(&me.0);
            (newly, c.joined, moved.then_some(cert.n), reissue)
        };
        if let Some(epoch) = moved.filter(|_| joined && !newly.contains(&me.0)) {
            self.emit("group_call_room", &GroupCallRoomEvent { conversation_id: conv_id.to_string(), call_id: call_id.to_string(), epoch });
        }
        if newly.is_empty() {
            if moved.is_some() {
                self.emit_group_call(gid);
            }
        } else {
            self.after_removals(gid, conv_id, call_id, &cert.by, 0, &newly, joined)?;
        }
        if reissue {
            self.issue_room_cert(gid)?;
            self.emit_group_call(gid);
        }
        self.room_settled(gid);
        Ok(())
    }

    /// Where to connect for the large call we are in: the media server's address and an
    /// admission token for the call's room and our tag (the server learns only the opaque room
    /// id). A token admits one connection: this asks for a new one every time.
    pub async fn group_call_sfu(&self, conv_id: &str) -> Result<GroupCallSfuAccess> {
        let gid = self.call_group(conv_id)?;
        let now = now_ms();
        let state = self
            .group_calls
            .borrow()
            .get(&gid)
            .filter(|c| c.joined && c.sfu.is_some())
            .and_then(|c| Some((c.sfu_ready(now), c.room_id()?, c.room_n(), c.my_tag.clone()?)));
        let (ready, room, epoch, tag) = state.ok_or_else(|| CoreError::not_found("not in a large call"))?;
        if !ready {
            // `sfu_ready` in the call's state says when (a few seconds at most).
            return Err(CoreError::new(ErrorCode::Conflict, "the call's room is not known yet"));
        }
        let v: Value = self.session()?.api.post("/v1/calls/sfu", &json!({ "room": room, "tag": tag })).await?;
        let url = v.get("url").and_then(Value::as_str).unwrap_or_default().trim_end_matches('/').to_string();
        let token = v.get("token").and_then(Value::as_str).unwrap_or_default().to_string();
        if !call_checks::sfu_url_ok(&url) || token.is_empty() || token.len() > 512 {
            return Err(CoreError::invalid("the server gave no usable media server"));
        }
        Ok(GroupCallSfuAccess { url, token, tag, epoch })
    }

    /// The media server says our tag is in use in the room (409 `tag_taken`: a device that knows
    /// the room took it): a new tag and a new key, announced to the call like entering again,
    /// and a token for it. Apps that join the media server themselves call this on that error
    /// and join again with what it returns.
    pub async fn group_call_sfu_retag(self: &Rc<Self>, conv_id: &str) -> Result<GroupCallSfuAccess> {
        let gid = self.call_group(conv_id)?;
        let me = self.me_device()?;
        if !self.call_burst_ok("out:retag", &gid, 3, 60_000) {
            return Err(CoreError::new(ErrorCode::RateLimited, "too many new tags"));
        }
        let (call_id, presence) = {
            let mut calls = self.group_calls.borrow_mut();
            let c = calls.get_mut(&gid).filter(|c| c.joined).ok_or_else(|| CoreError::not_found("not in a large call"))?;
            let secret = c.sfu.ok_or_else(|| CoreError::not_found("not in a large call"))?;
            let nonce: [u8; 16] = rand::random();
            c.my_tag = Some(sfu_keys::tag_for(&secret, &me.0, me.1, &nonce));
            c.my_tag_nonce = Some(nonce);
            // The others forget our key with our old tag: a new one, for everyone.
            c.keys = Some(KeyState::new());
            c.my_key_ui = None;
            c.switch_by = None;
            (c.call_id.clone(), c.presence(&me))
        };
        self.enqueue(&Job::Group { group_id: gid.clone(), content: group_signal(&gid, &call_id, "group_join", presence, None) })?;
        self.refresh_media_keys_with(&gid, true);
        self.emit_group_call(&gid);
        self.group_call_sfu(conv_id).await
    }

    /// Joins the media server of the large call we are in with the UI's SDP offer and returns
    /// its answer (once more under a new tag when the media server says ours is taken). The core does the HTTP so that the webview needs no network access of its own
    /// (the desktop's content security policy allows none) and never sees the token.
    pub async fn group_call_sfu_join(self: &Rc<Self>, req: GroupCallSfuJoinRequest) -> Result<GroupCallSfuAnswer> {
        if req.offer.is_empty() || req.offer.len() > 48 * 1024 {
            return Err(CoreError::invalid("invalid offer"));
        }
        let mut access = self.group_call_sfu(&req.conversation_id).await?;
        for second_try in [false, true] {
            let body = json!({ "token": access.token, "tag": access.tag, "offer": { "type": "offer", "sdp": req.offer } });
            match self.session()?.api.sfu_join(&access.url, &body).await {
                Ok(v) => {
                    let answer = v.pointer("/answer/sdp").and_then(Value::as_str).unwrap_or_default().to_string();
                    if answer.is_empty() {
                        return Err(CoreError::internal("the media server gave no answer"));
                    }
                    return Ok(GroupCallSfuAnswer { answer, tag: access.tag, epoch: access.epoch });
                }
                Err((409, code)) if code == "tag_taken" && !second_try => {
                    log::warn!("media server: our tag is taken; entering under a new one");
                    access = self.group_call_sfu_retag(&req.conversation_id).await?;
                }
                Err((status, code)) => {
                    let kind = match status {
                        403 => ErrorCode::ConferenceFull,
                        409 => ErrorCode::Conflict,
                        401 => ErrorCode::Unauthorized,
                        _ => ErrorCode::Network,
                    };
                    return Err(CoreError::new(kind, format!("media server: {code}")));
                }
            }
        }
        Err(CoreError::new(ErrorCode::Conflict, "media server: tag_taken"))
    }

    /// Every media key of the large call we are in: ours (the one the UI was last told to
    /// encrypt with) and the others' (when the UI starts or reloads; afterwards
    /// `group_call_key` events follow; `seq` orders the two).
    pub fn group_call_keys(&self, conv_id: &str) -> Result<Vec<GroupCallKeyEvent>> {
        let gid = self.call_group(conv_id)?;
        let me = self.me_device()?;
        let calls = self.group_calls.borrow();
        let Some(c) = calls.get(&gid).filter(|c| c.joined && c.sfu.is_some()) else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        if let (Some((k, seq)), Some(tag)) = (&c.my_key_ui, &c.my_tag) {
            out.push(GroupCallKeyEvent {
                conversation_id: c.conversation_id.clone(),
                call_id: c.call_id.clone(),
                account_id: me.0.clone(),
                device_id: me.1,
                tag: tag.clone(),
                key: b64(&k.material),
                index: k.index,
                me: true,
                switch_in_ms: 0,
                seq: *seq,
            });
        }
        for (dev, (k, seq)) in &c.peer_keys {
            let Some(tag) = c.tags.get(dev) else { continue };
            out.push(GroupCallKeyEvent {
                conversation_id: c.conversation_id.clone(),
                call_id: c.call_id.clone(),
                account_id: dev.0.clone(),
                device_id: dev.1,
                tag: tag.clone(),
                key: b64(&k.material),
                index: k.index,
                me: false,
                switch_in_ms: 0,
                seq: *seq,
            });
        }
        Ok(out)
    }

    /// Whether a group call rings here: the group is accepted (not a pending invite), not muted
    /// (unless its calls ring while muted, engine/chat_alerts.rs), allowed by the notification
    /// profile on, and do not disturb is off.
    fn call_rings_in(&self, conv_id: &str) -> bool {
        if !self.calls_allowed() || self.call_silenced(Some(conv_id)) {
            return false;
        }
        let Ok(row) = self.conversation_row(conv_id) else { return false };
        self.conversation_accepted(&row)
    }

    /// Expires rings, silent participants and our own presence; sends our heartbeats.
    pub(super) async fn group_call_loop(self: Rc<Self>) {
        loop {
            crate::platform::rt::sleep(SWEEP_EVERY).await;
            self.sweep_group_calls().await;
        }
    }

    async fn sweep_group_calls(self: &Rc<Self>) {
        let Ok(me) = self.me_device() else { return };
        let now = now_ms();
        let gids: Vec<String> = self.group_calls.borrow().keys().cloned().collect();
        for gid in gids {
            if self.group_left(&gid) {
                // We are out of the group: the call is over for us.
                if let Some(c) = self.group_calls.borrow_mut().get_mut(&gid) {
                    c.joined = false;
                    c.participants.clear();
                    c.retain_devices(|_| false);
                }
                self.end_group_call_if_empty(&gid);
                continue;
            }
            let attested = self.attested(&gid);
            let mut leave = false;
            let mut not_agreed: Option<(String, String)> = None;
            let mut heartbeat: Option<(String, Value)> = None;
            let changed = {
                let mut calls = self.group_calls.borrow_mut();
                let Some(c) = calls.get_mut(&gid) else { continue };
                let before = c.participants.len();
                c.participants.retain(|(a, d), seen| {
                    if (a.as_str(), *d) == (me.0.as_str(), me.1) {
                        return true;
                    }
                    // Removed from the group meanwhile, or silent too long.
                    let member = *a == me.0 || attested.as_ref().is_none_or(|x| x.is_member(a));
                    member && now - *seen <= PRESENCE_TIMEOUT_MS
                });
                let mut changed = c.participants.len() != before;
                let present: BTreeSet<(String, u32)> = c.participants.keys().cloned().collect();
                c.retain_devices(|k| present.contains(k));
                let present = &c.participants;
                c.tags.retain(|k, _| present.contains_key(k));
                c.outdated.retain(|k| present.contains_key(k));
                c.peer_keys.retain(|k, _| present.contains_key(k));
                c.pending_keys.retain(|_, (_, _, at)| now - *at < PRESENCE_TIMEOUT_MS);
                if c.ringing && now - c.ring_at > RING_TIMEOUT_MS {
                    c.ringing = false;
                    changed = true;
                }
                if c.joined && now - c.ui_seen > UI_TIMEOUT_MS {
                    leave = true;
                } else if c.joined && c.consent_until.is_some_and(|t| now >= t) {
                    not_agreed = Some((c.conversation_id.clone(), c.call_id.clone()));
                } else if c.joined && now - c.heartbeat_at >= HEARTBEAT_MS {
                    c.heartbeat_at = now;
                    heartbeat = Some((c.call_id.clone(), c.presence(&me)));
                }
                changed
            };
            if let Some((conv_id, call_id)) = not_agreed {
                // Recorded, and the user did not agree: out of the call.
                self.emit_call_signal(&gid, conv_id, call_id, &me.0, me.1, "consent", json!({ "left": true }));
                if let Err(e) = self.leave_group_call(&gid, true) {
                    log::warn!("group call leave: {e}");
                }
                continue;
            }
            if leave {
                log::warn!("leaving group call in {gid}: the UI stopped confirming it");
                if let Err(e) = self.leave_group_call(&gid, true) {
                    log::warn!("group call leave: {e}");
                }
                continue;
            }
            if changed {
                // Someone dropped out (or was removed from the group): a new key in a large call.
                self.refresh_media_keys(&gid);
                self.emit_group_call(&gid);
                self.end_group_call_if_empty(&gid);
            }
            if let Some((call_id, data)) = heartbeat {
                let content = group_signal(&gid, &call_id, "group_join", data, None);
                if let Err(e) = self.send_to_group(&gid, &content, true).await {
                    log::debug!("group call heartbeat: {e}");
                }
            }
        }
    }
}

#[cfg(feature = "insecure-test-hooks")]
mod test_hooks {
    use std::cell::Cell;

    thread_local! {
        /// How many of the next key or room messages of this engine (one thread each) fail.
        pub static FAIL_SENDS: Cell<u32> = const { Cell::new(0) };
        /// Key and room messages this engine tried to send.
        pub static SENDS: Cell<u32> = const { Cell::new(0) };
    }

    pub fn fail_next_send() -> bool {
        SENDS.with(|n| n.set(n.get() + 1));
        FAIL_SENDS.with(|f| {
            let left = f.get();
            f.set(left.saturating_sub(1));
            left > 0
        })
    }
}

#[cfg(feature = "insecure-test-hooks")]
impl Inner {
    /// TEST ONLY: the next `n` key or room messages of a large call fail as if the network did.
    pub fn insecure_fail_call_sends(&self, n: u32) {
        test_hooks::FAIL_SENDS.with(|f| f.set(n));
    }

    /// TEST ONLY: how many key or room messages of large calls this device tried to send.
    pub fn insecure_call_sends(&self) -> u32 {
        test_hooks::SENDS.with(|n| n.get())
    }

    /// TEST ONLY: the secret of the group's large call (what every member reads in the
    /// presences), for tests that forge a presence as a modified client would.
    pub fn insecure_call_secret(&self, conv_id: &str) -> Option<[u8; 32]> {
        let gid = self.conversation_row(conv_id).ok()?.group_id?;
        self.group_calls.borrow().get(&gid).and_then(|c| c.sfu)
    }

    /// TEST ONLY: the media server's room of the group's call as this device knows it.
    pub fn insecure_call_room(&self, conv_id: &str) -> Option<String> {
        let gid = self.conversation_row(conv_id).ok()?.group_id?;
        self.group_calls.borrow().get(&gid).and_then(|c| c.room_id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smaller_device_offers() {
        assert!(is_offerer(("a", 2), ("b", 1)));
        assert!(!is_offerer(("b", 1), ("a", 2)));
        assert!(is_offerer(("a", 1), ("a", 2)));
        assert!(!is_offerer(("a", 2), ("a", 1)));
        // Exactly one side of every pair offers.
        let devs = [("x", 1), ("x", 2), ("y", 1), ("z", 9)];
        for a in devs {
            for b in devs {
                if a != b {
                    assert_ne!(is_offerer(a, b), is_offerer(b, a));
                }
            }
        }
    }

    #[test]
    fn call_ids() {
        assert!(valid_call_id(&new_id()));
        assert!(!valid_call_id(""));
        assert!(!valid_call_id("a/b"));
        assert!(!valid_call_id(&"a".repeat(65)));
        // Only the form `new_id` makes: nothing short that sorts first, no other spelling.
        assert!(!valid_call_id("-"));
        assert!(!valid_call_id("0"));
        assert!(!valid_call_id(&new_id().replace('-', "")));
        assert!(!valid_call_id("00000000-0000-0000-0000-000000000000"));
        assert!(valid_call_id("00000000-0000-4000-8000-000000000000"));
        assert!(!valid_call_id("ABCDEF00-0000-4000-8000-000000000000"));
    }

    /// Bursts: at most `max` in any window, counted only when let through.
    #[test]
    fn bursts_are_limited() {
        let mut times = Vec::new();
        let t = 1_000_000;
        for i in 0..REACTIONS_PER_WINDOW as i64 {
            assert!(burst_ok(&mut times, t + i * 100, REACTIONS_PER_WINDOW, REACTION_WINDOW_MS));
        }
        assert!(!burst_ok(&mut times, t + 600, REACTIONS_PER_WINDOW, REACTION_WINDOW_MS));
        assert!(!burst_ok(&mut times, t + 2_999, REACTIONS_PER_WINDOW, REACTION_WINDOW_MS));
        // The first one left the window: room for exactly one more.
        assert!(burst_ok(&mut times, t + 3_000, REACTIONS_PER_WINDOW, REACTION_WINDOW_MS));
        assert!(!burst_ok(&mut times, t + 3_001, REACTIONS_PER_WINDOW, REACTION_WINDOW_MS));
        // A clock that went back does not open the limit.
        assert!(!burst_ok(&mut times, t, REACTIONS_PER_WINDOW, REACTION_WINDOW_MS));
        assert!(burst_ok(&mut Vec::new(), t, 1, 1_000));
    }

    /// Our presence says what we record and whether our hand is up, nothing when not.
    #[test]
    fn presence_carries_recording_and_hand() {
        let me = ("a".to_string(), 1);
        let mut c = GroupCall::new(&new_id(), "g", "conv", "a", 0, true);
        assert_eq!(c.presence(&me), json!({ "heartbeat": true, "video": true }));
        c.hands.insert(me.clone(), 5);
        c.recording.insert(me.clone(), "r".into());
        assert_eq!(c.presence(&me), json!({ "heartbeat": true, "video": true, "rec": true, "rid": "r", "hand": true }));
        // Someone else's hand is not ours.
        c.hands.clear();
        c.hands.insert(("b".to_string(), 1), 5);
        assert_eq!(c.presence(&me).get("hand"), None);
    }

    /// A large call says so in every presence (secret and our tag), which the receivers parse
    /// back; it allows more participants; only devices with a tag count for the keys.
    #[test]
    fn large_call_presence_and_peers() {
        let me = ("a".to_string(), 1);
        let mut c = GroupCall::new(&new_id(), "g", "conv", "a", 0, false);
        assert_eq!(c.limit(), MAX_PARTICIPANTS);
        assert!(c.presence(&me).get("sfu").is_none());
        c.sfu = Some([3u8; 32]);
        let nonce = [4u8; 16];
        let tag = sfu_keys::tag_for(&[3u8; 32], "a", 1, &nonce);
        c.my_tag = Some(tag.clone());
        c.my_tag_nonce = Some(nonce);
        let p = c.presence(&me);
        assert_eq!(call_checks::sfu_presence(&p), Some(([3u8; 32], 0)));
        assert_eq!(p["tag"], tag.as_str());
        // The receivers check the tag against the sender: ours passes for us only.
        assert_eq!(call_checks::sfu_presence_tag(&p, &[3u8; 32], "a", 1), Some(tag.clone()));
        assert_eq!(call_checks::sfu_presence_tag(&p, &[3u8; 32], "b", 1), None);
        assert_eq!(c.limit(), SFU_MAX_PARTICIPANTS);
        for k in [me.clone(), ("b".to_string(), 1), ("c".to_string(), 2)] {
            c.participants.insert(k, 0);
        }
        c.tags.insert(("b".to_string(), 1), "tagbbbbb".into());
        // "c" has no tag (an older app): no key for it.
        assert_eq!(c.sfu_peers(&me).into_iter().collect::<Vec<_>>(), vec![("b".to_string(), 1)]);
        // Removing an account forgets its tag and key too.
        c.peer_keys.insert(("b".to_string(), 1), (SenderKey::random(0), 1));
        c.pending_keys.insert(("b".to_string(), 2), (SenderKey::random(0), "tagbbbb2".into(), 0));
        assert!(c.remove_account("b", "a"));
        assert!(c.tags.is_empty() && c.peer_keys.is_empty() && c.pending_keys.is_empty());
    }

    fn large_call() -> (GroupCall, (String, u32)) {
        let me = ("a".to_string(), 1);
        let mut c = GroupCall::new(&new_id(), "g", "conv", "a", 0, false);
        c.sfu = Some([3u8; 32]);
        c.joined = true;
        c.my_tag = Some("tagaaaaa".into());
        c.my_tag_nonce = Some([1u8; 16]);
        c.participants.insert(me.clone(), 0);
        (c, me)
    }

    /// A tag in use by another device of the call, or ours, is taken; a device keeps its own.
    #[test]
    fn a_tag_belongs_to_one_device() {
        let (mut c, _) = large_call();
        let (b, v) = (("b".to_string(), 1), ("v".to_string(), 1));
        c.participants.insert(v.clone(), 0);
        c.tags.insert(v.clone(), "tagvvvvv".into());
        assert!(c.tag_taken(&b, "tagvvvvv"), "another participant's tag");
        assert!(c.tag_taken(&b, "tagaaaaa"), "our own tag");
        assert!(c.tag_taken(&v, "tagaaaaa"));
        assert!(!c.tag_taken(&v, "tagvvvvv"), "its own tag, again (a heartbeat)");
        assert!(!c.tag_taken(&b, "tagbbbbb"));
    }

    /// A key is bound to the tag it names: one that comes before the presence announcing that
    /// tag waits for it, also when the device is still listed under the tag of an earlier
    /// entry (it entered again), and a key for the old tag does not pass for the new one.
    #[test]
    fn a_key_waits_for_the_presence_with_its_tag() {
        let (mut c, _) = large_call();
        let b = ("b".to_string(), 1);
        let (k1, k2) = (SenderKey::random(1), SenderKey::random(2));
        // Before any presence: it waits.
        assert_eq!(c.take_key(&b, k1.clone(), "tagold00".into(), 10), None);
        assert!(c.peer_keys.is_empty());
        c.participants.insert(b.clone(), 0);
        let early = c.take_tag(&b, "tagold00".into());
        assert_eq!(early.map(|(k, _)| k), Some(k1.clone()));
        assert_eq!(c.peer_keys.get(&b).map(|(k, _)| k.clone()), Some(k1.clone()));
        // Bob enters again: his new key arrives before the presence with the new tag.
        assert_eq!(c.take_key(&b, k2.clone(), "tagnew00".into(), 20), None, "not under the old tag");
        assert_eq!(c.peer_keys.get(&b).map(|(k, _)| k.clone()), Some(k1.clone()), "the old key is still the old tag's");
        if let Some(k) = c.keys.as_mut() {
            k.given.insert(b.clone());
        }
        let early = c.take_tag(&b, "tagnew00".into());
        assert_eq!(early.map(|(k, _)| k), Some(k2.clone()), "the key that came first is kept");
        assert_eq!(c.peer_keys.get(&b).map(|(k, _)| k.clone()), Some(k2.clone()));
        assert_eq!(c.tags.get(&b).map(String::as_str), Some("tagnew00"));
        assert!(c.pending_keys.is_empty());
        // A key for a tag that is not the announced one never counts by itself.
        assert_eq!(c.take_key(&b, k1.clone(), "tagold00".into(), 30), None);
        assert_eq!(c.peer_keys.get(&b).map(|(k, _)| k.clone()), Some(k2.clone()));
        // The right tag, in the call: at once, with a higher seq every time.
        let s1 = c.take_key(&b, k2.clone(), "tagnew00".into(), 40).expect("counts");
        let s2 = c.take_key(&b, k2.clone(), "tagnew00".into(), 41).expect("counts");
        assert!(s2 > s1);
    }

    /// Keys from outside the call wait in a bounded list, one per device; none from a removed
    /// account; a device that entered again needs our key anew.
    #[test]
    fn keys_from_outside_the_call_are_bounded() {
        let (mut c, _) = large_call();
        for i in 0..SFU_MAX_PARTICIPANTS + 20 {
            assert_eq!(c.take_key(&(format!("x{i}"), 1), SenderKey::random(0), "tagxxxxx".into(), 0), None);
        }
        assert_eq!(c.pending_keys.len(), SFU_MAX_PARTICIPANTS);
        assert!(c.peer_keys.is_empty(), "none of them counts");
        // One device, many keys: one place.
        for _ in 0..10 {
            c.take_key(&("x0".to_string(), 1), SenderKey::random(0), "tagxxxxx".into(), 0);
        }
        assert_eq!(c.pending_keys.len(), SFU_MAX_PARTICIPANTS);
        let (mut c, _) = large_call();
        c.removed.insert("r".into());
        assert_eq!(c.take_key(&("r".to_string(), 1), SenderKey::random(0), "tagrrrrr".into(), 0), None);
        assert!(c.pending_keys.is_empty(), "nothing is kept of a removed account");
        // Entered again under a new tag: no longer among those who have our key.
        let b = ("b".to_string(), 1);
        c.participants.insert(b.clone(), 0);
        c.take_tag(&b, "tagold00".into());
        let mut k = KeyState::new();
        k.given.insert(b.clone());
        k.delivered.insert(b.clone());
        c.keys = Some(k);
        c.take_tag(&b, "tagold00".into());
        assert!(c.keys.as_ref().unwrap().given.contains(&b), "the same tag again changes nothing");
        c.take_tag(&b, "tagnew00".into());
        let k = c.keys.as_ref().unwrap();
        assert!(!k.given.contains(&b) && !k.delivered.contains(&b));
    }

    /// The room: the presence for the group says its number, never its secret; the reply to a
    /// newcomer carries the certificate; only an admin's reply lists the removed accounts. A
    /// device that knows of a later room waits for it, for a bounded time.
    #[test]
    fn room_in_presences_and_waiting() {
        let (mut c, me) = large_call();
        let first = c.room_id().unwrap();
        assert_eq!(first, sfu_keys::room_id(&[3u8; 32], None));
        assert!(c.sfu_ready(0));
        let removed = new_id();
        c.removed.insert(removed.clone());
        c.room = Some(RoomCert { n: 1, secret: [8u8; 32], removed: vec![removed.clone()], by: new_id(), sig: vec![7u8; 64] });
        assert_ne!(c.room_id().unwrap(), first, "another room after a removal");
        let p = c.presence(&me);
        assert_eq!(call_checks::sfu_presence(&p), Some(([3u8; 32], 1)));
        assert!(p.get("room").is_none() && p.get("removed").is_none(), "nothing of the room for the whole group");
        assert!(!p.to_string().contains(&b64(&[8u8; 32])));
        let reply = c.reply_presence(&me, false);
        assert_eq!(call_checks::room_cert(&reply["room"]), c.room);
        assert!(reply.get("removed").is_none(), "only an admin says who was removed");
        assert_eq!(c.reply_presence(&me, true)["removed"], json!([removed]));
        // Entering while the others are in room 2 and we know room 1.
        c.room_seen = 2;
        c.room_waiting = true;
        c.room_wait_until = 5_000;
        assert!(!c.sfu_ready(1_000));
        assert!(c.sfu_ready(5_000), "not for ever: someone may have lied about the number");
        c.room.as_mut().unwrap().n = 2;
        assert!(c.sfu_ready(1_000), "the certificate came");
        // A mesh call has no room and is never "ready" for a media server.
        let m = GroupCall::new(&new_id(), "g", "conv", "a", 0, false);
        assert!(m.room_id().is_none() && !m.sfu_ready(0));
        assert!(m.reply_presence(&me, true).get("removed").is_none());
    }

    /// A removal takes every device of the account out, once; when it is us, nothing rings.
    #[test]
    fn removal_takes_the_account_out() {
        let mut c = GroupCall::new(&new_id(), "g", "conv", "a", 0, false);
        for k in [("a".to_string(), 1), ("b".to_string(), 1), ("b".to_string(), 2), ("c".to_string(), 1)] {
            c.participants.insert(k.clone(), 0);
            c.hands.insert(k.clone(), 0);
            c.recording.insert(k, String::new());
        }
        assert!(c.remove_account("b", "a"));
        assert!(!c.remove_account("b", "a"), "only once");
        assert_eq!(c.participants.len(), 2);
        assert!(c.participants.keys().chain(c.hands.keys()).chain(c.recording.keys()).all(|(a, _)| a != "b"));
        assert!(!c.declined);
        c.ringing = true;
        assert!(c.remove_account("c", "c"));
        assert!(!c.ringing && c.declined, "a removed account is not rung again");
    }

    /// The history entry: a call answered on another of our devices is not missed here, and
    /// one we said no to is declined, not missed.
    #[test]
    fn history_entry_of_a_call_answered_or_declined() {
        let call = || GroupCall::new(&new_id(), "g", "conv", "peer", 1_000, true);
        let direction = |c: &GroupCall| {
            let row = crate::engine::call_log::CallRow {
                id: "sys-group-call-x".into(),
                conversation_id: "conv".into(),
                kind: "group_call".into(),
                actor: c.started_by.clone(),
                value: c.history_value(4_000),
                at: c.started_at,
                recorded_at: 4_000,
                group: true,
                peer: None,
            };
            row.direction("me")
        };
        let c = call();
        assert_eq!(c.history_value(4_000), json!({ "duration_ms": 3_000, "joined": false, "video": true }));
        assert_eq!(direction(&c), "missed", "it rang and nobody of ours took it");
        let mut c = call();
        c.joined_elsewhere = true;
        assert_eq!(c.history_value(4_000)["joined"], true);
        assert_eq!(direction(&c), "incoming", "answered on another of our devices");
        let mut c = call();
        c.refused = true;
        assert_eq!(c.history_value(4_000), json!({ "duration_ms": 3_000, "joined": false, "video": true, "declined": true }));
        assert_eq!(direction(&c), "declined");
        // Declined here, answered on another device: answered.
        c.joined_elsewhere = true;
        assert_eq!(direction(&c), "incoming");
        // Taken out of the call by an admin while it rang: no ring, but we did not say no.
        let mut c = call();
        c.participants.insert(("me".to_string(), 2), 0);
        assert!(c.remove_account("me", "me"));
        assert!(c.declined && !c.refused);
        assert_eq!(direction(&c), "missed");
    }

    #[test]
    fn reactions_are_one_emoji() {
        assert_eq!(call_checks::clean_reaction(&json!({ "emoji": "👍", "extra": "x" })), Some(json!({ "emoji": "👍" })));
        assert!(call_checks::clean_reaction(&json!({ "emoji": "👍🏽" })).is_some());
        assert!(call_checks::clean_reaction(&json!({ "emoji": "❤️" })).is_some());
        for bad in [json!({ "emoji": "👍👍" }), json!({ "emoji": "hi" }), json!({ "emoji": "" }), json!({ "emoji": 1 }), json!({}), json!(null)] {
            assert!(call_checks::clean_reaction(&bad).is_none(), "{bad}");
        }
        assert!(call_checks::clean_reaction(&json!({ "emoji": "😀".repeat(20) })).is_none());
    }

    /// The smaller id wins between two calls started together, and only then.
    #[test]
    fn a_running_call_is_not_replaced() {
        let (small, big) = ("00000000-0000-4000-8000-000000000000", "ffffffff-ffff-4fff-bfff-ffffffffffff");
        let t = 1_000_000;
        // Started together: every device keeps the smaller one.
        assert!(keeps_running_call(small, t, big, t + 2_000));
        assert!(!keeps_running_call(big, t, small, t + 2_000));
        assert!(!keeps_running_call(big, t, small, t + GLARE_WINDOW_MS));
        // The first join was stamped a little ahead of our clock.
        assert!(!keeps_running_call(big, t + 500, small, t));
        // Later, a member cannot end the call with an id that sorts first.
        assert!(keeps_running_call(big, t, small, t + GLARE_WINDOW_MS + 1));
        assert!(keeps_running_call(big, t, small, t + 3_600_000));
        assert!(keeps_running_call(small, t, big, t + 3_600_000));
    }

    /// What presences say about captures: from a device that can, one that cannot and one from
    /// before all this; nothing takes a request back, and everyone who heard it passes it on.
    #[test]
    fn presence_carries_captures() {
        let (a, b, c) = (("a".to_string(), 1), ("b".to_string(), 1), ("c".to_string(), 1));
        let enter = |can, ask, carry| GroupCallPrivacyRequest { can, ask, carry, consent: false };
        let call = || GroupCall::new(&new_id(), "g", "conv", "a", 0, false);

        let (mut ana, mut bob) = (call(), call());
        ana.enter_privacy(&a, enter(true, false, false), true);
        bob.enter_privacy(&b, enter(false, false, false), true);
        assert_eq!(ana.presence(&a)["caps"], json!(["no_capture"]));
        assert_eq!(bob.presence(&b), json!({ "heartbeat": true, "video": false }));
        ana.take_privacy(&b, &bob.presence(&b), None, |_| false);
        bob.take_privacy(&a, &ana.presence(&a), None, |_| false);
        assert_eq!((ana.can_protect.get(&b), bob.can_protect.get(&a)), (Some(&false), Some(&true)));
        assert_eq!(ana.privacy(), GroupCallPrivacy::default());

        // Ana asks; Bob hears it and tells Cris, who comes when Ana has left.
        ana.enter_privacy(&a, enter(true, true, false), true);
        bob.take_privacy(&a, &ana.presence(&a), None, |_| false);
        assert_eq!(bob.privacy(), GroupCallPrivacy { protected: true, asked_by_me: false, ..Default::default() });
        let mut cris = call();
        cris.take_privacy(&b, &bob.reply_presence(&b, false), None, |_| false);
        cris.enter_privacy(&c, enter(true, false, false), true);
        assert_eq!(cris.privacy(), GroupCallPrivacy { protected: true, asked_by_me: false, ..Default::default() });
        assert_eq!(cris.presence(&c)["protect"], true);
        // A presence without it (an older version) takes nothing back.
        cris.take_privacy(&b, &json!({ "heartbeat": true, "video": false }), None, |_| false);
        assert!(cris.protected);

        // A one-to-one call without captures continues here; a call that gave way to another.
        let mut moved = call();
        moved.enter_privacy(&a, enter(true, false, true), true);
        assert_eq!(moved.privacy(), GroupCallPrivacy { protected: true, asked_by_me: false, ..Default::default() });
        let mut winner = call();
        winner.carry_privacy(&ana);
        assert_eq!(winner.privacy(), ana.privacy());
    }

    /// The same through the signals: someone asks before we join, a device that cannot comes and
    /// goes, a capture is told once, and nobody records.
    #[tokio::test]
    async fn a_group_call_without_captures() {
        use crate::engine::auto_answer::tests::{setup, start, Events, FRIEND};
        const GROUP: &str = "00000000-0000-4000-8000-0000000000aa";
        const OTHER: &str = "00000000-0000-4000-8000-000000000003";
        let dir = tempfile::tempdir().unwrap();
        let events = std::sync::Arc::new(Events::default());
        let core = start(events.clone(), &dir);
        core.run(|i| async move {
            setup(&i).await?;
            i.db.borrow().conn.execute("INSERT INTO groups (group_id, name, members_json, distribution_id) VALUES (?1, 'Team', '[]', 'd')", [GROUP])?;
            i.db.borrow().conn.execute(
                "INSERT INTO conversations (id, kind, group_id, created_at, updated_at, accepted) VALUES ('c-group', 'group', ?1, 0, 0, 1)",
                [GROUP],
            )?;
            let me = i.me_device()?;
            let members = [me.0.as_str(), FRIEND, OTHER].map(|a| (a.to_string(), "member".to_string()));
            i.set_attested(GROUP, &crate::engine::attest::Attested { revision: 1, members: members.into(), tofu: false, removed: Default::default() })?;

            let call_id = new_id();
            let signal = |kind: &str, data: Value| CallSignal { call_id: call_id.clone(), kind: kind.into(), data, target_device: None, group_id: Some(GROUP.into()) };
            let can = json!({ "heartbeat": true, "caps": ["no_capture"] });
            let captured = || signal("group_protect", json!({ "captured": "screenshot" }));
            let last = || events.take("group_call").pop().unwrap();
            let device = |info: &Value, account: &str| info["participants"].as_array().unwrap().iter().find(|p| p["account_id"] == account).map(|p| p["no_capture"].clone());

            // The call is known, and to be kept out of captures, before we are in it.
            let mut asks = can.clone();
            asks["protect"] = json!(true);
            i.handle_group_call_signal(FRIEND, 1, now_ms(), Some(GROUP), signal("group_join", can.clone())).await?;
            assert_eq!(last()["privacy"], json!({ "protected": false, "asked_by_me": false, "asking": false, "decides": true }));
            i.handle_group_call_signal(FRIEND, 1, now_ms(), Some(GROUP), signal("group_join", asks)).await?;
            assert_eq!(last()["privacy"]["protected"], true);
            i.handle_group_call_signal(FRIEND, 1, now_ms(), Some(GROUP), captured()).await?;
            assert!(events.take("group_call_signal").is_empty(), "we are not in it");

            let privacy = GroupCallPrivacyRequest { can: true, ..Default::default() };
            let info = i.group_call_join(GroupCallJoinRequest { conversation_id: "c-group".into(), call_id: call_id.clone(), privacy, ..Default::default() }).await?;
            assert_eq!(info.privacy, GroupCallPrivacy { protected: true, decides: true, ..Default::default() });
            assert!(info.participants.iter().all(|p| p.no_capture == Some(true)));

            // An older version comes in, and leaves.
            i.handle_group_call_signal(OTHER, 1, now_ms(), Some(GROUP), signal("group_join", json!({ "video": false }))).await?;
            let info = last();
            assert_eq!((device(&info, OTHER), device(&info, FRIEND)), (Some(json!(false)), Some(json!(true))));
            i.handle_group_call_signal(OTHER, 1, now_ms(), Some(GROUP), captured()).await?;
            assert_eq!(events.take("group_call_signal").len(), 1);
            i.handle_group_call_signal(OTHER, 1, now_ms(), Some(GROUP), signal("group_leave", Value::Null)).await?;
            assert_eq!(device(&last(), OTHER), None);

            // A burst is one notice; asking has its place in the presence only; not from outside.
            for _ in 0..3 {
                i.handle_group_call_signal(FRIEND, 1, now_ms(), Some(GROUP), captured()).await?;
            }
            i.handle_group_call_signal(FRIEND, 1, now_ms(), Some(GROUP), signal("group_protect", json!({ "on": true }))).await?;
            i.handle_group_call_signal(FRIEND, 2, now_ms(), Some(GROUP), captured()).await?;
            let ev = events.take("group_call_signal");
            assert_eq!(ev.len(), 1);
            assert_eq!((ev[0]["kind"].as_str(), ev[0]["data"].clone()), (Some("protect"), json!({ "captured": "screenshot" })));

            // We ask too: ours from then on.
            let req = |data: Value| GroupCallSignalRequest {
                conversation_id: "c-group".into(),
                call_id: call_id.clone(),
                account_id: String::new(),
                device_id: 0,
                kind: "protect".into(),
                data,
            };
            i.group_call_signal(req(json!({ "on": true }))).await?;
            assert_eq!(last()["privacy"], json!({ "protected": true, "asked_by_me": true, "asking": false, "decides": true }));
            assert_eq!(i.group_call_signal(req(json!({ "on": false }))).await.unwrap_err().code, ErrorCode::InvalidInput);
            assert!(!i.group_call_info(i.group_calls.borrow().get(GROUP).unwrap(), false).can_record);

            // Out and in again: still kept.
            i.group_call_leave("c-group")?;
            let info = i.group_call_join(GroupCallJoinRequest { conversation_id: "c-group".into(), call_id: call_id.clone(), ..Default::default() }).await?;
            assert!(info.privacy.protected);
            assert_eq!(info.participants.iter().find(|p| p.me).unwrap().no_capture, Some(false));
            Ok(())
        })
        .await
        .unwrap();
    }

    const CONF: &str = "00000000-0000-4000-8000-0000000000bb";
    const DAN: &str = "00000000-0000-4000-8000-000000000004";

    /// A conference's call as this device sees it: who is in the group, what the others send.
    struct Conf {
        i: Rc<Inner>,
        events: std::sync::Arc<crate::engine::auto_answer::tests::Events>,
        me: (String, u32),
        call_id: String,
    }

    impl Conf {
        /// `creator`: who made it (None: we did); `admins`: the other group admins.
        async fn new(i: Rc<Inner>, events: std::sync::Arc<crate::engine::auto_answer::tests::Events>, rule: &str, creator: Option<&str>, admins: &[&str]) -> Result<Self> {
            use crate::engine::auto_answer::tests::{setup, FRIEND, KNOWN};
            setup(&i).await?;
            let me = i.me_device()?;
            let creator = creator.unwrap_or(&me.0).to_string();
            let meta = ConferenceMeta { starts_at: now_ms(), duration_min: 60, recording: rule.into(), created_by: creator.clone(), cancelled: false };
            i.db.borrow().conn.execute(
                "INSERT INTO groups (group_id, name, members_json, distribution_id, conference_json) VALUES (?1, 'Sync', '[]', 'd', ?2)",
                [CONF, &serde_json::to_string(&meta)?],
            )?;
            i.db.borrow().conn.execute(
                "INSERT INTO conversations (id, kind, group_id, created_at, updated_at, accepted) VALUES ('c-conf', 'group', ?1, 0, 0, 1)",
                [CONF],
            )?;
            let role = |a: &str| if a == creator || admins.contains(&a) { "admin" } else { "member" };
            let members = [me.0.as_str(), FRIEND, KNOWN, DAN].map(|a| (a.to_string(), role(a).to_string()));
            i.set_attested(CONF, &crate::engine::attest::Attested { revision: 1, members: members.into(), tofu: false, removed: Default::default() })?;
            Ok(Conf { i, events, me, call_id: new_id() })
        }

        async fn hear(&self, from: &str, kind: &str, data: Value) -> Result<()> {
            let target_device = data.get("declined").map(|_| self.me.1);
            let s = CallSignal { call_id: self.call_id.clone(), kind: kind.into(), data, target_device, group_id: Some(CONF.into()) };
            self.i.handle_group_call_signal(from, 1, now_ms(), if target_device.is_some() { None } else { Some(CONF) }, s).await
        }

        /// A presence of a current app, with `more` in it.
        async fn here(&self, from: &str, more: Value) -> Result<()> {
            let mut data = json!({ "heartbeat": true, "caps": ["no_capture", "consent"] });
            data.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            self.hear(from, "group_join", data).await
        }

        async fn join(&self, ask: bool) -> Result<GroupCallInfo> {
            let privacy = GroupCallPrivacyRequest { can: true, ask, carry: ask, consent: true };
            self.i.group_call_join(GroupCallJoinRequest { conversation_id: "c-conf".into(), call_id: self.call_id.clone(), privacy, ..Default::default() }).await
        }

        async fn act(&self, kind: &str, account: &str, data: Value) -> Result<()> {
            self.i
                .group_call_signal(GroupCallSignalRequest {
                    conversation_id: "c-conf".into(),
                    call_id: self.call_id.clone(),
                    account_id: account.into(),
                    device_id: 0,
                    kind: kind.into(),
                    data,
                })
                .await
        }

        async fn record(&self, on: bool) -> Result<GroupCallInfo> {
            self.i.group_call_recording(GroupCallRecordingRequest { conversation_id: "c-conf".into(), on, notice: None }).await
        }

        fn info(&self) -> GroupCallInfo {
            self.i.group_call_info(self.i.group_calls.borrow().get(CONF).unwrap(), false)
        }

        /// What our next presence tells the others.
        fn says(&self, what: &str) -> Value {
            self.i.group_calls.borrow()[CONF].presence(&self.me)[what].clone()
        }

        fn recorded(&self) -> Vec<String> {
            self.info().participants.iter().filter(|p| p.recorded && !p.me).map(|p| p.account_id.clone()).collect()
        }

        fn change(&self, f: impl FnOnce(&mut GroupCall)) {
            f(self.i.group_calls.borrow_mut().get_mut(CONF).unwrap());
        }

        fn signals(&self) -> Vec<(String, Value)> {
            self.events.take("group_call_signal").iter().map(|e| (e["kind"].as_str().unwrap().to_string(), e["data"].clone())).collect()
        }
    }

    /// Runs `f` with a conference in a fresh app.
    async fn in_conference<F: std::future::Future<Output = Result<()>> + 'static>(
        rule: &'static str,
        creator: Option<&'static str>,
        admins: &'static [&'static str],
        f: impl FnOnce(Conf) -> F + Send + 'static,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let events = std::sync::Arc::new(crate::engine::auto_answer::tests::Events::default());
        let core = crate::engine::auto_answer::tests::start(events.clone(), &dir);
        core.run(move |i| async move { f(Conf::new(i, events, rule, creator, admins).await?).await }).await.unwrap();
    }

    use crate::engine::auto_answer::tests::{FRIEND, KNOWN};

    /// The organiser records: who agreed is in the recording, who has not is not, someone from
    /// before asking is as ever.
    #[tokio::test]
    async fn an_organiser_records_who_agreed() {
        in_conference("creator", None, &[], |c| async move {
            c.here(FRIEND, json!({})).await?;
            c.here(KNOWN, json!({})).await?;
            c.join(false).await?;
            assert!(c.recorded().is_empty(), "nobody records");
            c.record(true).await?;
            let rid = c.says("rid");
            assert!(crate::util::is_id(rid.as_str().unwrap()));
            assert!(c.recorded().is_empty(), "nobody agreed yet");
            c.here(FRIEND, json!({ "agree": [rid] })).await?;
            c.here(KNOWN, json!({ "agree": [new_id(), 5] })).await?;
            assert_eq!(c.recorded(), [FRIEND]);
            // Someone comes in later, with an older app: told by `rec`, recorded as before.
            c.hear(DAN, "group_join", json!({ "video": false })).await?;
            assert_eq!(c.recorded(), [FRIEND, DAN]);
            c.hear(FRIEND, "group_leave", Value::Null).await?;
            assert_eq!(c.recorded(), [DAN]);
            // Another recording is another question.
            c.here(FRIEND, json!({ "agree": [rid] })).await?;
            c.record(false).await?;
            c.record(true).await?;
            assert_ne!(c.says("rid"), rid);
            assert_eq!(c.recorded(), [DAN]);
            Ok(())
        })
        .await;
    }

    /// We are recorded: agree; again for the next recording; not for one the rule forbids.
    #[tokio::test]
    async fn agreeing_to_a_recording() {
        in_conference("creator", Some(FRIEND), &[], |c| async move {
            let (first, second) = (new_id(), new_id());
            c.here(FRIEND, json!({})).await?;
            c.join(false).await?;
            c.here(KNOWN, json!({ "rec": true, "rid": new_id() })).await?;
            assert!(c.info().consent_to.is_empty(), "the rule does not let them record");
            c.here(FRIEND, json!({ "rec": true, "rid": first })).await?;
            assert_eq!(c.info().consent_to, [FRIEND]);
            assert_eq!(c.says("agree"), Value::Null);
            assert!(c.act("consent", "", json!({ "agree": false })).await.is_err());
            c.act("consent", "", json!({ "agree": true })).await?;
            assert!(c.info().consent_to.is_empty());
            assert_eq!(c.says("agree"), json!([first]));
            c.i.sweep_group_calls().await;
            assert!(c.info().joined);
            c.here(FRIEND, json!({})).await?;
            assert_eq!(c.says("agree"), Value::Null);
            c.here(FRIEND, json!({ "rec": true, "rid": second })).await?;
            assert_eq!(c.info().consent_to, [FRIEND]);
            // An app from before recordings had an id: asked all the same.
            c.here(FRIEND, json!({ "rec": true })).await?;
            assert_eq!(c.info().consent_to, [FRIEND]);
            c.act("consent", "", json!({ "agree": true })).await?;
            assert!(c.info().consent_to.is_empty());
            Ok(())
        })
        .await;
    }

    /// The time to answer is the server's.
    #[tokio::test]
    async fn the_time_to_agree_is_the_servers() {
        in_conference("all", Some(FRIEND), &[], |c| async move {
            c.i.note_call_rules(crate::engine::CallRules { consent_seconds: 90, ..Default::default() })?;
            c.here(FRIEND, json!({ "rec": true, "rid": new_id() })).await?;
            c.join(false).await?;
            let left = c.i.group_calls.borrow()[CONF].consent_until.unwrap() - now_ms();
            assert!((85_000..=90_000).contains(&left), "{left}");
            Ok(())
        })
        .await;
    }

    /// Coming in while a recording runs, leaving instead of agreeing, and no answer in time.
    #[tokio::test]
    async fn a_latecomer_is_asked_and_no_answer_leaves() {
        in_conference("all", Some(FRIEND), &[], |c| async move {
            let rec = || json!({ "rec": true, "rid": "00000000-0000-4000-8000-0000000000cc" });
            c.here(FRIEND, rec()).await?;
            let info = c.join(false).await?;
            assert_eq!(info.consent_to, [FRIEND], "known as we come in");
            c.act("consent", "", json!({ "agree": true })).await?;
            c.i.group_call_leave("c-conf")?;
            assert_eq!(c.join(false).await?.consent_to, [FRIEND], "asked again after leaving");

            c.i.sweep_group_calls().await;
            assert!(c.info().joined, "there is time to answer");
            let until = c.i.group_calls.borrow()[CONF].consent_until.unwrap();
            c.here(KNOWN, json!({ "rec": true, "rid": new_id() })).await?;
            assert_eq!(c.info().consent_to, [FRIEND, KNOWN]);
            assert_eq!(c.i.group_calls.borrow()[CONF].consent_until, Some(until), "one more recording gives no more time");
            let left = until - now_ms();
            assert!((25_000..=30_000).contains(&left), "{left}");
            c.signals();
            c.change(|g| g.consent_until = Some(now_ms()));
            c.i.sweep_group_calls().await;
            assert!(!c.info().joined);
            assert_eq!(c.signals(), [("consent".to_string(), json!({ "left": true }))]);

            // An app that does not ask (or the recording ends) is not put out.
            c.i.group_call_join(GroupCallJoinRequest { conversation_id: "c-conf".into(), call_id: c.call_id.clone(), ..Default::default() }).await?;
            assert!(c.info().consent_to.is_empty() && c.i.group_calls.borrow()[CONF].consent_until.is_none());
            Ok(())
        })
        .await;
    }

    /// A participant asks for no captures: the organiser's yes and no. The request alone changes
    /// nothing, and stops no recording.
    #[tokio::test]
    async fn a_participant_asks_the_organiser() {
        in_conference("creator", None, &[], |c| async move {
            c.here(FRIEND, json!({})).await?;
            c.join(false).await?;
            c.record(true).await?;
            c.here(FRIEND, json!({ "ask": true })).await?;
            c.here(KNOWN, json!({ "ask": true, "protect": true })).await?;
            let info = c.info();
            assert_eq!(info.capture_requests, [FRIEND, KNOWN]);
            assert!(!info.privacy.protected && info.can_record && info.participants.iter().any(|p| p.me && p.recording));

            c.act("protect", FRIEND, json!({ "decline": true })).await?;
            assert_eq!(c.info().capture_requests, [KNOWN]);
            // Not again right after, but later.
            c.here(FRIEND, json!({})).await?;
            c.here(FRIEND, json!({ "ask": true })).await?;
            assert_eq!(c.info().capture_requests, [KNOWN]);
            c.change(|g| *g.declined_asks.get_mut(FRIEND).unwrap() -= ASK_AGAIN_MS);
            c.here(FRIEND, json!({ "ask": true })).await?;
            assert_eq!(c.info().capture_requests, [FRIEND, KNOWN]);

            c.act("protect", "", json!({ "on": true })).await?;
            let info = c.info();
            assert!(info.privacy.protected && !info.can_record && info.capture_requests.is_empty());
            assert_eq!(c.says("protect"), true);
            assert_eq!(c.record(true).await.unwrap_err().code, ErrorCode::RecordingNotAllowed);
            Ok(())
        })
        .await;
    }

    /// The same from the participant's side.
    #[tokio::test]
    async fn we_ask_the_organiser() {
        in_conference("creator", Some(FRIEND), &[], |c| async move {
            // "Always ask": the request goes out once as we come in; nothing is switched.
            c.here(FRIEND, json!({ "rec": true, "rid": new_id() })).await?;
            let info = c.join(true).await?;
            assert_eq!(info.privacy, GroupCallPrivacy { asking: true, ..Default::default() });
            assert_eq!((c.says("ask"), c.says("protect")), (json!(true), Value::Null));
            assert!(c.act("protect", FRIEND, json!({ "decline": true })).await.is_err(), "not ours to answer");

            // Only the organiser answers.
            c.here(KNOWN, json!({ "protect": true })).await?;
            c.hear(KNOWN, "group_protect", json!({ "declined": true })).await?;
            assert!(c.info().privacy.asking && !c.info().privacy.protected);
            c.signals();
            c.hear(FRIEND, "group_protect", json!({ "declined": true })).await?;
            assert_eq!(c.info().privacy, GroupCallPrivacy::default());
            assert_eq!(c.signals(), [("protect".to_string(), json!({ "declined": true }))]);
            assert_eq!(c.says("ask"), Value::Null);

            // Neither by hand right after, nor by the setting when we come in again.
            assert_eq!(c.act("protect", "", json!({ "on": true })).await.unwrap_err().code, ErrorCode::RateLimited);
            c.i.group_call_leave("c-conf")?;
            assert!(!c.join(true).await?.privacy.asking);
            c.change(|g| g.declined_us = Some(now_ms() - ASK_AGAIN_MS));
            c.act("protect", "", json!({ "on": true })).await?;
            assert!(c.info().privacy.asking);

            // Allowed: on for us, who asked.
            c.here(FRIEND, json!({ "protect": true })).await?;
            assert_eq!(c.info().privacy, GroupCallPrivacy { protected: true, asked_by_me: true, ..Default::default() });
            Ok(())
        })
        .await;
    }

    /// The organiser needs nobody: the button, and "always ask".
    #[tokio::test]
    async fn the_organiser_switches_it_on() {
        in_conference("creator", None, &[], |c| async move {
            c.here(FRIEND, json!({})).await?;
            assert!(!c.join(false).await?.privacy.protected);
            c.act("protect", "", json!({ "on": true })).await?;
            assert!(c.info().privacy.protected);
            Ok(())
        })
        .await;
        in_conference("creator", None, &[], |c| async move {
            c.here(FRIEND, json!({})).await?;
            assert_eq!(c.join(true).await?.privacy, GroupCallPrivacy { protected: true, asked_by_me: true, asking: false, decides: true });
            Ok(())
        })
        .await;
    }

    /// Without the creator in the call: a group admin decides; with neither the request waits
    /// for whoever comes, and what was decided before is passed on.
    #[tokio::test]
    async fn without_the_organiser() {
        in_conference("creator", Some(FRIEND), &[KNOWN], |c| async move {
            c.here(DAN, json!({})).await?;
            c.join(false).await?;
            c.act("protect", "", json!({ "on": true })).await?;
            assert!(c.info().privacy.asking && !c.info().privacy.protected, "nobody to answer yet");
            c.here(FRIEND, json!({})).await?;
            assert_eq!(c.says("ask"), true, "the organiser learns it on coming in");
            // While the creator is here the admin has no say.
            c.here(KNOWN, json!({ "protect": true })).await?;
            c.hear(KNOWN, "group_protect", json!({ "declined": true })).await?;
            assert!(c.info().privacy.asking && !c.info().privacy.protected);
            c.hear(FRIEND, "group_leave", Value::Null).await?;
            c.here(KNOWN, json!({ "protect": true })).await?;
            assert!(c.info().privacy.protected && c.info().privacy.asked_by_me);
            Ok(())
        })
        .await;
        // We are the admin.
        in_conference("creator", Some(FRIEND), &["me"], |c| async move {
            let me = c.me.0.clone();
            let mut a = c.i.attested(CONF).unwrap();
            a.members.insert(me, "admin".into());
            c.i.set_attested(CONF, &a)?;
            c.here(DAN, json!({ "ask": true })).await?;
            c.join(false).await?;
            assert_eq!(c.info().capture_requests, [DAN]);
            assert!(c.info().privacy.decides);
            c.here(FRIEND, json!({})).await?;
            assert!(c.info().capture_requests.is_empty() && !c.info().privacy.decides);
            Ok(())
        })
        .await;
        // The organiser left after deciding: a latecomer hears it from whoever is there.
        in_conference("creator", Some(FRIEND), &[], |c| async move {
            c.here(DAN, json!({ "protect": true })).await?;
            assert!(c.join(false).await?.privacy.protected);
            Ok(())
        })
        .await;
    }
}
