//! Voice and video calls: signaling transport and call history.
//!
//! The media path (WebRTC, DTLS-SRTP) lives in the UI; the core only carries the signaling
//! messages end-to-end encrypted over the Signal sessions, filters what the UI should see
//! (blocked callers, signals for another device, stale offers) and records calls in the
//! conversation.
//!
//! Calls from accounts whose conversation is not accepted (message requests, see
//! engine/requests.rs): the first `STRANGER_CALLS` of each caller ring, so that someone new can
//! reach us; after them the offer becomes a missed call and the caller is told `hangup` with
//! reason `need_permission`. With "calls from: accepted" (engine/call_settings.rs) none of
//! them rings: every offer is handled like one over that limit. With this device's open line
//! on (engine/open_line.rs, for programs that take calls) all of them ring, past the limit
//! too, unless "calls from: accepted" is set. Offers from such strangers are also limited per
//! caller, so nobody can flood the call history; accepted conversations are never limited.
//!
//! Do not disturb (engine/dnd.rs), a notification profile that does not allow the caller
//! (engine/notification_profiles.rs) and a muted chat whose calls do not ring
//! (engine/chat_alerts.rs): offers do not ring and become missed calls, and nothing goes
//! back to the caller, whose ring timeout ends the call.
//!
//! Calls turned off (engine/call_settings.rs): offers do not ring and leave no history; the
//! caller's device is told `hangup` with reason `calls_disabled`. Relay-only calls (the user's
//! setting, unless the server's policy decides: `calls_relay_only`): every call event says
//! `relay`, and what we send carries relay candidates only. The same goes for the calls with
//! people who are not our contacts while the server's `calls_relay_strangers` setting is on
//! (`relays_stranger`, engine/call_settings.rs); it is off by default.
//!
//! Auto-answer (engine/auto_answer.rs, this device only): an offer from a caller the user chose
//! says `auto_answer` on its `call_signal` event and the UI answers it without a tap. Such an
//! offer is not silenced by do not disturb, a notification profile or a muted chat; every
//! other check above still applies to it.

use std::rc::Rc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::group_calls::{REACTIONS_PER_WINDOW, REACTION_WINDOW_MS};
use super::call_privacy::{clean_protect, CallPrivacy};
use super::send::Job;
use super::{call_checks, Inner};
use crate::content::{CallSignal, Content};
use crate::error::{CoreError, ErrorCode, Result};
use crate::util::now_ms;

/// An offer older than this is not rung anymore; it becomes a missed call.
const OFFER_MAX_AGE_MS: i64 = 60_000;
/// Other signals older than this belong to a call that is over.
const SIGNAL_MAX_AGE_MS: i64 = 120_000;
/// "media": camera turned on / off during a video call (no renegotiation).
/// "reoffer": ICE restart of a call in progress (the caller's new offer after the connection
/// dropped, e.g. a network change); answered with a plain "answer". Unlike "offer" it never
/// rings, never counts as a new call and is never turned into a missed call: the UI applies it
/// only to the call it is in, and only from the device it talks to.
/// "renegotiate": like "reoffer" but from either side, without an ICE restart: a new offer when
/// the media of a call in progress changes (a screen shared in a voice call adds its video
/// section); answered with a plain "answer".
/// "screen": screen sharing between the two devices of a call: `{"request": true}` asks the
/// peer to share its screen, `{"declined": true}` (optionally with `"unsupported": true`, from a
/// device that cannot share) answers no. Whether a screen is being sent travels in "media"
/// (`{"screen": bool}`), like the camera.
/// "move": the device we talk to adds a person: the call continues as a group call (full mesh,
/// engine/group_calls.rs) in the group `{"group_id", "call_id"}` it just started one in. The UI
/// joins that group call and ends this one once the two are connected there; a device from
/// before this drops the signal and the call simply goes on. What a device can do travels in
/// the call's offer / answer (`caps`: "camera", "group", "no_capture"), which the core passes through.
/// "react": an emoji reaction during the call (`{"emoji"}`, exactly one emoji), to the device
/// of the call; at most `REACTIONS_PER_WINDOW` per sender device in `REACTION_WINDOW_MS`
/// (engine/group_calls.rs), the rest is dropped. A device from before this drops it.
/// "protect": the call is kept out of screenshots and recordings, or a capture was seen all the
/// same (engine/call_privacy.rs), to the device of the call. A device from before this drops it.
const KINDS: &[&str] = &["offer", "answer", "ice", "ringing", "hangup", "busy", "media", "reoffer", "renegotiate", "screen", "move", "react", "protect"];
/// A reaction older than this (server time) is not shown anymore.
const REACTION_MAX_AGE_MS: i64 = 10_000;
/// Capture notices of a protected call taken from one device in `CAPTURE_WINDOW_MS`, and sent
/// by us (a burst of screenshots is one notice).
pub(super) const CAPTURES_PER_WINDOW: usize = 1;
pub(super) const CAPTURE_WINDOW_MS: i64 = 10_000;
/// "unavailable": the callee does not accept calls (hangup reason `calls_disabled`).
const STATUSES: &[&str] = &["answered", "missed", "declined", "busy", "failed", "cancelled", "unavailable"];
/// New calls (distinct call ids) accepted per stranger (conversation not accepted) in
/// `OFFER_WINDOW_MS`; more are dropped without a trace in the history.
const OFFERS_PER_WINDOW: usize = 3;
const OFFER_WINDOW_MS: i64 = 60_000;
/// Calls from someone whose conversation we have not accepted that ring: the first few, so
/// that a person who only wants to talk can reach us; after them a call needs the conversation
/// accepted (answering one accepts it). Counted for good, per caller.
const STRANGER_CALLS: usize = 3;

