//! Live location: a location message whose position moves for a chosen time (15 min, 1 h or
//! 8 h), in a direct chat or a group, end-to-end encrypted like any message.
//!
//! Wire (content.rs):
//! * The start is an ordinary location message (`DataMessage.location`: the first position)
//!   with `live_location: {until}`. Its `body` is a note for apps that do not know live
//!   locations: they show the first position as an ordinary location with that note. Apps that
//!   know them drop the note.
//! * A new position, and the end, are modifications of that message (`live_update`, no body:
//!   older apps drop them, as they drop poll votes).
//!
//! Rules (the same on every device):
//! * Only the author of the live location moves or stops it; anything from anyone else is
//!   ignored (in groups the receiving side also drops everything from non-members).
//! * The position shown is the latest one by the sender's timestamp (then message id), in
//!   whatever order updates arrive. Only that one is kept: in the message's own location, over
//!   the previous one. No history of positions is stored anywhere.
//! * It ends when the sender stops it (from any of their devices) or at `until`. After the end
//!   nothing changes it any more: a late update, or one stamped after `until`, is ignored. At
//!   the end the position is removed everywhere, unless the sender stopped it choosing to leave
//!   the last position in the chat (then it stays as an ordinary location).
//! * A stop that arrives before its live location is held (a day at most), so the live
//!   location arrives already ended. Positions that arrive before it are dropped (the next one
//!   will do).
//! * Only the device that started it sends positions (the apps feed this device's position
//!   with `live_location_update`); our other devices show it and can stop it.
//! * Positions are throttled here, for every app alike (`should_send`): at most one every
//!   `MIN_INTERVAL_MS`, and only after moving `MIN_DISTANCE_M`, or after `KEEPALIVE_MS` (so
//!   that "updated N min ago" stays true while standing still). A queued position not yet sent
//!   is replaced by the newer one, never sent after it.
//! * The vault (engine/vault.rs) gets the live location without any position while it runs
//!   and when it ended without keeping one: a device linked later learns that there was one, not
//!   where. Updates never touch the vault.
//!
//! The server sees what it sees for any message: one encrypted message per update and
//! recipient device; the throttle keeps that small (a phone standing still sends one every
//! five minutes).

use std::rc::Rc;

use rusqlite::{params, OptionalExtension};

use super::messages::NewMessage;
use super::send::Job;
use super::Inner;
use crate::content::{DataMessage, LiveLocation, LiveUpdate};
use crate::error::{CoreError, Result};
use crate::model::{ActiveLiveLocation, LiveLocationStartRequest, LiveLocationView, Location, Message};
use crate::util::{new_id, now_ms};

/// How long a live location may run (seconds): 15 min, 1 h, 8 h.
pub const DURATION_CHOICES: [i64; 3] = [15 * 60, 3600, 8 * 3600];
const MAX_DURATION_MS: i64 = 8 * 3600 * 1000;
/// Throttle of the positions sent (`should_send`).
pub const MIN_INTERVAL_MS: i64 = 10_000;
pub const MIN_DISTANCE_M: f64 = 30.0;
pub const KEEPALIVE_MS: i64 = 5 * 60 * 1000;
/// A stop held for a live location that has not arrived: kept this long, this many per chat.
const PENDING_TTL_MS: i64 = 24 * 3600 * 1000;
const MAX_PENDING_PER_CONVERSATION: i64 = 50;
/// What apps that do not know live locations show with the first position.
pub const LIVE_NOTICE: &str = "📍 Live location (this app shows only where it started; update the app to follow it)";

/// Distance in metres between two points (haversine).
pub fn distance_m(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la1, la2) = (a.0.to_radians(), b.0.to_radians());
    let dlat = la2 - la1;
    let dlng = (b.1 - a.1).to_radians();
    let h = (dlat / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (dlng / 2.0).sin().powi(2);
    2.0 * 6_371_000.0 * h.sqrt().asin()
}

/// Whether a new position is worth sending, from the last one sent (`(lat, lng, at)`, our own
/// clock) and now.
pub fn should_send(last: Option<(f64, f64, i64)>, lat: f64, lng: f64, now: i64) -> bool {
    let Some((plat, plng, at)) = last else { return true };
    let elapsed = now.saturating_sub(at);
    if elapsed < MIN_INTERVAL_MS {
        return false;
    }
    elapsed >= KEEPALIVE_MS || distance_m((plat, plng), (lat, lng)) >= MIN_DISTANCE_M
}

