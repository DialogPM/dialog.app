//! Calls without captures: either side of a one-to-one call can ask that the call is kept out of
//! screenshots and screen recordings, on both sides.
//!
//! On the wire (inside the end-to-end encrypted call signals, engine/calls.rs):
//! * `caps` of the offer / answer names [`CAP`] when the device can keep the call out of captures
//!   while it lasts. A device that does not say so (an older version, a browser, Linux) cannot.
//! * `protect: true` in the offer / answer asks from the start of the call.
//! * the signal "protect" `{"on": true}` asks during the call, and `{"captured": "screenshot" |
//!   "recording"}` tells the other side that a capture was seen on this device all the same.
//!   A version from before this drops the signal and ignores the fields.
//!
//! There is no way to take a request back: once either side asked, the call is protected until
//! it ends. When it continues as a group call ("move") that call is protected too: the apps
//! enter it with `carry` (engine/group_calls.rs, which has the group's side of all this).
//!
//! The state of each call is kept here and goes with its `call_signal` events (`privacy`); the
//! apps enforce it (FLAG_SECURE on Android, the capture-hiding layer on iOS, the window's content
//! protection on macOS and Windows), whatever the user's own "Block screenshots" setting says.

use serde::Serialize;
use serde_json::{json, Value};

use super::screen_capture::KINDS as CAPTURE_KINDS;

/// In `caps`: this device can keep the call out of captures.
pub const CAP: &str = "no_capture";
/// In `caps` of a group call's presence: this app asks its user before they are recorded.
pub const CONSENT_CAP: &str = "consent";
/// Calls remembered at once; the oldest that was never answered goes first.
const MAX_CALLS: usize = 64;
/// More entries than this in `caps` is not something our apps send.
const MAX_CAPS: usize = 16;

/// Where a call stands, as the apps get it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CallPrivacy {
    /// We asked for a call without captures.
    pub asked_by_me: bool,
    /// The other side asked.
    pub asked_by_peer: bool,
    /// The other side's device can enforce it; null until its offer / answer said.
    pub peer_can: Option<bool>,
}

impl CallPrivacy {
    pub fn protected(&self) -> bool {
        self.asked_by_me || self.asked_by_peer
    }
}

#[derive(Debug)]
struct Entry {
    peer: String,
    call_id: String,
    /// The peer's device in the call (known from its offer / first answer).
    device: Option<u32>,
    answered: bool,
    state: CallPrivacy,
}

/// The one-to-one calls of this session.
#[derive(Debug, Default)]
pub struct CallPrivacies(Vec<Entry>);

pub(super) fn has_cap(data: &Value, cap: &str) -> bool {
    data.get("caps").and_then(Value::as_array).is_some_and(|c| c.len() <= MAX_CAPS && c.iter().any(|v| v.as_str() == Some(cap)))
}

pub(super) fn can(data: &Value) -> bool {
    has_cap(data, CAP)
}

pub(super) fn asks(data: &Value) -> bool {
    data.get("protect").and_then(Value::as_bool) == Some(true)
}

/// `data` of a "protect" signal reduced to one of its two forms; `None` for anything else.
pub fn clean_protect(data: &Value) -> Option<Value> {
    if data.get("on").and_then(Value::as_bool) == Some(true) {
        return Some(json!({ "on": true }));
    }
    let kind = data.get("captured")?.as_str()?;
    CAPTURE_KINDS.contains(&kind).then(|| json!({ "captured": kind }))
}

impl CallPrivacies {
    fn find(&mut self, peer: &str, call_id: &str) -> Option<&mut Entry> {
        self.0.iter_mut().find(|e| e.peer == peer && e.call_id == call_id)
    }

    fn add(&mut self, peer: &str, call_id: &str, device: Option<u32>, state: CallPrivacy) {
        if self.find(peer, call_id).is_some() {
            return;
        }
        if self.0.len() >= MAX_CALLS {
            // A flood of offers must not push out the call in progress.
            let oldest = self.0.iter().position(|e| !e.answered).unwrap_or(0);
            self.0.remove(oldest);
        }
        self.0.push(Entry { peer: peer.into(), call_id: call_id.into(), device, answered: false, state });
    }

    fn remove(&mut self, peer: &str, call_id: &str) {
        self.0.retain(|e| e.peer != peer || e.call_id != call_id);
    }

    /// A signal of ours to `peer` (not to our own devices).
    pub fn sent(&mut self, peer: &str, call_id: &str, kind: &str, data: &Value) {
        match kind {
            "offer" => self.add(peer, call_id, None, CallPrivacy { asked_by_me: asks(data), ..Default::default() }),
            "hangup" | "busy" => self.remove(peer, call_id),
            "answer" | "protect" => {
                let Some(e) = self.find(peer, call_id) else { return };
                e.answered |= kind == "answer";
                e.state.asked_by_me |= if kind == "answer" { asks(data) } else { data["on"] == true };
            }
            _ => {}
        }
    }