#[derive(Debug, Deserialize)]
pub struct CallSignalRequest {
    /// Peer account (ignored when `to_own_devices`).
    pub account_id: String,
    pub call_id: String,
    pub kind: String,
    #[serde(default)]
    pub data: Value,
    pub target_device: Option<u32>,
    /// Send to our own other devices instead (e.g. "answered elsewhere").
    #[serde(default)]
    pub to_own_devices: bool,
}

#[derive(Debug, Deserialize)]
pub struct RecordCallRequest {
    pub conversation_id: String,
    pub call_id: String,
    /// Account that placed the call.
    pub caller_account_id: String,
    pub status: String,
    #[serde(default)]
    pub duration_ms: i64,
    pub started_at: i64,
    /// An answered call whose connection was lost and did not come back ("Call dropped").
    /// Kept in the entry's value only when true, so older versions show it as answered.
    #[serde(default)]
    pub dropped: bool,
    /// A video call. Optional: without it the core uses what the call's offer said
    /// (`call_video`), and an audio call when it never saw the offer.
    #[serde(default)]
    pub video: Option<bool>,
}

/// How a call was, as the person answered when the app asked (`POST /v1/calls/feedback`).
#[derive(Debug, Deserialize)]
pub struct CallFeedbackRequest {
    /// 1 to 5.
    pub stars: u8,
    /// A video call (otherwise audio).
    #[serde(default)]
    pub video: bool,
    /// What went wrong, each one of: cut, echo, silent, delay, noise, frozen, blurry, dropped,
    /// slow.
    #[serde(default)]
    pub issues: Vec<String>,
    /// The app's version ("0.2.18").
    #[serde(default)]
    pub version: Option<String>,
    /// Technical statistics of the call (only when the person ticked "Include technical call
    /// statistics"): medians and percentiles of round trip, jitter and loss, freezes, relayed,
    /// codecs, duration and how it ended; from layout 2 also how long the call took to connect,
    /// how it was routed (candidate types, never addresses), the type of network and the
    /// device's model and system. No identifiers, no addresses; the server checks every field
    /// and keeps only daily totals per range. A server that refuses layout 2 gets layout 1.
    #[serde(default)]
    pub stats: Option<Value>,
}

/// Largest statistics object passed on with a rating (serialized).
const MAX_FEEDBACK_STATS: usize = 2048;

/// The fields that layout 3 of the statistics added: the steps of the setup, and what limited the
/// picture and the sound. Sent only to a server that says it takes them (`call_stats_version` in
/// /v1/info).
const FEEDBACK_STATS_V3: &[&str] = &[
    "ice_fetch_ms", "media_ms", "first_cand_ms", "answer_ms", "ice_up_ms", "limited_cpu", "limited_net", "encoder", "decoder", "sent_fps",
    "sent_w", "sent_h", "recv_fps", "recv_w", "recv_h", "concealed", "loss_out_p50", "loss_out_p90",
];

/// The statistics as a server that takes layouts up to `accepted` can read them.
fn feedback_stats_for(stats: Value, accepted: i64) -> Value {
    let Value::Object(mut obj) = stats else { return stats };
    if accepted < 3 && obj.get("v").and_then(Value::as_i64).is_some_and(|v| v >= 3) {
        obj.retain(|k, _| !FEEDBACK_STATS_V3.contains(&k.as_str()));
        obj.insert("v".into(), json!(2));
    }
    Value::Object(obj)
}

/// The fields of the first layout of the statistics (`v` 1): what a server from before the
/// second layout accepts. Layout 2 adds how the connection was set up and routed, the type of
/// network and the device's model and system.
const FEEDBACK_STATS_V1: &[&str] = &[
    "v", "duration_s", "rtt_p50", "rtt_p90", "jitter_p50", "jitter_p90", "loss_p50", "loss_p90", "freezes", "freeze_s", "relayed",
    "audio_codec", "video_codec", "video_down", "video_step_max", "video_reduced_s", "end", "samples",
];