fn valid_point(lat: f64, lng: f64) -> bool {
    lat.is_finite() && lng.is_finite() && lat.abs() <= 90.0 && lng.abs() <= 180.0
}

fn clean_accuracy(a: Option<f64>) -> Option<f64> {
    a.filter(|a| a.is_finite() && *a >= 0.0 && *a <= 100_000.0).map(|a| a.round())
}

/// The state of a live location, from which every change is decided (`apply`, `expire`).
#[derive(Debug, Clone, PartialEq)]
pub struct LiveState {
    pub sender: String,
    pub until: i64,
    /// The sender's timestamp and message id of the position shown.
    pub last_at: i64,
    pub last_id: String,
    /// A position is shown (false once it ended without keeping it).
    pub has_position: bool,
    pub ended_at: Option<i64>,
    pub keep_last: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Ignored,
    /// A newer position: show it.
    Moved,
    /// It ended (the position goes unless `keep_last`).
    Ended,
}

/// Applies an update from `from` (message `id`, stamped `at` by its sender).
pub fn apply(s: &mut LiveState, from: &str, id: &str, at: i64, u: &LiveUpdate) -> Change {
    if from != s.sender || s.ended_at.is_some() {
        return Change::Ignored;
    }
    if u.stop {
        s.ended_at = Some(at.min(s.until));
        s.keep_last = u.keep_last && s.has_position;
        s.has_position = s.keep_last;
        return Change::Ended;
    }
    let (Some(_), Some(_)) = (u.lat, u.lng) else { return Change::Ignored };
    if at > s.until || (at, id) <= (s.last_at, s.last_id.as_str()) {
        return Change::Ignored;
    }
    s.last_at = at;
    s.last_id = id.to_string();
    s.has_position = true;
    Change::Moved
}

/// Ends it at `until` once that is past (the position goes). Returns whether it changed.
pub fn expire(s: &mut LiveState, now: i64) -> bool {
    if s.ended_at.is_some() || now < s.until {
        return false;
    }
    s.ended_at = Some(s.until);
    s.keep_last = false;
    s.has_position = false;
    true
}

/// Receive-side limits (engine/receive.rs `limit_incoming`, after the location was checked).
/// A start that does not hold stays an ordinary location (with its note); a malformed update
/// drops the message (returns false).
pub(super) fn limit_live_fields(dm: &mut DataMessage) -> bool {
    if let Some(l) = dm.live_location.as_mut() {
        let ok = dm.location.is_some()
            && dm.attachments.is_empty()
            && !dm.view_once
            && dm.poll.is_none()
            && dm.prompt.is_none()
            && dm.contacts.is_empty()
            && !dm.forwarded
            && l.until > dm.sent_at
            && l.until <= dm.sent_at.saturating_add(MAX_DURATION_MS + 60_000);
        if ok {
            l.accuracy = clean_accuracy(l.accuracy);
            dm.body = None;
            dm.mentions.clear();
            dm.everyone = None;
            if let Some(loc) = dm.location.as_mut() {
                loc.name = None;
                loc.address = None;
            }
        } else {
            dm.live_location = None;
        }
    }
    if let Some(u) = dm.live_update.as_mut() {
        if !crate::util::is_id(&u.target_id) || dm.body.is_some() || !dm.attachments.is_empty() || dm.location.is_some() {
            return false;
        }
        u.accuracy = clean_accuracy(u.accuracy);
        match (u.lat, u.lng) {
            (Some(lat), Some(lng)) if valid_point(lat, lng) => {}
            (None, None) if u.stop => {}
            _ => return false,
        }
        if u.stop {
            u.lat = None;
            u.lng = None;
        }
    }
    true
}

/// A live location row as stored.
#[derive(Debug, Clone)]
pub(super) struct LiveRow {
    pub conversation_id: String,
    pub sender_device: u32,
    pub accuracy: Option<f64>,
    pub pending: bool,
    pub state: LiveState,
    pub sent: Option<(f64, f64, i64)>,
}

/// A live location as backed up with its message (engine/vault.rs): no position.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VaultLive {
    pub until: i64,
    #[serde(default)]
    pub ended_at: Option<i64>,
    #[serde(default)]
    pub keep_last: bool,
}