    /// A signal of `peer`; the state to pass on with it for the kinds that can change it. The
    /// answers to a restart or a renegotiation carry no `caps`: only the first one counts.
    pub fn received(&mut self, peer: &str, device: u32, call_id: &str, kind: &str, data: &Value) -> Option<CallPrivacy> {
        if kind == "offer" {
            self.add(peer, call_id, Some(device), CallPrivacy { asked_by_me: false, asked_by_peer: asks(data), peer_can: Some(can(data)) });
            return self.find(peer, call_id).map(|e| e.state);
        }
        let e = self.find(peer, call_id)?;
        // Once it is known which device the call is with, the others have no say.
        if e.device.is_some_and(|d| d != device) {
            return None;
        }
        match kind {
            "answer" => {
                if e.device.is_none() {
                    e.device = Some(device);
                    e.answered = true;
                    e.state.peer_can = Some(can(data));
                    e.state.asked_by_peer |= asks(data);
                }
                Some(e.state)
            }
            "protect" => {
                // Before the answer there is no device to take it from.
                e.device?;
                e.state.asked_by_peer |= data["on"] == true;
                Some(e.state)
            }
            "hangup" | "busy" => {
                self.remove(peer, call_id);
                None
            }
            _ => None,
        }
    }

    /// Either side asked for this call to be kept out of captures.
    pub fn protected(&self, peer: &str, call_id: &str) -> bool {
        self.0.iter().any(|e| e.peer == peer && e.call_id == call_id && e.state.protected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "peer";

    fn caps(can: bool, protect: bool) -> Value {
        let mut v = json!({ "sdp": "v=0", "caps": if can { vec!["camera", CAP] } else { vec!["camera"] } });
        if protect {
            v["protect"] = json!(true);
        }
        v
    }

    fn outgoing(answer: &Value) -> (CallPrivacies, CallPrivacy) {
        let mut c = CallPrivacies::default();
        c.sent(P, "c", "offer", &caps(true, false));
        let s = c.received(P, 2, "c", "answer", answer).unwrap();
        (c, s)
    }

    #[test]
    fn a_peer_that_can_a_peer_that_cannot_and_an_old_one() {
        assert_eq!(outgoing(&caps(true, false)).1.peer_can, Some(true));
        assert_eq!(outgoing(&caps(false, false)).1.peer_can, Some(false));
        // An older version: no `caps` at all, and values that are not ours.
        for old in [json!({ "sdp": "v=0" }), json!({ "caps": "no_capture" }), json!({ "caps": vec![CAP; 17] }), Value::Null] {
            let (mut c, s) = outgoing(&old);
            assert_eq!((s.peer_can, s.protected()), (Some(false), false));
            // Asking still protects our side.
            c.sent(P, "c", "protect", &json!({ "on": true }));
            assert!(c.protected(P, "c"));
        }
        // An offer says it before the call is answered.
        let mut c = CallPrivacies::default();
        let s = c.received(P, 2, "c", "offer", &caps(true, true)).unwrap();
        assert_eq!(s, CallPrivacy { asked_by_me: false, asked_by_peer: true, peer_can: Some(true) });
    }

    #[test]
    fn both_ask_at_once() {
        let (mut c, _) = outgoing(&caps(true, false));
        c.sent(P, "c", "protect", &json!({ "on": true }));
        let s = c.received(P, 2, "c", "protect", &json!({ "on": true })).unwrap();
        assert_eq!(s, CallPrivacy { asked_by_me: true, asked_by_peer: true, peer_can: Some(true) });
        // From the start, in the offer and in the answer.
        let mut c = CallPrivacies::default();
        c.sent(P, "c", "offer", &caps(true, true));
        let s = c.received(P, 2, "c", "answer", &caps(true, true)).unwrap();
        assert!(s.asked_by_me && s.asked_by_peer);
    }

    #[test]
    fn it_stays_until_the_call_ends() {
        let (mut c, _) = outgoing(&caps(true, false));
        c.received(P, 2, "c", "protect", &json!({ "on": true }));
        // Nothing the peer sends takes it back: not another request, not the answer to a restart.
        for (kind, data) in [("protect", json!({ "on": false })), ("answer", json!({ "sdp": "v=0" })), ("offer", caps(false, false)), ("media", json!({}))] {
            c.received(P, 2, "c", kind, &data);
            assert!(c.protected(P, "c"), "{kind}");
        }
        assert_eq!(c.received(P, 2, "c", "answer", &json!({ "sdp": "v=0" })).unwrap().peer_can, Some(true));
        // Another device of the peer, or another account that knows the call id, changes nothing.
        assert_eq!(c.received(P, 3, "c", "hangup", &Value::Null), None);
        assert_eq!(c.received("other", 2, "c", "hangup", &Value::Null), None);
        assert!(c.protected(P, "c") && !c.protected("other", "c"));
        c.received(P, 2, "c", "hangup", &Value::Null);
        assert!(!c.protected(P, "c"));

        let (mut c, _) = outgoing(&caps(true, true));
        c.sent(P, "c", "hangup", &Value::Null);
        assert!(!c.protected(P, "c"));
    }

    #[test]
    fn a_flood_of_offers_keeps_the_call_in_progress() {
        let (mut c, _) = outgoing(&caps(true, true));
        for n in 0..200 {
            c.received("flood", 1, &format!("f-{n}"), "offer", &caps(true, false));
        }
        assert!(c.protected(P, "c"));
        assert_eq!(c.0.len(), MAX_CALLS);
    }

    #[test]
    fn protect_signals_are_checked() {
        assert_eq!(clean_protect(&json!({ "on": true, "x": 1 })), Some(json!({ "on": true })));
        for k in CAPTURE_KINDS {
            assert_eq!(clean_protect(&json!({ "captured": k })), Some(json!({ "captured": k })));
        }
        for bad in [json!({}), json!({ "on": false }), json!({ "on": 1 }), json!({ "captured": "photo" }), json!({ "captured": true }), Value::Null] {
            assert_eq!(clean_protect(&bad), None, "{bad}");
        }
    }
}