/// The statistics in the first layout: only its fields, `v` 1. None when they already are.
fn feedback_stats_v1(stats: &Value) -> Option<Value> {
    let obj = stats.as_object()?;
    if obj.get("v").and_then(Value::as_u64) == Some(1) {
        return None;
    }
    let mut out: serde_json::Map<String, Value> =
        obj.iter().filter(|(k, _)| FEEDBACK_STATS_V1.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    out.insert("v".into(), json!(1));
    Some(Value::Object(out))
}

/// Payload of the `call_signal` event.
#[derive(Debug, Serialize)]
pub struct CallSignalEvent {
    pub account_id: String,
    pub device_id: u32,
    pub conversation_id: Option<String>,
    pub call_id: String,
    pub kind: String,
    pub data: Value,
    /// Sent by one of our own devices (e.g. answered or declined there).
    pub from_me: bool,
    /// Our calls go through the relay only (`calls_relay_only`), or the server relays the calls
    /// with strangers and the caller is not in our contacts (engine/call_settings.rs): media must go through the TURN relay only
    /// (iceTransportPolicy "relay"), so the peer does not learn our IP address.
    pub relay: bool,
    /// Answer this offer without asking (engine/auto_answer.rs). Only ever true on an "offer"
    /// from someone else.
    pub auto_answer: bool,
    /// With `auto_answer`: answer with the camera on (false: the microphone only, even when the
    /// call is a video call). False whenever `auto_answer` is.
    pub auto_answer_video: bool,
    /// Where the call stands with captures (engine/call_privacy.rs): on "offer", "answer" and
    /// "protect"; null on the others.
    pub privacy: Option<CallPrivacy>,
}

fn valid_call_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Call statistics sent with a rating: a small flat object of numbers, booleans and short
/// strings (the server checks each field); anything else is left out of the rating.
fn valid_feedback_stats(v: &Value) -> bool {
    let Some(obj) = v.as_object() else { return false };
    obj.len() <= 60
        && obj.values().all(|x| match x {
            Value::Number(_) | Value::Bool(_) | Value::Null => true,
            Value::String(s) => s.len() <= 64,
            _ => false,
        })
        && serde_json::to_string(v).is_ok_and(|s| s.len() <= MAX_FEEDBACK_STATS)
}

/// The offer of a video call says so (store/calls.ts sends `{"sdp", "video", "caps"}`).
fn offer_is_video(data: &Value) -> bool {
    data.get("video").and_then(Value::as_bool).unwrap_or(false)
}

/// A "move" names a group and the call started in it.
fn valid_move(data: &Value) -> bool {
    let id = |k: &str| data.get(k).and_then(Value::as_str);
    id("group_id").is_some_and(crate::util::is_id) && id("call_id").is_some_and(valid_call_id)
}

impl Inner {
    pub async fn call_signal(self: &Rc<Self>, req: CallSignalRequest) -> Result<()> {
        if !valid_call_id(&req.call_id) || !KINDS.contains(&req.kind.as_str()) {
            return Err(CoreError::invalid("invalid call signal"));
        }
        let me = self.me()?;
        let to = if req.to_own_devices { me.clone() } else { req.account_id.clone() };
        if !req.to_own_devices && (to == me || self.is_blocked(&to)) {
            return Err(CoreError::invalid("cannot call this account"));
        }
        if req.kind == "offer" && !req.to_own_devices {
            if !self.calls_allowed() {
                return Err(CoreError::new(ErrorCode::Forbidden, "calls are turned off in settings"));
            }
            // Calling someone accepts their message request.
            if let Some(conv) = self.conversation_id_for_peer(&to)? {
                self.accept_on_send(&conv)?;
            }
        }
        // So does answering their call.
        if req.kind == "answer" && !req.to_own_devices {
            if let Some(conv) = self.conversation_id_for_peer(&to)? {
                self.accept_on_send(&conv)?;
            }
        }
        let mut data = req.data;
        // Our calls are relay-only, or the server relays the calls with strangers and the peer is
        // not our contact (a message request, someone we called without adding them): only
        // relay candidates leave, so the peer never learns our IP address. The UIs ask WebRTC
        // for relay candidates only in both cases.
        if !req.to_own_devices && (self.calls_relay_only() || self.relays_stranger(&to)) {
            match req.kind.as_str() {
                "offer" | "answer" | "reoffer" | "renegotiate" => data = call_checks::relay_only_sdp_signal(&data),
                "ice" => match call_checks::relay_only_ice_signal(&data) {
                    Some(d) => data = d,
                    None => return Ok(()),
                },
                _ => {}
            }
        }
        // A restart, a renegotiation or a move is for the device of the call in progress, never a
        // broadcast.
        if matches!(req.kind.as_str(), "reoffer" | "renegotiate" | "move" | "react" | "protect") && (req.to_own_devices || req.target_device.is_none()) {
            return Err(CoreError::invalid("a call restart needs its target device"));
        }
        if req.kind == "react" {
            data = call_checks::clean_reaction(&data).ok_or_else(|| CoreError::invalid("a reaction is one emoji"))?;
            if !self.call_burst_ok("out:react", &to, REACTIONS_PER_WINDOW, REACTION_WINDOW_MS) {
                return Err(CoreError::new(ErrorCode::RateLimited, "too many reactions"));
            }
        }
        if req.kind == "move" && !valid_move(&data) {
            return Err(CoreError::invalid("invalid call signal"));
        }
        if req.kind == "protect" {
            data = clean_protect(&data).ok_or_else(|| CoreError::invalid("invalid call signal"))?;
            // A capture is told only in a call that should have none.
            if data.get("captured").is_some()
                && (!self.call_privacy.borrow().protected(&to, &req.call_id)
                    || !self.call_burst_ok("out:captured", &to, CAPTURES_PER_WINDOW, CAPTURE_WINDOW_MS))
            {
                return Ok(());
            }
        }
        if !req.to_own_devices {
            self.call_privacy.borrow_mut().sent(&to, &req.call_id, &req.kind, &data);
        }
        if req.kind == "offer" && !req.to_own_devices {
            self.remember_call_video(&req.call_id, offer_is_video(&data));
        }
        let signal = CallSignal { call_id: req.call_id, kind: req.kind, data, target_device: req.target_device, group_id: None };
        // Stored by the server (not "online only"): a callee that is briefly offline still
        // gets the offer, and late offers turn into missed calls on arrival.
        self.send_to_account(&to, &Content::Call(signal), false).await
    }

    pub(super) async fn handle_call_signal(&self, from: &str, device: u32, sent_at: i64, mut s: CallSignal) -> Result<()> {
        // Direct file transfers travel as call signals of their own kinds (engine/file_transfers.rs).
        if s.kind.starts_with("file_") {
            return self.handle_file_signal(from, device, sent_at, s).await;
        }
        let session = self.session()?;
        if s.target_device.is_some_and(|d| d != session.account.device_id) {
            return Ok(());
        }
        if !valid_call_id(&s.call_id) || !KINDS.contains(&s.kind.as_str()) {
            return Ok(());
        }
        // Remote SDP and ICE go straight into WebRTC: only what our clients produce passes.
        match s.kind.as_str() {
            "offer" | "answer" | "reoffer" | "renegotiate" if !call_checks::valid_sdp_signal(&s.data) => return Ok(()),
            // A restart or a renegotiation names the device of the call in progress.
            "reoffer" | "renegotiate" | "move" | "react" | "protect" if s.target_device.is_none() => return Ok(()),
            "move" if !valid_move(&s.data) => return Ok(()),
            "react" => match call_checks::clean_reaction(&s.data) {
                Some(data) => s.data = data,
                None => return Ok(()),
            },
            "protect" => match clean_protect(&s.data) {
                Some(data) => s.data = data,
                None => return Ok(()),
            },
            "ice" => match call_checks::clean_ice_signal(&s.data) {
                Some(data) => s.data = data,
                None => return Ok(()),
            },
            _ => {}
        }
        let from_me = from == session.account.account_id;
        if from_me && s.kind != "hangup" && s.kind != "answer" {
            return Ok(());
        }
        // Answered on another of our devices: an offer that arrived here too late was recorded as
        // missed (below); it was not, for the call log and its badge.
        if from_me && s.kind == "answer" {
            self.call_answered_elsewhere(&s.call_id)?;
        }
        if !from_me && self.is_blocked(from) {
            return Ok(());
        }
        if !from_me && s.kind == "offer" && !self.trusts_account(from) && !self.allow_call_offer(from, &s.call_id) {
            log::warn!("dropping call offer from {from}: too many calls");
            return Ok(());
        }
        // `sent_at` is the server's receive time (never the sender's clock); none = too old.
        let Some(age) = call_checks::signal_age(now_ms(), sent_at) else { return Ok(()) };
        // Calls turned off: no ring, no history (not even a conversation with a stranger); a
        // caller still waiting learns it at once.
        if !from_me && s.kind == "offer" && !self.calls_allowed() {
            if age <= OFFER_MAX_AGE_MS {
                let reply = CallSignal {
                    call_id: s.call_id,
                    kind: "hangup".into(),
                    data: json!({ "reason": "calls_disabled" }),
                    target_device: Some(device),
                    group_id: None,
                };
                self.enqueue(&Job::Account { account_id: from.to_string(), content: Content::Call(reply) })?;
            }
            return Ok(());
        }
        let conversation_id = if from_me { None } else { Some(self.ensure_direct_conversation(from, false).await?) };
        if s.kind == "offer" {
            self.remember_call_video(&s.call_id, offer_is_video(&s.data));
        }
        if s.kind == "offer" && age > OFFER_MAX_AGE_MS {
            if let Some(conv) = &conversation_id {
                self.record_call_message(conv, &s.call_id, from, "missed", 0, sent_at)?;
            }
            return Ok(());
        }
        if age > SIGNAL_MAX_AGE_MS || (s.kind == "react" && age > REACTION_MAX_AGE_MS) {
            return Ok(());
        }
        // Auto-answer, decided once for this offer: `Some(video)` when the device answers it by
        // itself. Such a call is not silenced below (it still has to ring at all).
        let auto_answer = if !from_me && s.kind == "offer" { self.auto_answer_offer(from) } else { None };
        if s.kind == "react" && !self.call_burst_ok("react", &format!("{from}:{device}"), REACTIONS_PER_WINDOW, REACTION_WINDOW_MS) {
            return Ok(());
        }
        // Message request: the first calls ring (STRANGER_CALLS), relayed, so that someone new
        // can reach us by calling (unless only accepted chats may ring). After them the call
        // does not ring: the caller learns it needs permission (no `ringing`/`busy` that would tell it more), and other signals
        // from it mean nothing to us. With do-not-disturb on nothing rings and none is used up
        // (unless the call is answered by itself).
        let request = conversation_id.as_deref().filter(|c| !self.conversation_accepted_id(c));
        let rings = match s.kind.as_str() {
            _ if request.is_none() => true,
            // Calls from accepted chats only: a stranger's offer never rings and uses up nothing.
            // The account owner's choice, so it also wins over this device's open line.
            "offer" if self.calls_from_accepted_only() => false,
            // Open line (engine/open_line.rs): every call rings. The first ones are still
            // counted, so that with the open line turned off later the caller is where the usual
            // rule would have left them. Do not disturb and the like are handled below, as for
            // an accepted chat: a missed call, and no `need_permission` to the caller.
            "offer" if self.open_line() => {
                if auto_answer.is_some() || !self.call_silenced(None) {
                    self.stranger_call_rings(from, &s.call_id);
                }
                true
            }
            "offer" => (auto_answer.is_some() || !self.call_silenced(None)) && self.stranger_call_rings(from, &s.call_id),
            _ if self.open_line() => true,
            _ => self.stranger_calls(from).iter().any(|c| *c == s.call_id),
        };
        if let Some(conv) = request.filter(|_| !rings) {
            if s.kind == "offer" {
                self.record_call_message(conv, &s.call_id, from, "missed", 0, sent_at)?;
                let reply = CallSignal {
                    call_id: s.call_id,
                    kind: "hangup".into(),
                    data: json!({ "reason": "need_permission" }),
                    target_device: Some(device),
                    group_id: None,
                };
                self.enqueue(&Job::Account { account_id: from.to_string(), content: Content::Call(reply) })?;
            }
            return Ok(());
        }
        // Do not disturb, a notification profile that does not allow the chat, or a muted chat
        // whose calls do not ring (engine/chat_alerts.rs): a missed call, nothing rings. Not for
        // a call answered by itself: the device was set up to answer it.
        if s.kind == "offer" && !from_me && auto_answer.is_none() && self.call_silenced(conversation_id.as_deref()) {
            if let Some(conv) = &conversation_id {
                self.record_call_message(conv, &s.call_id, from, "missed", 0, sent_at)?;
            }
            return Ok(());
        }
        let mut privacy = None;
        if !from_me {
            let protected = self.call_privacy.borrow().protected(from, &s.call_id);
            if s.data.get("captured").is_some()
                && s.kind == "protect"
                && (!protected || !self.call_burst_ok("captured", &format!("{from}:{device}"), CAPTURES_PER_WINDOW, CAPTURE_WINDOW_MS))
            {
                return Ok(());
            }
            privacy = self.call_privacy.borrow_mut().received(from, device, &s.call_id, &s.kind, &s.data);
            // From a device the call is not with.
            if s.kind == "protect" && privacy.is_none() {
                return Ok(());
            }
        }
        let relay = !from_me && (self.calls_relay_only() || self.relays_stranger(from));
        self.emit(
            "call_signal",
            &CallSignalEvent {
                account_id: from.to_string(),
                device_id: device,
                conversation_id,
                call_id: s.call_id,
                kind: s.kind,
                data: s.data,
                from_me,
                relay,
                auto_answer: auto_answer.is_some(),
                auto_answer_video: auto_answer.unwrap_or(false),
                privacy,
            },
        );
        Ok(())
    }

    /// The calls of `from` that rang while its conversation was not accepted (their ids).
    fn stranger_calls(&self, from: &str) -> Vec<String> {
        self.db.borrow().kv_get_json(&format!("stranger_calls:{from}")).ok().flatten().unwrap_or_default()
    }

    /// Whether this call of a stranger rings: one of its first STRANGER_CALLS (counted here),
    /// or one already counted (a repeated offer).
    fn stranger_call_rings(&self, from: &str, call_id: &str) -> bool {
        let mut calls = self.stranger_calls(from);
        if calls.iter().any(|c| c == call_id) {
            return true;
        }
        if calls.len() >= STRANGER_CALLS {
            return false;
        }
        calls.push(call_id.to_string());
        self.db.borrow().kv_set_json(&format!("stranger_calls:{from}"), &calls).is_ok()
    }

    /// Counts a new call from `from` (a stranger); false when it exceeds the per-caller limit.
    /// A repeated offer for a call already counted is let through.
    pub(super) fn allow_call_offer(&self, from: &str, call_id: &str) -> bool {
        let now = now_ms();
        let mut offers = self.call_offers.borrow_mut();
        offers.retain(|_, calls| {
            calls.retain(|(_, t)| now - t < OFFER_WINDOW_MS);
            !calls.is_empty()
        });
        let calls = offers.entry(from.to_string()).or_default();
        if calls.iter().any(|(id, _)| id == call_id) {
            return true;
        }
        if calls.len() >= OFFERS_PER_WINDOW {
            return false;
        }
        calls.push((call_id.to_string(), now));
        true
    }

    pub fn record_call(&self, req: RecordCallRequest) -> Result<()> {
        if !valid_call_id(&req.call_id) || !STATUSES.contains(&req.status.as_str()) {
            return Err(CoreError::invalid("invalid call record"));
        }
        self.conversation_row(&req.conversation_id)?;
        let video = req.video.unwrap_or_else(|| self.call_video.borrow().get(&req.call_id).copied().unwrap_or(false));
        let mut req = req;
        req.duration_ms = req.duration_ms.max(0);
        let dropped = req.dropped && req.status == "answered";
        self.record_call_message_as(&req.conversation_id, &req.call_id, &req.caller_account_id, &req.status, req.duration_ms, req.started_at, video, dropped)
    }

    /// Whether the offer of a call says video (`{"video": true}`, store/calls.ts).
    pub(super) fn remember_call_video(&self, call_id: &str, video: bool) {
        let mut calls = self.call_video.borrow_mut();
        // Only the calls of the last moments matter: the record follows the call's end.
        if calls.len() >= 64 {
            calls.clear();
        }
        calls.insert(call_id.to_string(), video);
    }

    fn record_call_message(&self, conv: &str, call_id: &str, caller: &str, status: &str, duration_ms: i64, at: i64) -> Result<()> {
        let video = self.call_video.borrow().get(call_id).copied().unwrap_or(false);
        self.record_call_message_as(conv, call_id, caller, status, duration_ms, at, video, false)
    }

    /// Call history entry in the conversation (one per call; later records are ignored). In a
    /// chat with disappearing messages it disappears too, the chat's timer after it was
    /// recorded: a call is part of the conversation like a message. The call log
    /// (engine/call_log.rs) is made of these entries; a call from before the log was cleared
    /// (on any of our devices) is not recorded again. A new missed call is announced
    /// (`missed_call`) for the apps' notification. `dropped`: see RecordCallRequest.
    #[allow(clippy::too_many_arguments)]
    fn record_call_message_as(&self, conv: &str, call_id: &str, caller: &str, status: &str, duration_ms: i64, at: i64, video: bool, dropped: bool) -> Result<()> {
        if at <= self.call_log_cleared_at() {
            return Ok(());
        }
        let id = format!("call-{call_id}");
        let fresh = self.message_row(&format!("sys-{id}"))?.is_none();
        let mut value = json!({ "status": status, "duration_ms": duration_ms, "video": video });
        // An answered call whose connection was lost ("Call dropped"); only when true, so
        // older versions show it as answered.
        if dropped {
            value["dropped"] = Value::Bool(true);
        }
        let value = value.to_string();
        let row = self.conversation_row(conv)?;
        self.insert_system_message_expiring(conv, "call", Some(caller.to_string()), vec![], Some(value), Some(id), at, row.disappearing_seconds)?;
        if fresh {
            let me = self.me().unwrap_or_default();
            if status == "missed" && caller != me && row.kind == "direct" {
                self.emit(
                    "missed_call",
                    &json!({ "conversation_id": conv, "account_id": caller, "call_id": call_id, "video": video, "at": at }),
                );
            }
            self.emit_call_log();
        }
        Ok(())
    }

    /// A call this device recorded as missed (its offer came too late) was answered on another
    /// of our devices: the entry says answered (no duration known here).
    pub(super) fn call_answered_elsewhere(&self, call_id: &str) -> Result<()> {
        if !valid_call_id(call_id) {
            return Ok(());
        }
        let id = format!("sys-call-{call_id}");
        let Some(row) = self.message_row(&id)? else { return Ok(()) };
        let Some(mut system) = row.system.filter(|s| s.kind == "call") else { return Ok(()) };
        let mut value: Value = system.value.as_deref().and_then(|v| serde_json::from_str(v).ok()).unwrap_or_else(|| json!({}));
        if value.get("status").and_then(Value::as_str) != Some("missed") {
            return Ok(());
        }
        value["status"] = json!("answered");
        system.value = Some(value.to_string());
        self.db.borrow().conn.execute(
            "UPDATE messages SET system_json = ?2 WHERE id = ?1",
            rusqlite::params![id, serde_json::to_string(&system)?],
        )?;
        self.emit_message(&id, false);
        self.vault_put_message(&id);
        self.emit_call_log();
        Ok(())
    }

    /// Sends the rating of a call. The server keeps only the day's totals: it does not record
    /// which account rated, nor which call. Nothing about the call itself is sent.
    pub async fn send_call_feedback(&self, req: CallFeedbackRequest) -> Result<()> {
        if !(1..=5).contains(&req.stars) {
            return Err(CoreError::invalid("stars must be 1 to 5"));
        }
        let s = self.session()?;
        let version = req.version.filter(|v| crate::model::is_plain_version(v));
        let mut body = json!({ "stars": req.stars, "video": req.video, "issues": req.issues, "version": version });
        // Nothing read yet from this server: the layout every server of the last versions takes.
        let accepted = self.db.borrow().kv_get_json::<i64>("call_stats_version")?.unwrap_or(2);
        let stats = req.stats.filter(valid_feedback_stats).map(|x| feedback_stats_for(x, accepted));
        let older = stats.as_ref().and_then(feedback_stats_v1);
        if let Some(stats) = stats {
            body["stats"] = stats;
        }
        match (s.api.post::<_, Value>("/v1/calls/feedback", &body).await, older) {
            // A server from before the second layout refuses its fields (400): once more, the
            // same rating with only the first layout's.
            (Err(e), Some(older)) if e.code == ErrorCode::InvalidInput => {
                body["stats"] = older;
                s.api.post::<_, Value>("/v1/calls/feedback", &body).await.map(|_| ())
            }
            (r, _) => r.map(|_| ()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Core, CoreConfig, EventSink};
    use std::sync::Arc;

    struct NoEvents;
    impl EventSink for NoEvents {
        fn emit(&self, _: &str, _: Value) {}
    }

    /// A call entry in a chat with disappearing messages gets the chat's deadline; in a chat
    /// without a timer it stays.
    #[tokio::test]
    async fn call_entries_disappear_with_the_chat() {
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
            i.db.borrow().conn.execute_batch(
                "INSERT INTO conversations (id, kind, created_at, updated_at, disappearing_seconds) VALUES
                    ('timed', 'direct', 0, 0, 21600), ('plain', 'direct', 0, 0, 0);",
            )?;
            let record = |conv: &str, call: &str| RecordCallRequest {
                conversation_id: conv.into(),
                call_id: call.into(),
                caller_account_id: "11111111-1111-4111-8111-111111111111".into(),
                status: "missed".into(),
                duration_ms: 0,
                started_at: now_ms(),
                dropped: false,
                video: None,
            };
            let before = now_ms();
            i.record_call(record("timed", "aaaa-1"))?;
            i.record_call(record("plain", "bbbb-2"))?;
            let timed = i.message_row("sys-call-aaaa-1")?.expect("timed entry");
            let at = timed.expires_at.expect("a deadline in a timed chat");
            assert!(at >= before + 21_600_000 && at <= now_ms() + 21_600_000, "the chat's 6 h from now");
            assert_eq!(timed.expires_in, 21_600);
            assert!(timed.is_disappearing(), "so it is never backed up to the vault");
            let plain = i.message_row("sys-call-bbbb-2")?.expect("plain entry");
            assert_eq!((plain.expires_at, plain.expires_in), (None, 0));
            Ok(())
        })
        .await
        .unwrap();
    }

    /// A dropped call keeps `dropped` in its entry; an ordinary one does not have the field.
    #[tokio::test]
    async fn dropped_calls_are_marked() {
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
            i.db.borrow().conn.execute_batch("INSERT INTO conversations (id, kind, created_at, updated_at) VALUES ('c', 'direct', 0, 0);")?;
            let record = |call: &str, status: &str, dropped: bool| RecordCallRequest {
                conversation_id: "c".into(),
                call_id: call.into(),
                caller_account_id: "11111111-1111-4111-8111-111111111111".into(),
                status: status.into(),
                duration_ms: 65_000,
                started_at: now_ms(),
                dropped,
                video: None,
            };
            i.record_call(record("aaaa-1", "answered", true))?;
            i.record_call(record("bbbb-2", "answered", false))?;
            // Only an answered call can drop.
            i.record_call(record("cccc-3", "failed", true))?;
            let value = |id: &str| -> Value { serde_json::from_str(i.message_row(id).unwrap().unwrap().system.unwrap().value.as_deref().unwrap()).unwrap() };
            assert_eq!(value("sys-call-aaaa-1")["dropped"], true);
            assert!(value("sys-call-bbbb-2").get("dropped").is_none());
            assert!(value("sys-call-cccc-3").get("dropped").is_none());
            Ok(())
        })
        .await
        .unwrap();
    }

    /// A call the peer asks to keep out of captures: what the apps are told, one capture notice
    /// at a time. It can continue as a group call (which the apps enter protected).
    #[tokio::test]
    async fn protected_calls() {
        use crate::engine::auto_answer::tests::{audio_offer, setup, start, Events, FRIEND};
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = start(events.clone(), &dir);
        core.run(|i| async move {
            setup(&i).await?;
            let signal = |kind: &str, data: Value| CallSignal { call_id: "c-1".into(), kind: kind.into(), data, target_device: Some(1), group_id: None };
            let captured = || signal("protect", json!({ "captured": "screenshot" }));
            let moved = json!({ "group_id": "00000000-0000-4000-8000-0000000000aa", "call_id": "g-1" });

            i.handle_call_signal(FRIEND, 1, now_ms(), signal("offer", json!({ "sdp": audio_offer(), "caps": ["camera", "no_capture"] }))).await?;
            let ev = events.take("call_signal");
            assert_eq!(ev[0]["privacy"], json!({ "asked_by_me": false, "asked_by_peer": false, "peer_can": true }));
            // Nobody asked: a capture is nobody's business.
            i.handle_call_signal(FRIEND, 1, now_ms(), captured()).await?;
            assert!(events.take("call_signal").is_empty());

            i.handle_call_signal(FRIEND, 1, now_ms(), signal("protect", json!({ "on": true }))).await?;
            let ev = events.take("call_signal");
            assert_eq!((ev[0]["kind"].as_str(), ev[0]["privacy"]["asked_by_peer"].as_bool()), (Some("protect"), Some(true)));
            // Only from the device of the call, and never a broadcast.
            i.handle_call_signal(FRIEND, 2, now_ms(), signal("protect", json!({ "on": true }))).await?;
            let mut broadcast = signal("protect", json!({ "on": true }));
            broadcast.target_device = None;
            i.handle_call_signal(FRIEND, 1, now_ms(), broadcast).await?;
            assert!(events.take("call_signal").is_empty());

            i.handle_call_signal(FRIEND, 1, now_ms(), captured()).await?;
            i.handle_call_signal(FRIEND, 1, now_ms(), captured()).await?;
            let ev = events.take("call_signal");
            assert_eq!(ev.len(), 1, "a burst is one notice");
            assert_eq!(ev[0]["data"], json!({ "captured": "screenshot" }));

            i.handle_call_signal(FRIEND, 1, now_ms(), signal("move", moved.clone())).await?;
            assert_eq!(events.take("call_signal")[0]["kind"], "move");
            let req = |kind: &str, data: Value, target: Option<u32>| CallSignalRequest {
                account_id: FRIEND.into(),
                call_id: "c-1".into(),
                kind: kind.into(),
                data,
                target_device: target,
                to_own_devices: false,
            };
            // Ours is not refused either: it gets as far as the network (there is no server here).
            assert_eq!(i.call_signal(req("move", moved, Some(1))).await.unwrap_err().code, ErrorCode::Network);
            for (data, target) in [(json!({ "on": false }), Some(1)), (json!({ "on": true }), None)] {
                assert_eq!(i.call_signal(req("protect", data, target)).await.unwrap_err().code, ErrorCode::InvalidInput);
            }

            i.handle_call_signal(FRIEND, 1, now_ms(), signal("hangup", json!({}))).await?;
            assert!(!i.call_privacy.borrow().protected(FRIEND, "c-1"));
            Ok(())
        })
        .await
        .unwrap();
    }

    #[test]
    fn feedback_stats_are_small_and_flat() {
        assert!(valid_feedback_stats(&json!({"v": 1, "rtt_p50": 80, "relayed": true, "audio_codec": "opus", "video_codec": null})));
        assert!(!valid_feedback_stats(&json!([1, 2])));
        assert!(!valid_feedback_stats(&json!({"nested": {"a": 1}})));
        assert!(valid_feedback_stats(&json!({"v": 2, "device": "Pixel 8 Pro", "os": "Android 14"})));
        assert!(!valid_feedback_stats(&json!({"device": "x".repeat(65)})));
        let many: serde_json::Map<String, Value> = (0..61).map(|n| (format!("k{n}"), json!(n))).collect();
        assert!(!valid_feedback_stats(&Value::Object(many)));
    }

    /// The fields of layout 3 go only to a server that says it takes them.
    #[test]
    fn feedback_stats_follow_what_the_server_takes() {
        let mut v3 = json!({"v": 3, "duration_s": 30, "role": "callee", "device": "Pixel 8"});
        for k in FEEDBACK_STATS_V3 {
            v3[*k] = json!(1);
        }
        assert_eq!(feedback_stats_for(v3.clone(), 3), v3);
        assert_eq!(feedback_stats_for(v3.clone(), 4), v3);
        let v2 = json!({"v": 2, "duration_s": 30, "role": "callee", "device": "Pixel 8"});
        assert_eq!(feedback_stats_for(v3.clone(), 2), v2);
        assert_eq!(feedback_stats_for(v2.clone(), 2), v2);
        assert_eq!(feedback_stats_for(v2.clone(), 3), v2);
        assert_eq!(feedback_stats_v1(&v3), Some(json!({"v": 1, "duration_s": 30})));
    }

    /// For a server from before layout 2: the same statistics with only the first layout's
    /// fields; nothing to retry when they already are in it.
    #[test]
    fn feedback_stats_fall_back_to_the_first_layout() {
        let v2 = json!({"v": 2, "duration_s": 30, "rtt_p50": 80, "relayed": true, "end": "dropped", "role": "caller",
            "setup_ms": 2400, "path": "relay", "relay_proto": "udp", "net": "wifi", "device": "Pixel 8", "os": "Android 14"});
        assert_eq!(feedback_stats_v1(&v2), Some(json!({"v": 1, "duration_s": 30, "rtt_p50": 80, "relayed": true, "end": "dropped"})));
        assert_eq!(feedback_stats_v1(&json!({"v": 1, "rtt_p50": 80})), None);
        assert_eq!(feedback_stats_v1(&json!([1])), None);
    }
}