impl Inner {
    pub(super) fn live_row(&self, message_id: &str) -> Option<LiveRow> {
        let db = self.db.borrow();
        db.conn
            .query_row(
                "SELECT l.conversation_id, l.sender, l.sender_device, l.until, l.last_at, l.last_id, l.accuracy, l.ended_at, l.keep_last,
                        l.pending, l.sent_lat, l.sent_lng, l.sent_local_at,
                        (SELECT location_json IS NOT NULL FROM messages m WHERE m.id = l.message_id)
                   FROM live_locations l WHERE l.message_id = ?1",
                [message_id],
                |r| {
                    let sent = match (r.get::<_, Option<f64>>(10)?, r.get::<_, Option<f64>>(11)?, r.get::<_, Option<i64>>(12)?) {
                        (Some(a), Some(b), Some(c)) => Some((a, b, c)),
                        _ => None,
                    };
                    Ok(LiveRow {
                        conversation_id: r.get(0)?,
                        sender_device: r.get(2)?,
                        accuracy: r.get(6)?,
                        pending: r.get(9)?,
                        state: LiveState {
                            sender: r.get(1)?,
                            until: r.get(3)?,
                            last_at: r.get(4)?,
                            last_id: r.get(5)?,
                            has_position: r.get::<_, Option<bool>>(13)?.unwrap_or(false),
                            ended_at: r.get(7)?,
                            keep_last: r.get(8)?,
                        },
                        sent,
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Writes the state back (and drops the message's position when it has none any more).
    fn save_live(&self, message_id: &str, s: &LiveState, accuracy: Option<f64>, position: Option<(f64, f64)>) -> Result<()> {
        let db = self.db.borrow();
        db.conn.execute(
            "UPDATE live_locations SET last_at = ?2, last_id = ?3, ended_at = ?4, keep_last = ?5, accuracy = ?6 WHERE message_id = ?1",
            params![message_id, s.last_at, s.last_id, s.ended_at, s.keep_last, accuracy],
        )?;
        if let Some((lat, lng)) = position {
            let loc = Location { lat, lng, name: None, address: None };
            db.conn.execute("UPDATE messages SET location_json = ?2 WHERE id = ?1", params![message_id, serde_json::to_string(&loc)?])?;
        } else if !s.has_position {
            db.conn.execute("UPDATE messages SET location_json = NULL WHERE id = ?1", [message_id])?;
        }
        Ok(())
    }

    /// Records the live location of a message just stored (sent here, received, or restored).
    /// A stop held for it ends it at once.
    pub(super) fn store_live(&self, message_id: &str, conv_id: &str, sender: &str, device: u32, live: &LiveLocation, sent_at: i64) -> Result<()> {
        let held = self.live_row(message_id).filter(|r| r.pending && r.conversation_id == conv_id && r.state.sender == sender);
        {
            let db = self.db.borrow();
            db.conn.execute("DELETE FROM live_locations WHERE message_id = ?1", [message_id])?;
            db.conn.execute(
                "INSERT INTO live_locations (message_id, conversation_id, sender, sender_device, until, last_at, last_id, accuracy, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?1, ?7, ?8)",
                params![message_id, conv_id, sender, device, live.until, sent_at, live.accuracy, now_ms()],
            )?;
        }
        if let Some(h) = held {
            let mut s = self.live_row(message_id).expect("just stored").state;
            let stop = LiveUpdate { target_id: message_id.into(), stop: true, keep_last: h.state.keep_last, ..Default::default() };
            apply(&mut s, sender, "", h.state.ended_at.unwrap_or(sent_at), &stop);
            self.save_live(message_id, &s, live.accuracy, None)?;
        }
        self.expiry_notify.notify_one();
        Ok(())
    }

    /// The live location of a message for the UI.
    pub(super) fn live_view(&self, row: &super::messages::MessageRow) -> Option<LiveLocationView> {
        if row.deleted {
            return None;
        }
        let r = self.live_row(&row.id).filter(|r| !r.pending)?;
        let now = now_ms();
        let active = r.state.ended_at.is_none() && now < r.state.until;
        let device = self.session().map(|s| s.account.device_id).unwrap_or(0);
        Some(LiveLocationView {
            until: r.state.until,
            updated_at: r.state.last_at,
            accuracy: r.accuracy,
            active,
            ended_at: r.state.ended_at.or((!active).then_some(r.state.until)),
            kept: r.state.keep_last,
            this_device: row.outgoing && active && r.sender_device == device && device != 0,
        })
    }

    /// Whether the message is a live location that must not be forwarded or quoted with its
    /// position (running, or ended without its last position).
    pub(super) fn live_without_kept_position(&self, message_id: &str) -> bool {
        self.live_row(message_id).is_some_and(|r| !r.pending && !(r.state.ended_at.is_some() && r.state.keep_last))
    }

    /// The live location as backed up with its message (no position), and whether the
    /// message's own position may be backed up (only the last one, left by its sender).
    pub(super) fn vault_live(&self, message_id: &str) -> Option<(VaultLive, bool)> {
        let r = self.live_row(message_id).filter(|r| !r.pending)?;
        let kept = r.state.ended_at.is_some() && r.state.keep_last;
        Some((VaultLive { until: r.state.until, ended_at: r.state.ended_at, keep_last: kept }, kept))
    }

    /// A live location restored from the vault: ended if it ended anywhere or its time passed.
    pub(super) fn restore_vault_live(&self, message_id: &str, conv_id: &str, sender: &str, sent_at: i64, v: &VaultLive) -> Result<()> {
        // Backed up without its position: still a location message.
        self.db.borrow().conn.execute("UPDATE messages SET kind = 'location' WHERE id = ?1 AND kind = 'text' AND body IS NULL", [message_id])?;
        match self.live_row(message_id).filter(|r| !r.pending) {
            None => {
                self.store_live(message_id, conv_id, sender, 0, &LiveLocation { until: v.until, accuracy: None }, sent_at)?;
                if v.ended_at.is_some() {
                    let mut s = self.live_row(message_id).expect("just stored").state;
                    s.has_position = v.keep_last && s.has_position;
                    s.ended_at = v.ended_at;
                    s.keep_last = s.has_position;
                    self.save_live(message_id, &s, None, None)?;
                }
            }
            Some(r) if r.state.ended_at.is_none() && v.ended_at.is_some() => {
                let mut s = r.state;
                apply(&mut s, sender, "", v.ended_at.unwrap_or(sent_at), &LiveUpdate { stop: true, keep_last: v.keep_last, ..Default::default() });
                self.save_live(message_id, &s, r.accuracy, None)?;
            }
            Some(_) => {}
        }
        Ok(())
    }

    /// Ends the live locations whose time is up (and drops stops held too long); returns when
    /// the next one ends.
    pub(super) fn expire_live_locations(&self) -> Option<i64> {
        let now = now_ms();
        let due: Vec<String> = {
            let db = self.db.borrow();
            let _ = db.conn.execute("DELETE FROM live_locations WHERE pending = 1 AND created_at < ?1", [now - PENDING_TTL_MS]);
            db.conn
                .prepare("SELECT message_id FROM live_locations WHERE pending = 0 AND ended_at IS NULL AND until <= ?1")
                .and_then(|mut st| st.query_map([now], |r| r.get(0))?.collect())
                .unwrap_or_default()
        };
        for id in &due {
            if let Some(r) = self.live_row(id) {
                let mut s = r.state;
                if expire(&mut s, now) && self.save_live(id, &s, r.accuracy, None).is_ok() {
                    self.live_ended(id, &r.conversation_id);
                }
            }
        }
        self.db
            .borrow()
            .conn
            .query_row("SELECT MIN(until) FROM live_locations WHERE pending = 0 AND ended_at IS NULL", [], |r| r.get(0))
            .unwrap_or(None)
    }

    fn live_ended(&self, id: &str, conv_id: &str) {
        self.emit_message(id, false);
        self.emit_conversation(conv_id);
        self.vault_put_message(id);
        self.emit_live_locations();
    }

    /// Tells the apps which live locations of ours run now (`live_locations` event: the
    /// banner, and which positions this device must send).
    pub(super) fn emit_live_locations(&self) {
        if let Ok(list) = self.live_locations_active() {
            self.emit("live_locations", &list);
        }
    }

    // --- commands -------------------------------------------------------------------------

    /// Our live locations still running (on any of our devices).
    pub fn live_locations_active(&self) -> Result<Vec<ActiveLiveLocation>> {
        let me = self.me()?;
        let device = self.session()?.account.device_id;
        let rows: Vec<(String, String, i64, u32)> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(
                "SELECT l.message_id, l.conversation_id, l.until, l.sender_device FROM live_locations l JOIN messages m ON m.id = l.message_id
                  WHERE l.sender = ?1 AND l.pending = 0 AND l.ended_at IS NULL AND l.until > ?2 AND m.deleted = 0 ORDER BY l.until",
            )?;
            let rows = st.query_map(params![me, now_ms()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        Ok(rows
            .into_iter()
            .map(|(message_id, conversation_id, until, dev)| ActiveLiveLocation {
                conversation_name: self.get_conversation(&conversation_id).map(|c| c.title).unwrap_or_default(),
                message_id,
                conversation_id,
                until,
                this_device: dev == device && device != 0,
            })
            .collect())
    }

    /// Starts sharing our position live with a conversation, from this device.
    pub fn live_location_start(self: &Rc<Self>, req: LiveLocationStartRequest) -> Result<Message> {
        if !valid_point(req.lat, req.lng) {
            return Err(CoreError::invalid("invalid position"));
        }
        if !DURATION_CHOICES.contains(&req.duration_secs) {
            return Err(CoreError::invalid("a live location lasts 15 minutes, 1 hour or 8 hours"));
        }
        let conv = self.conversation_row(&req.conversation_id)?;
        if let Some(peer) = &conv.peer_account_id {
            if self.is_bot(peer) {
                return Err(CoreError::invalid("bots receive text messages only"));
            }
        }
        self.check_can_send(&conv)?;
        self.accept_on_send(&conv.id)?;
        let session_id = self.session_for_send(&conv.id, None)?;
        let now = now_ms();
        if let Some(s) = &session_id {
            self.announce_session_start(&conv.id, s, now)?;
        }
        let id = new_id();
        let me = self.me()?;
        let device = self.session()?.account.device_id;
        self.insert_message(NewMessage {
            id: id.clone(),
            conversation_id: conv.id.clone(),
            sender_account_id: me.clone(),
            sender_device: device,
            outgoing: true,
            body: None,
            attachments: vec![],
            location: Some(Location { lat: req.lat, lng: req.lng, name: None, address: None }),
            contacts: vec![],
            mentions: vec![],
            reply_to_id: None,
            forwarded: false,
            status: "pending".into(),
            sent_at: now,
            received_at: now,
            expires_in: conv.disappearing_seconds,
            expires_at: (conv.disappearing_seconds > 0).then(|| now + conv.disappearing_seconds * 1000),
            system: None,
            assistant: None,
            wants_human: false,
            assistant_meta: None,
            session_id,
        })?;
        let live = LiveLocation { until: now + req.duration_secs * 1000, accuracy: clean_accuracy(req.accuracy) };
        self.store_live(&id, &conv.id, &me, device, &live, now)?;
        if req.silent {
            self.mark_silent(&id)?;
        }
        self.db.borrow().conn.execute(
            "UPDATE live_locations SET sent_lat = ?2, sent_lng = ?3, sent_local_at = ?4 WHERE message_id = ?1",
            params![id, req.lat, req.lng, now],
        )?;
        self.assistant_on_human_outgoing(&conv.id);
        self.enqueue(&Job::Message { message_id: id.clone() })?;
        self.emit_conversation(&conv.id);
        self.emit_live_locations();
        self.get_message(&id)
    }

    /// This device's position for a live location it started. Returns whether it was sent
    /// (false: throttled, see `should_send`). An error once it ended: the app stops feeding it.
    pub fn live_location_update(&self, message_id: &str, lat: f64, lng: f64, accuracy: Option<f64>) -> Result<bool> {
        if !valid_point(lat, lng) {
            return Err(CoreError::invalid("invalid position"));
        }
        let row = self.message_row(message_id)?.filter(|m| !m.deleted).ok_or_else(|| CoreError::not_found("message not found"))?;
        let r = self.live_row(message_id).filter(|r| !r.pending).ok_or_else(|| CoreError::invalid("not a live location"))?;
        let me = self.me()?;
        let device = self.session()?.account.device_id;
        if r.state.sender != me || r.sender_device != device {
            return Err(CoreError::invalid("this live location is shared from another device"));
        }
        let now = now_ms();
        if r.state.ended_at.is_some() || now >= r.state.until {
            return Err(CoreError::invalid("this live location has ended"));
        }
        if !should_send(r.sent, lat, lng, now) {
            return Ok(false);
        }
        let conv = self.conversation_row(&row.conversation_id)?;
        self.check_can_send(&conv)?;
        let accuracy = clean_accuracy(accuracy);
        let update = LiveUpdate { target_id: message_id.to_string(), lat: Some(lat), lng: Some(lng), accuracy, ..Default::default() };
        let dm = DataMessage { id: new_id(), sent_at: now, expire_timer: conv.disappearing_seconds, live_update: Some(update.clone()), ..Default::default() };
        let mut s = r.state;
        if apply(&mut s, &me, &dm.id, now, &update) == Change::Moved {
            self.save_live(message_id, &s, accuracy, Some((lat, lng)))?;
        }
        {
            let db = self.db.borrow();
            db.conn.execute(
                "UPDATE live_locations SET sent_lat = ?2, sent_lng = ?3, sent_local_at = ?4 WHERE message_id = ?1",
                params![message_id, lat, lng, now],
            )?;
            // A position still waiting in the outbox is replaced by this one.
            db.conn.execute(
                "DELETE FROM outbox WHERE json_extract(job, '$.k') = 'data'
                   AND json_extract(job, '$.data.live_update.target_id') = ?1
                   AND json_extract(job, '$.data.live_update.stop') IS NULL",
                [message_id],
            )?;
        }
        self.enqueue(&Job::Data { conversation_id: conv.id, data: dm })?;
        self.emit_message(message_id, false);
        Ok(true)
    }

    /// Stops one of our live locations (from any of our devices); `keep_last` leaves the last
    /// position in the chat as an ordinary location, otherwise it is removed everywhere.
    pub fn live_location_stop(&self, message_id: &str, keep_last: bool) -> Result<Message> {
        let row = self.message_row(message_id)?.filter(|m| !m.deleted).ok_or_else(|| CoreError::not_found("message not found"))?;
        let r = self.live_row(message_id).filter(|r| !r.pending).ok_or_else(|| CoreError::invalid("not a live location"))?;
        let me = self.me()?;
        if r.state.sender != me {
            return Err(CoreError::invalid("only the one who shares a live location stops it"));
        }
        if r.state.ended_at.is_some() {
            return self.get_message(message_id);
        }
        let conv = self.conversation_row(&row.conversation_id)?;
        let now = now_ms();
        let update = LiveUpdate { target_id: message_id.to_string(), stop: true, keep_last, ..Default::default() };
        let dm = DataMessage { id: new_id(), sent_at: now, expire_timer: conv.disappearing_seconds, live_update: Some(update.clone()), ..Default::default() };
        let mut s = r.state;
        apply(&mut s, &me, &dm.id, now, &update);
        self.save_live(message_id, &s, r.accuracy, None)?;
        // Positions still waiting are not sent after the stop.
        self.db.borrow().conn.execute(
            "DELETE FROM outbox WHERE json_extract(job, '$.k') = 'data' AND json_extract(job, '$.data.live_update.target_id') = ?1",
            [message_id],
        )?;
        self.enqueue(&Job::Data { conversation_id: conv.id.clone(), data: dm })?;
        self.live_ended(message_id, &conv.id);
        self.get_message(message_id)
    }

    // --- received -------------------------------------------------------------------------

    /// A position or a stop from `sender` (another account, or we on another device).
    pub(super) fn apply_live_update(&self, conv_id: &str, sender: &str, id: &str, u: &LiveUpdate, sent_at: i64) -> Result<()> {
        let target = &u.target_id;
        let Some(r) = self.live_row(target) else {
            // Not here (yet): a stop is held so that the live location arrives ended.
            if !u.stop || self.message_row(target)?.is_some() {
                return Ok(());
            }
            let db = self.db.borrow();
            let held: i64 = db.conn.query_row("SELECT COUNT(*) FROM live_locations WHERE conversation_id = ?1 AND pending = 1", [conv_id], |r| r.get(0))?;
            if held < MAX_PENDING_PER_CONVERSATION {
                db.conn.execute(
                    "INSERT OR IGNORE INTO live_locations (message_id, conversation_id, sender, until, ended_at, keep_last, pending, created_at)
                     VALUES (?1, ?2, ?3, 0, ?4, ?5, 1, ?6)",
                    params![target, conv_id, sender, sent_at, u.keep_last, now_ms()],
                )?;
            }
            return Ok(());
        };
        if r.pending || r.conversation_id != conv_id {
            return Ok(());
        }
        if self.message_row(target)?.is_none_or(|m| m.deleted) {
            return Ok(());
        }
        let mut s = r.state;
        match apply(&mut s, sender, id, sent_at, u) {
            Change::Ignored => {}
            Change::Moved => {
                let accuracy = u.accuracy.or(r.accuracy);
                self.save_live(target, &s, accuracy, u.lat.zip(u.lng))?;
                self.emit_message(target, false);
            }
            Change::Ended => {
                self.save_live(target, &s, r.accuracy, None)?;
                self.live_ended(target, conv_id);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> LiveState {
        LiveState { sender: "ana".into(), until: 1_000_000, last_at: 100, last_id: "m0".into(), has_position: true, ended_at: None, keep_last: false }
    }

    fn pos(lat: f64) -> LiveUpdate {
        LiveUpdate { target_id: "m0".into(), lat: Some(lat), lng: Some(10.0), ..Default::default() }
    }

    fn stop(keep_last: bool) -> LiveUpdate {
        LiveUpdate { target_id: "m0".into(), stop: true, keep_last, ..Default::default() }
    }

    /// The latest position by the sender's clock is shown, whatever order updates come in.
    #[test]
    fn latest_position_wins_in_any_order() {
        let updates = [("u1", 200, 1.0), ("u3", 400, 3.0), ("u2", 300, 2.0)];
        let mut orders = vec![updates.to_vec()];
        orders.push(updates.iter().rev().cloned().collect());
        for order in orders {
            let mut s = state();
            let mut shown = None;
            for (id, at, lat) in order {
                if apply(&mut s, "ana", id, at, &pos(lat)) == Change::Moved {
                    shown = Some(lat);
                }
            }
            assert_eq!((s.last_at, s.last_id.as_str()), (400, "u3"));
            assert_eq!(shown, Some(3.0), "the last applied position is the newest");
        }
        // Equal timestamps are settled by the message id; a repeat changes nothing.
        let mut s = state();
        assert_eq!(apply(&mut s, "ana", "b", 500, &pos(1.0)), Change::Moved);
        assert_eq!(apply(&mut s, "ana", "a", 500, &pos(2.0)), Change::Ignored);
        assert_eq!(apply(&mut s, "ana", "b", 500, &pos(1.0)), Change::Ignored);
    }

    #[test]
    fn only_the_sharer_moves_or_stops_it() {
        let mut s = state();
        assert_eq!(apply(&mut s, "bob", "x", 200, &pos(5.0)), Change::Ignored);
        assert_eq!(apply(&mut s, "bob", "y", 300, &stop(false)), Change::Ignored);
        assert_eq!(s, state());
    }

    /// A stop (from any of the sharer's devices) ends it; nothing changes it afterwards, not even
    /// a position stamped before the stop that arrives after it.
    #[test]
    fn nothing_after_the_end() {
        let mut s = state();
        assert_eq!(apply(&mut s, "ana", "s", 500, &stop(false)), Change::Ended);
        assert_eq!((s.ended_at, s.has_position, s.keep_last), (Some(500), false, false));
        assert_eq!(apply(&mut s, "ana", "late", 400, &pos(9.0)), Change::Ignored);
        assert_eq!(apply(&mut s, "ana", "later", 600, &pos(9.0)), Change::Ignored);
        assert_eq!(apply(&mut s, "ana", "s2", 700, &stop(true)), Change::Ignored, "a second stop changes nothing");
        assert!(!s.has_position);
        // Stopped leaving the last position: it stays.
        let mut s = state();
        assert_eq!(apply(&mut s, "ana", "s", 500, &stop(true)), Change::Ended);
        assert_eq!((s.has_position, s.keep_last), (true, true));
    }

    #[test]
    fn it_ends_at_its_time() {
        let mut s = state();
        assert!(!expire(&mut s, 999_999));
        assert_eq!(apply(&mut s, "ana", "u", 1_000_001, &pos(1.0)), Change::Ignored, "stamped after the end");
        assert!(expire(&mut s, 1_000_000));
        assert_eq!((s.ended_at, s.has_position), (Some(1_000_000), false));
        assert!(!expire(&mut s, 2_000_000), "once");
        assert_eq!(apply(&mut s, "ana", "u2", 999_000, &pos(1.0)), Change::Ignored);
        // A stop stamped after the end (a skewed clock) ends it at the end.
        let mut s = state();
        apply(&mut s, "ana", "s", 5_000_000, &stop(false));
        assert_eq!(s.ended_at, Some(1_000_000));
    }

    #[test]
    fn positions_are_throttled() {
        let here = (45.0, 25.0);
        let near = (45.0001, 25.0); // ~11 m
        let far = (45.001, 25.0); // ~111 m
        assert!(should_send(None, here.0, here.1, 0), "the first one");
        assert!(!should_send(Some((here.0, here.1, 0)), far.0, far.1, MIN_INTERVAL_MS - 1), "too soon");
        assert!(should_send(Some((here.0, here.1, 0)), far.0, far.1, MIN_INTERVAL_MS), "moved enough");
        assert!(!should_send(Some((here.0, here.1, 0)), near.0, near.1, 60_000), "not moved enough");
        assert!(should_send(Some((here.0, here.1, 0)), near.0, near.1, KEEPALIVE_MS), "standing still: now and then");
        assert!((distance_m(here, far) - 111.2).abs() < 1.0);
    }

    #[test]
    fn received_fields_are_limited() {
        let id = "0b0e7a52-2f1c-4c58-9d1e-5a1d4a1f0c11";
        let loc = Some(Location { lat: 1.0, lng: 2.0, name: Some("Home".into()), address: None });
        let start = |until: i64| DataMessage {
            id: id.into(),
            body: Some(LIVE_NOTICE.into()),
            location: loc.clone(),
            live_location: Some(LiveLocation { until, accuracy: Some(f64::NAN) }),
            sent_at: 1000,
            ..Default::default()
        };
        let mut dm = start(1000 + 3_600_000);
        assert!(limit_live_fields(&mut dm));
        assert!(dm.live_location.is_some() && dm.body.is_none(), "the note is for older apps");
        assert_eq!(dm.live_location.as_ref().unwrap().accuracy, None);
        assert_eq!(dm.location.as_ref().unwrap().name, None);
        let mut dm = start(1000 + 9 * 3_600_000);
        assert!(limit_live_fields(&mut dm));
        assert!(dm.live_location.is_none() && dm.body.is_some(), "too long: an ordinary location with its note");
        let mut dm = start(900);
        assert!(limit_live_fields(&mut dm) && dm.live_location.is_none(), "ends before it starts");
        let upd = |u: LiveUpdate| DataMessage { id: id.into(), live_update: Some(u), sent_at: 1, ..Default::default() };
        assert!(limit_live_fields(&mut upd(LiveUpdate { target_id: id.into(), lat: Some(1.0), lng: Some(2.0), ..Default::default() })));
        assert!(limit_live_fields(&mut upd(LiveUpdate { target_id: id.into(), stop: true, ..Default::default() })));
        assert!(!limit_live_fields(&mut upd(LiveUpdate { target_id: "../x".into(), stop: true, ..Default::default() })));
        assert!(!limit_live_fields(&mut upd(LiveUpdate { target_id: id.into(), lat: Some(91.0), lng: Some(2.0), ..Default::default() })));
        assert!(!limit_live_fields(&mut upd(LiveUpdate { target_id: id.into(), lat: Some(1.0), ..Default::default() })));
        assert!(!limit_live_fields(&mut upd(LiveUpdate { target_id: id.into(), ..Default::default() })), "neither a position nor a stop");
        let mut with_body = upd(LiveUpdate { target_id: id.into(), stop: true, ..Default::default() });
        with_body.body = Some("hi".into());
        assert!(!limit_live_fields(&mut with_body));
    }

    /// Apps from before live locations: the start is a location with a note, an update has
    /// nothing to show (such apps drop it).
    #[test]
    fn older_apps_see_a_location_with_a_note() {
        #[derive(serde::Deserialize)]
        struct OldDataMessage {
            body: Option<String>,
            location: Option<Location>,
            #[serde(default)]
            attachments: Vec<serde_json::Value>,
        }
        let dm = DataMessage {
            id: "m".into(),
            body: Some(LIVE_NOTICE.into()),
            location: Some(Location { lat: 1.0, lng: 2.0, name: None, address: None }),
            live_location: Some(LiveLocation { until: 9, accuracy: Some(5.0) }),
            sent_at: 1,
            ..Default::default()
        };
        let old: OldDataMessage = serde_json::from_str(&serde_json::to_string(&dm).unwrap()).unwrap();
        assert_eq!(old.body.as_deref(), Some(LIVE_NOTICE));
        assert_eq!(old.location.map(|l| (l.lat, l.lng)), Some((1.0, 2.0)));
        let u = DataMessage { id: "u".into(), live_update: Some(LiveUpdate { target_id: "m".into(), lat: Some(1.0), lng: Some(2.0), ..Default::default() }), sent_at: 2, ..Default::default() };
        let old: OldDataMessage = serde_json::from_str(&serde_json::to_string(&u).unwrap()).unwrap();
        assert!(old.body.is_none() && old.location.is_none() && old.attachments.is_empty());
    }
}
