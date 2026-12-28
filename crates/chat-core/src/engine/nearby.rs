//! Nearby mode: one-to-one messages straight from phone to phone when the server cannot be
//! reached (or the other phone cannot reach it).
//!
//! The app's native side is a pipe: it finds other phones that run the app over Bluetooth,
//! connects, and moves bytes. It tells the core that a link opened, what arrived on it and that
//! it closed; the core answers with events that say what to send and what to close. Who is at
//! the other end, whether they may know about us, and everything said to them is decided here;
//! the bytes themselves are described in `crate::nearby_wire`.
//!
//! **Who is recognised.** Accounts whose identity key this device has pinned (and, with key
//! transparency, checked), that are contacts or whose chat we accepted, and that are not
//! blocked. Both sides must see the other that way. Nobody else learns more than that a phone
//! with the app is there, and is not listened to past the handshake: nothing they send reaches
//! a Signal session, the database or the file system.
//!
//! **Visibility.** `contacts`: those accounts learn that we are near as soon as phones meet.
//! `nobody`: they do not; what we announce is noise, as if we knew no one. We still recognise
//! contacts that are visible, and tell one of them who we are only to deliver something the user
//! did for them (a message, an edit, a reaction...), never for a receipt, nor for what the app
//! does by itself or because the contact asked ([`Inner::nearby_by_user`]). Until then a link with
//! a contact is treated in every respect like one with a stranger, or it would tell them apart.
//!
//! **Which device.** All devices of an account hold its identity key, also one that was removed
//! or stolen. So each side also shows the certificate the server signs daily for its devices
//! (`Inner::nearby_vouched`, engine/sealed.rs), and nothing else is taken before. A phone that
//! never got one, or not for a week, announces only noise and links with nobody.
//!
//! **Sending.** The outbox (engine/send.rs) stays the only record of what is to be sent. A job
//! for a linked contact also goes over the link, encrypted for that device with its ordinary
//! Signal session, and is marked in the outbox when the other side says it has it (that the
//! radio took the bytes means nothing). Each link has a task of its own for that: however slowly a
//! contact answers, the outbox does not wait. The job then waits for the server like any other: the
//! server takes a message only for all the devices of an account at once, and the contact's
//! other devices and our own need their copy anyway.
//!
//! **Twice.** So the device that got a message here gets it again from the server later, in
//! another ciphertext. What came over a link is remembered by a hash of its id (`nearby_seen`); the
//! later copy is dropped before anything is done with it, also when the user has deleted the
//! message since. A change (edit, reaction...) that was made before one that already came over a
//! link and only now arrives from the server is dropped too: it would undo the newer one.
//!
//! **Attribution.** What arrives on a link is from the account the link proved, whatever it says:
//! the sender's address for decryption is that account's, the message is the unsealed kind (the
//! link hides who is talking, so there is nothing to seal and no certificate that could expire),
//! and only a short list of contents is taken at all ([`Inner::nearby_content`]).
//!
//! **Links die quietly.** A radio connection may stay up after the other app closed its side.
//! So a side that closes says goodbye first, and a link nothing was heard on is asked for a sign
//! of life. Two phones often connect to each other at the same moment: both keep the link with
//! the lower hash (`LinkCrypto::hash`, the same on both sides), once it has shown it is alive.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::time::Duration;

use futures_util::FutureExt;
use libsignal_protocol::{
    DeviceId, GenericSignedPreKey, IdentityKey, KyberPreKeyRecord, ProtocolAddress, PublicKey, SignalProtocolError,
    SignedPreKeyRecord,
};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{oneshot, Notify};
use zeroize::Zeroizing;

use super::net::ConnState;
use super::send::{content_timestamp, Job};
use super::Inner;
use crate::api::{DeviceBundleDto, SignedKeyDto};
use crate::content::{Content, DataMessage};
use crate::crypto::{b64, sha256, unb64};
use crate::error::{CoreError, Result};
use crate::nearby_wire::{self as wire, Channel, DeviceKeys, FrameReader, Hello, LinkCrypto, LinkMessage, PairMessage, Role, SignedKey};
use crate::platform::rt::{sleep, sleep_until, spawn_local, timeout, Instant};
use crate::util::now_ms;

const KV_KEY: &str = "nearby_settings";
/// Links at once, and how many of them others may have opened: whoever fills those, we can still
/// connect to our contacts. What makes room for a new one: [`Inner::nearby_make_room`].
const MAX_LINKS: usize = 8;
const MAX_INCOMING: usize = 6;
/// Links opened per minute, by others and by us, each counted for itself: every one costs a key
/// pair and an announce.
const MAX_OPENED_PER_MINUTE: usize = 30;
/// Bytes waiting to be processed, before and after we opened the channel with a contact.
const MAX_WAITING_STRANGER: usize = 8 * 1024;
const MAX_WAITING: usize = 64 * 1024;
/// Announces taken on one link: the first, and one that names us after all.
const MAX_ANNOUNCES: u8 = 3;
/// Frames taken before we opened the channel with a contact: the handshake and signs of life.
const MAX_FRAMES_STRANGER: u32 = 64;
/// Largest encoded content sent over a link; a larger one waits for the server. With the
/// encryption around it, it stays well under `wire::MAX_FRAME`.
const MAX_CONTENT: usize = 12 * 1024;
/// Contacts looked for on a link, those talked to last first (the first `wire::TAGS` of them are
/// announced).
const MAX_CONTACTS: i64 = 2000;
/// Messages a contact may send in ten seconds before we slow down.
const BURST: u32 = 60;
/// Jobs that wait for a link while the server has them already.
const MAX_QUEUE: usize = 64;
/// How long the list of contacts is used again for other links, when nothing said it changed.
const CONTACTS_FOR: Duration = Duration::from_secs(30);
/// How far in the future a change may say it was made (as in engine/receive.rs).
const MAX_AHEAD_MS: i64 = 5 * 60_000;
/// How long the ids of what came over a link are kept: well past the server's queue (30 days).
const SEEN_MS: i64 = 60 * 24 * 3600 * 1000;

/// `outbox.nearby`: not delivered over a link yet / the contact's device has it / it cannot use
/// it now (the server's copy will do).
const NOT_YET: i64 = 0;
const DELIVERED: i64 = 1;
const LEFT_TO_SERVER: i64 = 2;

/// How long things may take on a link (shorter in tests).
#[derive(Clone, Copy)]
struct Timing {
    /// For the other side to announce itself, and for a recognised one to prove who it is.
    handshake: Duration,
    /// How long a link stays open with nobody recognised on it. Not closed at once: a contact
    /// who is visible to nobody looks like a stranger until they write to us.
    stranger: Duration,
    /// For the other side to say that it has a message, on top of the time its bytes take
    /// ([`SLOWEST`]).
    ack: Duration,
    /// Silence after which we ask for a sign of life, and how long it may take.
    idle: Duration,
    ping: Duration,
    /// A handshake this old may give way to a new link.
    stalled: Duration,
}

/// Bytes per second of the slowest link worth waiting for.
const SLOWEST: usize = 200;

impl Default for Timing {
    fn default() -> Self {
        Self {
            handshake: Duration::from_secs(30),
            stranger: Duration::from_secs(5 * 60),
            ack: Duration::from_secs(20),
            idle: Duration::from_secs(30),
            ping: Duration::from_secs(15),
            stalled: Duration::from_secs(10),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NearbyVisibility {
    #[default]
    Contacts,
    Nobody,
}

/// This device only: `get_nearby_settings`, `set_nearby_settings`, `nearby_settings_changed`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct NearbySettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub visibility: NearbyVisibility,
}

/// `set_nearby_settings`: absent fields stay as they are.
#[derive(Debug, Default, Deserialize)]
pub struct NearbySettingsPatch {
    pub enabled: Option<bool>,
    pub visibility: Option<NearbyVisibility>,
}

#[derive(Debug, Deserialize)]
pub struct LinkOpenedReq {
    /// Chosen by the platform, unique among the links that are open.
    pub link_id: String,
    /// True when we connected to the other phone, false when it connected to us.
    pub outgoing: bool,
}

#[derive(Debug, Deserialize)]
pub struct LinkDataReq {
    pub link_id: String,
    /// Base64.
    pub data: String,
}

#[derive(Debug, Deserialize)]
pub struct LinkIdReq {
    pub link_id: String,
}

/// Whether the core takes the link; if not, the platform closes it.
#[derive(Debug, Serialize)]
pub struct LinkAccepted {
    pub accepted: bool,
}

/// A contact near us (`get_nearby_peers`, `nearby_peers` event).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NearbyPeer {
    pub account_id: String,
    /// The direct chat with them, if there is one.
    pub conversation_id: Option<String>,
    /// Both sides have proven who they are. False: we recognised them and they do not know
    /// (yet, or because we are visible to nobody).
    pub linked: bool,
    /// What is written to them now goes over the link: one of the two has no server.
    pub active: bool,
}

/// How the other side answered a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Taken,
    /// It could not decrypt it.
    Session,
    /// It cannot use it now.
    Later,
}

enum Stage {
    Hello(Option<Hello>),
    Open(Box<LinkCrypto>),
}

/// The contact at the other end.
struct Peer {
    account: String,
    key: PublicKey,
    /// None while only we know who they are.
    channel: Option<Channel>,
    /// Which of their devices; known once they proved who they are.
    device: Option<u32>,
    online: bool,
    /// Until when their certificate says that the device belongs to the account.
    vouched_until: i64,
}

/// A job for the contact on a link.
struct Waiting {
    id: i64,
    job: Job,
    /// A message not sent before (not a resend).
    first: bool,
}

/// What to do with a link when nothing arrives on it until then.
#[derive(Clone, Copy)]
enum Due {
    Close(&'static str),
    Ping,
}

struct Link {
    id: String,
    /// We connected to them.
    outgoing: bool,
    opened: Instant,
    timing: Timing,
    reader: RefCell<FrameReader>,
    /// Something arrived, or the link closed.
    arrived: Notify,
    closed: Cell<bool>,
    /// When something last arrived, and since when we wait for a sign of life.
    heard: Cell<Instant>,
    pinged: Cell<Option<Instant>>,
    /// Another link to the same device waits to be closed until this one shows it is alive.
    contested: Cell<bool>,
    stage: RefCell<Stage>,
    peer: RefCell<Option<Peer>>,
    /// Accounts our announces on this link name us to.
    revealed: RefCell<HashSet<String>>,
    announces: Cell<u8>,
    frames: Cell<u32>,
    /// Until when a recognised contact has to prove who they are.
    proof_due: Cell<Option<Instant>>,
    ready: Cell<bool>,
    /// There may be something to send ([`Inner::nearby_sender`]).
    work: Notify,
    /// Jobs offered while the server has them as well ([`Inner::nearby_offer`]).
    queue: RefCell<VecDeque<Waiting>>,
    told_online: Cell<bool>,
    next_n: Cell<u64>,
    /// Messages waiting for their answer.
    waits: RefCell<HashMap<u64, oneshot::Sender<Verdict>>>,
    key_waits: RefCell<Vec<oneshot::Sender<Option<DeviceKeys>>>>,
    burst: Cell<(Instant, u32)>,
}

impl Link {
    fn account(&self) -> Option<String> {
        self.peer.borrow().as_ref().map(|p| p.account.clone())
    }

    fn device(&self) -> Option<u32> {
        self.peer.borrow().as_ref().and_then(|p| p.device)
    }

    /// We opened the channel with a contact, so they know that we know them. Until then every
    /// limit is a stranger's: a contact we recognised but did not tell must not notice.
    fn engaged(&self) -> bool {
        self.peer.borrow().as_ref().is_some_and(|p| p.channel.is_some())
    }

    fn peer_online(&self) -> bool {
        self.peer.borrow().as_ref().is_some_and(|p| p.online)
    }

    fn hash(&self) -> [u8; 32] {
        match &*self.stage.borrow() {
            Stage::Open(c) => c.hash,
            Stage::Hello(_) => [0xff; 32],
        }
    }

    /// What happens next if nothing arrives, and when.
    fn due(&self) -> Option<(Instant, Due)> {
        let t = &self.timing;
        let give_up = if self.ready.get() {
            None
        } else if let Some(at) = self.proof_due.get() {
            Some((at, Due::Close("timeout")))
        } else if self.announces.get() == 0 {
            Some((self.opened + t.handshake, Due::Close("timeout")))
        } else if !self.engaged() {
            Some((self.opened + t.stranger, Due::Close("stranger")))
        } else {
            None
        };
        // While an answer is awaited its own limit counts: what we are sending may take a
        // while, and a ping would wait behind it.
        let busy = !self.waits.borrow().is_empty() || !self.key_waits.borrow().is_empty();
        let life = match self.pinged.get() {
            _ if self.announces.get() == 0 || (busy && !self.contested.get()) => None,
            Some(at) => Some((at + t.ping, Due::Close("silent"))),
            None => Some((self.heard.get() + t.idle, Due::Ping)),
        };
        match (give_up, life) {
            (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
            (a, b) => a.or(b),
        }
    }
}

#[derive(Default)]
pub(crate) struct Runtime {
    timing: Cell<Timing>,
    links: RefCell<BTreeMap<String, Rc<Link>>>,
    /// When the links of the last minute opened, and whether we opened them.
    opened: RefCell<Vec<(Instant, bool)>>,
    /// The connection is up but sending fails ([`Inner::nearby_server_failing`]).
    failing: Cell<bool>,
    contacts: RefCell<Option<(Instant, Rc<Vec<(String, PublicKey)>>)>>,
    /// Ids of the messages being applied that came over a link ([`Inner::came_nearby`]).
    applying: RefCell<HashSet<String>>,
    /// What each contact and we share by our identity keys, by account id, with the key it was
    /// worked out from.
    secrets: RefCell<HashMap<String, (PublicKey, Zeroizing<[u8; 32]>)>>,
    announced_peers: RefCell<Vec<NearbyPeer>>,
    /// Tests: the next frame makes the link's task panic.
    #[cfg(test)]
    panic_next: Cell<bool>,
}

/// The message a change is about. A change whose message is not here cannot be applied: it must
/// come again after it.
fn target_of(dm: &DataMessage) -> Option<&str> {
    dm.reaction
        .as_ref()
        .map(|r| r.target_id.as_str())
        .or(dm.edit.as_ref().map(|e| e.target_id.as_str()))
        .or(dm.delete.as_deref())
        .or(dm.pin.as_ref().map(|p| p.target_id.as_str()))
        .or(dm.poll_vote.as_ref().map(|v| v.target_id.as_str()))
        .or(dm.poll_close.as_deref())
        .or(dm.prompt_answer.as_ref().map(|a| a.target_id.as_str()))
        .or(dm.prompt_cancel.as_deref())
        .or(dm.live_update.as_ref().map(|u| u.target_id.as_str()))
}

/// Changes of which only the latest counts, and that are applied in the order they arrive: what
/// they change. (Pins, votes and live positions carry their own order.)
fn latest_wins(dm: &DataMessage) -> Option<(&'static str, &str)> {
    if let Some(r) = &dm.reaction {
        Some(("reaction", &r.target_id))
    } else if let Some(e) = &dm.edit {
        Some(("edit", &e.target_id))
    } else if dm.timer_update {
        Some(("timer", ""))
    } else if dm.screenshot_notices.is_some() {
        Some(("screenshot_notices", ""))
    } else if dm.commands.is_some() {
        Some(("commands", ""))
    } else {
        None
    }
}

/// Data messages that may go over a link: of a direct chat, with nothing to fetch. Not a
/// view-once text: it is erased here once sent, and must still go to the server.
fn fits_nearby(dm: &DataMessage) -> bool {
    dm.group_id.is_none() && dm.attachments.is_empty() && !dm.view_once && dm.once_text.is_none()
}

/// What `nearby_seen` keeps of the id of a message.
fn seen_hash(id: &str) -> [u8; 32] {
    sha256(id.as_bytes())
}

impl Inner {
    // --- settings ---------------------------------------------------------------------------

    pub fn get_nearby_settings(&self) -> NearbySettings {
        self.db.borrow().kv_get_json(KV_KEY).ok().flatten().unwrap_or_default()
    }

    /// Links open under the old settings are closed: what a link told the other side cannot be
    /// taken back, and a new one starts from the new settings.
    pub fn set_nearby_settings(self: &Rc<Self>, patch: NearbySettingsPatch) -> Result<NearbySettings> {
        self.session()?;
        let old = self.get_nearby_settings();
        let new = NearbySettings {
            enabled: patch.enabled.unwrap_or(old.enabled),
            visibility: patch.visibility.unwrap_or(old.visibility),
        };
        if new != old {
            self.db.borrow().kv_set_json(KV_KEY, &new)?;
            self.nearby_close_all("settings");
            self.emit("nearby_settings_changed", &new);
            self.nearby_keep_certificate();
        }
        Ok(new)
    }

    // --- what the platform reports ----------------------------------------------------------

    pub fn nearby_link_opened(self: &Rc<Self>, req: LinkOpenedReq) -> Result<LinkAccepted> {
        if req.link_id.is_empty() || req.link_id.len() > 64 {
            return Err(CoreError::invalid("invalid link id"));
        }
        // The platform uses an id again only after that link is gone.
        if let Some(old) = self.nearby_link(&req.link_id) {
            self.nearby_drop(&old, None);
        }
        let refused = Ok(LinkAccepted { accepted: false });
        if self.session().is_err() || !self.get_nearby_settings().enabled {
            return refused;
        }
        let now = Instant::now();
        {
            let mut opened = self.nearby.opened.borrow_mut();
            opened.retain(|(t, _)| now.duration_since(*t) < Duration::from_secs(60));
            if opened.iter().filter(|(_, outgoing)| *outgoing == req.outgoing).count() >= MAX_OPENED_PER_MINUTE {
                log::warn!("nearby: too many links in a minute");
                return refused;
            }
        }
        if !self.nearby_make_room(req.outgoing) {
            return refused;
        }
        self.nearby.opened.borrow_mut().push((now, req.outgoing));
        let hello = Hello::new(if req.outgoing { Role::Initiator } else { Role::Responder });
        let body = hello.body();
        let link = Rc::new(Link {
            id: req.link_id.clone(),
            outgoing: req.outgoing,
            opened: now,
            timing: self.nearby.timing.get(),
            reader: RefCell::default(),
            arrived: Notify::new(),
            closed: Cell::new(false),
            heard: Cell::new(now),
            pinged: Cell::new(None),
            contested: Cell::new(false),
            stage: RefCell::new(Stage::Hello(Some(hello))),
            peer: RefCell::new(None),
            revealed: RefCell::default(),
            announces: Cell::new(0),
            frames: Cell::new(0),
            proof_due: Cell::new(None),
            ready: Cell::new(false),
            work: Notify::new(),
            queue: RefCell::default(),
            told_online: Cell::new(false),
            next_n: Cell::new(1),
            waits: RefCell::default(),
            key_waits: RefCell::default(),
            burst: Cell::new((now, 0)),
        });
        self.nearby.links.borrow_mut().insert(req.link_id, link.clone());
        self.nearby_emit_bytes(&link, &wire::frame(&body));
        self.nearby_task(&link, self.clone().nearby_worker(link.clone()));
        self.nearby_task(&link, self.clone().nearby_sender(link.clone()));
        Ok(LinkAccepted { accepted: true })
    }

    /// Bytes arrived on a link. Only kept here: the link's own task works through them in order,
    /// so the calls never wait for each other.
    pub fn nearby_link_data(&self, req: LinkDataReq) -> Result<()> {
        // Still on its way when we closed the link: nothing to do.
        let Some(link) = self.nearby_link(&req.link_id) else { return Ok(()) };
        let bytes = unb64(&req.data)?;
        let max = if link.engaged() { MAX_WAITING } else { MAX_WAITING_STRANGER };
        if link.reader.borrow().waiting() + bytes.len() > max {
            log::warn!("nearby: a link sends more than it may");
            self.nearby_drop(&link, Some("protocol"));
            return Ok(());
        }
        link.reader.borrow_mut().push(&bytes);
        // Part of a long frame is a sign of life as well.
        link.heard.set(Instant::now());
        link.pinged.set(None);
        link.arrived.notify_one();
        Ok(())
    }

    pub fn nearby_link_closed(&self, req: LinkIdReq) -> Result<()> {
        if let Some(link) = self.nearby_link(&req.link_id) {
            self.nearby_drop(&link, None);
        }
        Ok(())
    }

    pub fn get_nearby_peers(&self) -> Vec<NearbyPeer> {
        let mut peers: BTreeMap<String, NearbyPeer> = BTreeMap::new();
        let links: Vec<Rc<Link>> = self.nearby.links.borrow().values().cloned().collect();
        for link in links {
            let Some(account_id) = link.account() else { continue };
            let active = !self.nearby_server_reachable() || (link.ready.get() && !link.peer_online());
            let p = peers.entry(account_id.clone()).or_insert_with(|| NearbyPeer {
                conversation_id: self.conversation_id_for_peer(&account_id).ok().flatten(),
                account_id,
                linked: false,
                active: false,
            });
            p.linked |= link.ready.get();
            p.active |= active;
        }
        peers.into_values().collect()
    }

    // --- links --------------------------------------------------------------------------------

    fn nearby_link(&self, id: &str) -> Option<Rc<Link>> {
        self.nearby.links.borrow().get(id).cloned()
    }

    /// Makes room for one more link; false: there is none. Links on which nobody was told
    /// anything go first, the oldest first; one still in its handshake (it may be a contact's)
    /// only once it takes long; one with a contact never.
    fn nearby_make_room(&self, outgoing: bool) -> bool {
        let victim = {
            let links = self.nearby.links.borrow();
            let incoming_full = !outgoing && links.values().filter(|l| !l.outgoing).count() >= MAX_INCOMING;
            if links.len() < MAX_LINKS && !incoming_full {
                return true;
            }
            links
                .values()
                // Someone else's link does not take the place of one we opened.
                .filter(|l| !l.engaged() && (outgoing || !l.outgoing))
                .filter(|l| l.announces.get() > 0 || l.opened.elapsed() >= l.timing.stalled)
                .min_by_key(|l| (l.announces.get() == 0, l.opened))
                .cloned()
        };
        match victim {
            Some(l) => {
                self.nearby_drop(&l, Some("limit"));
                true
            }
            None => false,
        }
    }

    /// Runs one of the two tasks of a link. A panic in it closes the link: without the task it
    /// would stay there for good, taking bytes nobody reads (as for envelopes, engine/net.rs).
    fn nearby_task(self: &Rc<Self>, link: &Rc<Link>, task: impl Future<Output = ()> + 'static) {
        let (me, link) = (self.clone(), link.clone());
        spawn_local(async move {
            if AssertUnwindSafe(task).catch_unwind().await.is_err() {
                log::error!("nearby: panic on a link; closing it");
                me.nearby_drop(&link, Some("protocol"));
            }
        });
    }

    fn nearby_server_reachable(&self) -> bool {
        self.conn_state.get() == ConnState::Online && !self.nearby.failing.get()
    }

    /// Sending through the server fails although the connection looks up (or works again): the
    /// phone may have lost the network without noticing yet.
    pub(super) fn nearby_server_failing(&self, failing: bool) {
        if self.nearby.failing.replace(failing) != failing {
            self.nearby_told_connection();
        }
    }

    fn nearby_emit_bytes(&self, link: &Link, bytes: &[u8]) {
        self.emit("nearby_link_send", &json!({ "link_id": link.id, "data": b64(bytes) }));
    }

    /// Forgets a link. `reason`: the other side is told, and the platform to close it; None: it
    /// is closed already.
    fn nearby_drop(&self, link: &Rc<Link>, reason: Option<&str>) {
        if link.closed.replace(true) {
            return;
        }
        {
            let mut links = self.nearby.links.borrow_mut();
            if links.get(&link.id).is_some_and(|l| Rc::ptr_eq(l, link)) {
                links.remove(&link.id);
            }
        }
        // Whoever waits for an answer on it learns that none will come.
        link.waits.borrow_mut().clear();
        link.key_waits.borrow_mut().clear();
        link.queue.borrow_mut().clear();
        link.arrived.notify_one();
        link.work.notify_one();
        if let Some(reason) = reason {
            log::info!("nearby: closing a link ({reason})");
            // They may not notice otherwise before they next write.
            if let Ok(bytes) = self.nearby_crypto(link, |c| c.bye()) {
                self.nearby_emit_bytes(link, &bytes);
            }
            self.emit("nearby_link_close", &json!({ "link_id": link.id, "reason": reason }));
        }
        self.nearby_peers_changed();
        // Another link to the same contact takes over.
        self.nearby_wake();
    }

    pub(super) fn nearby_close_all(&self, reason: &str) {
        let links: Vec<Rc<Link>> = self.nearby.links.borrow().values().cloned().collect();
        for link in links {
            self.nearby_drop(&link, Some(reason));
        }
        self.nearby.secrets.borrow_mut().clear();
        self.nearby.contacts.borrow_mut().take();
    }

    fn nearby_peers_changed(&self) {
        let now = self.get_nearby_peers();
        if *self.nearby.announced_peers.borrow() != now {
            self.nearby.announced_peers.replace(now.clone());
            self.emit("nearby_peers", &json!({ "peers": now }));
        }
    }

    /// Something about a contact changed (blocked, removed): a link with someone who no longer
    /// counts ends. If they were never told that we know them it stays, as a stranger's: its end
    /// just now would tell them.
    pub(super) fn nearby_check_contact(&self, account_id: &str) {
        self.nearby.contacts.borrow_mut().take();
        let links: Vec<Rc<Link>> =
            self.nearby.links.borrow().values().filter(|l| l.account().as_deref() == Some(account_id)).cloned().collect();
        if !links.is_empty() && !self.nearby_allows(account_id) {
            for link in links {
                if link.engaged() {
                    self.nearby_drop(&link, Some("contact"));
                } else {
                    link.peer.borrow_mut().take();
                }
            }
            self.nearby_peers_changed();
        }
    }

    /// The connection to the server came or went: linked contacts are told, so that they know
    /// whether what they send us through the server reaches us.
    pub(super) fn nearby_connection_changed(&self) {
        self.nearby.failing.set(false);
        self.nearby_told_connection();
    }

    /// Renews our certificate if nearby mode is on and the server is there.
    pub(super) fn nearby_keep_certificate(self: &Rc<Self>) {
        if self.get_nearby_settings().enabled && self.nearby_server_reachable() {
            let me = self.clone();
            spawn_local(async move { me.nearby_refresh_certificate().await });
        }
    }

    fn nearby_told_connection(&self) {
        let links: Vec<Rc<Link>> = self.nearby.links.borrow().values().cloned().collect();
        if links.is_empty() {
            return;
        }
        let online = self.nearby_server_reachable();
        for link in links.iter().filter(|l| l.ready.get() && l.told_online.get() != online) {
            if let Err(e) = self.nearby_send_state(link) {
                log::warn!("nearby: {e}");
            }
        }
        self.nearby_peers_changed();
        self.nearby_wake();
    }

    // --- who counts ---------------------------------------------------------------------------

    /// The accounts we recognise on a link and may tell who we are, those talked to last first;
    /// `only`: just this one, if it counts.
    fn nearby_contacts(&self, only: Option<&str>) -> Result<Vec<(String, PublicKey)>> {
        let me = self.me()?;
        let rows: Vec<(String, Vec<u8>)> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(
                "SELECT i.account_id, i.identity_key FROM identities i
                   JOIN contacts c ON c.account_id = i.account_id
                   LEFT JOIN conversations v ON v.peer_account_id = i.account_id
                  WHERE c.blocked = 0 AND i.account_id != ?1 AND (?2 IS NULL OR i.account_id = ?2)
                    AND (c.is_contact = 1 OR c.chat_accepted = 1 OR COALESCE(v.accepted, 0) = 1)
                  ORDER BY COALESCE(v.updated_at, c.updated_at) DESC LIMIT ?3",
            )?;
            let rows = st.query_map(params![me, only, MAX_CONTACTS], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        Ok(rows
            .into_iter()
            // As for the server path: nothing goes out for a key the public log was not asked about.
            .filter(|(id, key)| !self.is_bot(id) && self.kt_vouched(id, key))
            .filter_map(|(id, key)| Some((id, *IdentityKey::decode(&key).ok()?.public_key())))
            .collect())
    }

    /// [`Self::nearby_contacts`] of all, kept for a moment: every link needs it twice. Whoever is
    /// told anything is looked up again ([`Self::nearby_allows`]).
    fn nearby_all_contacts(&self) -> Result<Rc<Vec<(String, PublicKey)>>> {
        if let Some((at, list)) = &*self.nearby.contacts.borrow() {
            if at.elapsed() < CONTACTS_FOR {
                return Ok(list.clone());
            }
        }
        let list = Rc::new(self.nearby_contacts(None)?);
        *self.nearby.contacts.borrow_mut() = Some((Instant::now(), list.clone()));
        Ok(list)
    }

    fn nearby_allows(&self, account_id: &str) -> bool {
        self.nearby_contacts(Some(account_id)).is_ok_and(|v| !v.is_empty())
    }

    fn nearby_secret(&self, account_id: &str, key: &PublicKey) -> Result<Zeroizing<[u8; 32]>> {
        if let Some((k, s)) = self.nearby.secrets.borrow().get(account_id) {
            if k == key {
                return Ok(s.clone());
            }
        }
        let secret = wire::pair_secret(self.session()?.keys.identity.private_key(), key)?;
        self.nearby.secrets.borrow_mut().insert(account_id.to_string(), (*key, secret.clone()));
        Ok(secret)
    }

    // --- handshake ----------------------------------------------------------------------------

    /// Works through what arrives on a link, one frame after the other, until it closes.
    async fn nearby_worker(self: Rc<Self>, link: Rc<Link>) {
        while !link.closed.get() {
            let max = if link.engaged() { wire::MAX_FRAME } else { wire::MAX_FRAME_STRANGER };
            let next = link.reader.borrow_mut().next(max);
            let handled = match next {
                Ok(Some(body)) => self.nearby_frame(&link, body).await,
                Ok(None) => {
                    let due = link.due();
                    tokio::select! {
                        _ = link.arrived.notified() => Ok(()),
                        _ = async { sleep_until(due.unwrap().0).await }, if due.is_some() => match due.unwrap().1 {
                            Due::Close(reason) => {
                                // Something came, or an answer is awaited, since this was planned.
                                if link.due().is_some_and(|(at, d)| matches!(d, Due::Close(_)) && at <= Instant::now()) {
                                    self.nearby_drop(&link, Some(reason));
                                }
                                Ok(())
                            }
                            Due::Ping => self.nearby_ping(&link),
                        },
                    }
                }
                Err(e) => Err(e),
            };
            if let Err(e) = handled {
                log::warn!("nearby: {e}");
                self.nearby_drop(&link, Some("protocol"));
            }
        }
    }

    fn nearby_ping(&self, link: &Link) -> Result<()> {
        let bytes = self.nearby_crypto(link, |c| c.ping())?;
        link.pinged.set(Some(Instant::now()));
        self.nearby_emit_bytes(link, &bytes);
        // The link's task waits for the answer from now on.
        link.arrived.notify_one();
        Ok(())
    }

    async fn nearby_frame(self: &Rc<Self>, link: &Rc<Link>, body: Vec<u8>) -> Result<()> {
        #[cfg(test)]
        assert!(!self.nearby.panic_next.take(), "asked for by a test");
        if !link.engaged() {
            link.frames.set(link.frames.get() + 1);
            if link.frames.get() > MAX_FRAMES_STRANGER {
                return Err(CoreError::invalid("too much from someone we do not know"));
            }
        }
        let hello = match &mut *link.stage.borrow_mut() {
            Stage::Hello(h) => Some(h.take().ok_or_else(|| CoreError::internal("a link without its hello"))?),
            Stage::Open(_) => None,
        };
        if let Some(hello) = hello {
            let crypto = hello.finish(&body)?;
            *link.stage.borrow_mut() = Stage::Open(Box::new(crypto));
            let visible = self.get_nearby_settings().visibility == NearbyVisibility::Contacts;
            // Without a certificate no one would link with us: then nobody learns who we are.
            let contacts = if visible && self.nearby_certificate().is_some() { self.nearby_all_contacts()? } else { Rc::default() };
            return self.nearby_announce(link, &contacts);
        }
        let message = self.nearby_crypto(link, |c| c.open(&body))?;
        // It is alive: of several links to the same device this one stays.
        if link.contested.replace(false) {
            for other in self.nearby_same_device(link) {
                self.nearby_drop(&other, Some("duplicate"));
            }
        }
        match message {
            LinkMessage::Announce(tags) => self.nearby_announced(link, tags),
            LinkMessage::Ping => {
                let bytes = self.nearby_crypto(link, |c| c.pong())?;
                self.nearby_emit_bytes(link, &bytes);
                Ok(())
            }
            LinkMessage::Pong => Ok(()),
            LinkMessage::Bye => {
                self.nearby_drop(link, Some("bye"));
                Ok(())
            }
            LinkMessage::Pair(sealed) => {
                let plain = {
                    let mut peer = link.peer.borrow_mut();
                    let channel = peer.as_mut().and_then(|p| p.channel.as_mut());
                    channel.ok_or_else(|| CoreError::invalid("a message from nobody we know"))?.open(&sealed)?
                };
                self.nearby_message(link, PairMessage::decode(&plain)?).await
            }
        }
    }

    fn nearby_crypto<T>(&self, link: &Link, f: impl FnOnce(&mut LinkCrypto) -> Result<T>) -> Result<T> {
        match &mut *link.stage.borrow_mut() {
            Stage::Open(c) => f(c),
            Stage::Hello(_) => Err(CoreError::internal("a link with no keys yet")),
        }
    }

    /// Lets the first of `contacts` recognise us on this link; with none, sends noise.
    fn nearby_announce(&self, link: &Link, contacts: &[(String, PublicKey)]) -> Result<()> {
        let me = *self.session()?.keys.identity.public_key();
        // A contact whose key is unusable does not count; the others do.
        let known: Vec<_> =
            contacts.iter().filter_map(|(id, key)| Some((id, self.nearby_secret(id, key).ok()?))).take(wire::TAGS).collect();
        let bytes = self.nearby_crypto(link, |c| {
            let tags = known.iter().map(|(_, s)| c.our_tag(s, &me)).collect();
            c.announce(tags)
        })?;
        link.revealed.borrow_mut().extend(known.iter().map(|(id, _)| id.to_string()));
        self.nearby_emit_bytes(link, &bytes);
        Ok(())
    }

    /// The other side's tags: is one of our contacts among them?
    fn nearby_announced(&self, link: &Rc<Link>, tags: Vec<[u8; wire::TAG_LEN]>) -> Result<()> {
        link.announces.set(link.announces.get().saturating_add(1));
        if link.announces.get() > MAX_ANNOUNCES {
            return Err(CoreError::invalid("too many announces"));
        }
        if link.account().is_some() {
            return Ok(());
        }
        let tags: HashSet<[u8; wire::TAG_LEN]> = tags.into_iter().collect();
        let mut found = None;
        // To the end whether one is found or not: the time it takes says nothing either.
        for (id, key) in self.nearby_all_contacts()?.iter() {
            let Ok(secret) = self.nearby_secret(id, key) else { continue };
            if tags.contains(&self.nearby_crypto(link, |c| Ok(c.their_tag(&secret, key)))?) {
                found.get_or_insert((id.clone(), *key));
            }
        }
        let Some((account, key)) = found.filter(|(id, _)| self.nearby_allows(id)) else { return Ok(()) };
        *link.peer.borrow_mut() = Some(Peer { account, key, channel: None, device: None, online: false, vouched_until: 0 });
        if self.get_nearby_settings().visibility == NearbyVisibility::Contacts {
            self.nearby_reveal(link)?;
        } else {
            // They do not learn that we are here. A message of ours may be waiting for them.
            link.work.notify_one();
        }
        self.nearby_peers_changed();
        Ok(())
    }

    /// Opens the channel with the contact recognised on this link, telling them first who we are
    /// if no announce did (we hide, or they are far down our list).
    fn nearby_reveal(&self, link: &Link) -> Result<()> {
        let recognised = link.peer.borrow().as_ref().filter(|p| p.channel.is_none()).map(|p| (p.account.clone(), p.key));
        let Some((account, key)) = recognised else { return Ok(()) };
        if self.nearby_certificate().is_none() {
            log::warn!("nearby: no recent certificate of our own; not linking");
            return Ok(());
        }
        if !link.revealed.borrow().contains(&account) {
            self.nearby_announce(link, &[(account.clone(), key)])?;
        }
        let s = self.session()?;
        let channel = self.nearby_crypto(link, |c| c.pair_channel(s.keys.identity.private_key(), &s.account.account_id, &key, &account))?;
        if let Some(p) = link.peer.borrow_mut().as_mut() {
            p.channel = Some(channel);
        }
        link.proof_due.set(Some(Instant::now() + link.timing.handshake));
        link.arrived.notify_one();
        self.nearby_send_state(link)
    }

    fn nearby_send_state(&self, link: &Link) -> Result<()> {
        let online = self.nearby_server_reachable();
        let device = self.session()?.account.device_id as u8;
        let certificate = self.nearby_certificate().ok_or_else(|| CoreError::internal("no recent certificate of our own"))?;
        self.nearby_send(link, &PairMessage::State { device, online, certificate })?;
        link.told_online.set(online);
        Ok(())
    }

    fn nearby_send(&self, link: &Link, message: &PairMessage) -> Result<()> {
        if link.closed.get() {
            return Err(CoreError::network("the link is closed"));
        }
        let sealed = {
            let mut peer = link.peer.borrow_mut();
            let channel = peer.as_mut().and_then(|p| p.channel.as_mut());
            channel.ok_or_else(|| CoreError::internal("no channel on this link"))?.seal(&message.encode())?
        };
        let bytes = self.nearby_crypto(link, |c| c.wrap(&sealed))?;
        self.nearby_emit_bytes(link, &bytes);
        Ok(())
    }

    /// The other links on which the device at the end of `link` has proven who it is.
    fn nearby_same_device(&self, link: &Rc<Link>) -> Vec<Rc<Link>> {
        let who = (link.account(), link.device());
        let links = self.nearby.links.borrow();
        links.values().filter(|l| !Rc::ptr_eq(l, link) && l.ready.get() && (l.account(), l.device()) == who).cloned().collect()
    }

    /// The contact proved who they are and said which device this is.
    fn nearby_ready(&self, link: &Rc<Link>) -> Result<()> {
        link.ready.set(true);
        // Both phones may have connected to each other, or they came back while their old link
        // is dead without our knowing. Of the links to one device both sides keep the one with
        // the lowest hash; an older one that wins first has to show that it is alive.
        let others = self.nearby_same_device(link);
        if let Some(first) = others.iter().min_by_key(|l| l.hash()) {
            if link.hash() < first.hash() {
                for other in &others {
                    self.nearby_drop(other, Some("duplicate"));
                }
            } else {
                first.contested.set(true);
                self.nearby_ping(first)?;
            }
        }
        self.nearby_peers_changed();
        self.nearby_wake();
        Ok(())
    }

    // --- receiving ------------------------------------------------------------------------------

    async fn nearby_message(self: &Rc<Self>, link: &Rc<Link>, message: PairMessage) -> Result<()> {
        let account = link.account().ok_or_else(|| CoreError::internal("a link with nobody"))?;
        if let PairMessage::State { device, online, certificate } = message {
            let device = device as u32;
            if !super::valid_device_id(device) || link.device().is_some_and(|d| d != device) {
                return Err(CoreError::invalid("an invalid device"));
            }
            // The identity key is every device's, also a removed one's: the server's word that
            // this is one of the account now comes before anything else.
            let key = link.peer.borrow().as_ref().map(|p| p.key);
            let key = key.ok_or_else(|| CoreError::internal("a link with nobody"))?;
            let vouched_until = match self.nearby_vouched(&certificate, &account, &key, device) {
                Ok(until) => until,
                Err(e) => {
                    log::warn!("nearby: not linking with {account}.{device}: {e}");
                    self.nearby_drop(link, Some("contact"));
                    return Ok(());
                }
            };
            if let Some(p) = link.peer.borrow_mut().as_mut() {
                p.device = Some(device);
                p.online = online;
                p.vouched_until = vouched_until;
            }
            if !link.ready.get() {
                return self.nearby_ready(link);
            }
            self.nearby_peers_changed();
            link.work.notify_one();
            return Ok(());
        }
        let device =
            link.device().filter(|_| link.ready.get()).ok_or_else(|| CoreError::invalid("a message before the first one"))?;
        // Blocked or removed since the link opened, here or on another of our devices, or not
        // vouched for anymore.
        if !self.nearby_holds(link, &account) {
            self.nearby_drop(link, Some("contact"));
            return Ok(());
        }
        match message {
            PairMessage::State { .. } | PairMessage::Unknown => {}
            PairMessage::Ack { n } => self.nearby_answered(link, n, Verdict::Taken),
            PairMessage::Nack { n, session } => {
                self.nearby_answered(link, n, if session { Verdict::Session } else { Verdict::Later })
            }
            PairMessage::NeedKeys => {
                self.nearby_slow_down(link).await;
                let keys = self.nearby_own_keys().unwrap_or_else(|e| {
                    log::warn!("nearby: no keys to give: {e}");
                    None
                });
                if !link.closed.get() {
                    self.nearby_send(link, &PairMessage::Keys(keys))?;
                }
            }
            PairMessage::Keys(mut keys) => {
                for w in link.key_waits.borrow_mut().drain(..) {
                    let _ = w.send(keys.take());
                }
            }
            PairMessage::Msg { n, ts, kind, eph, content } => {
                self.nearby_slow_down(link).await;
                let verdict = match self.nearby_receive(&account, device, kind, &content, ts).await {
                    Ok(v) => v,
                    Err(e) => {
                        log::warn!("nearby: a message could not be handled: {e}");
                        Verdict::Later
                    }
                };
                if !eph && !link.closed.get() {
                    let answer = match verdict {
                        Verdict::Taken => PairMessage::Ack { n },
                        v => PairMessage::Nack { n, session: v == Verdict::Session },
                    };
                    self.nearby_send(link, &answer)?;
                }
            }
        }
        Ok(())
    }

    /// Whether the contact at the end of an open link still counts.
    fn nearby_holds(&self, link: &Link, account: &str) -> bool {
        link.peer.borrow().as_ref().is_some_and(|p| now_ms() <= p.vouched_until) && self.nearby_allows(account)
    }

    fn nearby_answered(&self, link: &Link, n: u64, verdict: Verdict) {
        if let Some(w) = link.waits.borrow_mut().remove(&n) {
            let _ = w.send(verdict);
        }
    }

    /// No server limits how much a contact sends here: past a burst it is taken slowly.
    async fn nearby_slow_down(&self, link: &Link) {
        let (since, n) = link.burst.get();
        if since.elapsed() > Duration::from_secs(10) {
            link.burst.set((Instant::now(), 1));
        } else {
            link.burst.set((since, n.saturating_add(1)));
            if n >= BURST {
                sleep(Duration::from_millis(500)).await;
            }
        }
    }

    /// A Signal message from `device` of `account`, the account the link proved.
    async fn nearby_receive(self: &Rc<Self>, account: &str, device: u32, kind: u8, bytes: &[u8], ts: i64) -> Result<Verdict> {
        // Signal and pre-key messages only: nothing sealed (it would name its own sender), no
        // group message.
        if kind != 2 && kind != 3 {
            return Ok(Verdict::Later);
        }
        let device_id = DeviceId::new(device as u8).map_err(|_| CoreError::internal("bad source device"))?;
        let sender = ProtocolAddress::new(account.to_string(), device_id);
        let result = self.decrypt_pairwise(&sender, kind, bytes).await?;
        self.process_identity_conflicts()?;
        let plaintext = match result {
            Ok(p) => p,
            Err(SignalProtocolError::DuplicatedMessage(..)) => return Ok(Verdict::Taken),
            Err(SignalProtocolError::UntrustedIdentity(_)) => return Ok(Verdict::Later),
            Err(e) => {
                // No resend is asked for, as it would be for a message from the server: the
                // sender starts a new session on this link and sends it again.
                log::warn!("nearby: cannot decrypt a message from {sender}: {e}");
                return Ok(Verdict::Session);
            }
        };
        match Content::decode(&plaintext) {
            Ok(content) => self.nearby_content(account, device, content, ts).await,
            Err(e) => {
                log::warn!("nearby: undecodable content from {sender}: {e}");
                Ok(Verdict::Later)
            }
        }
    }

    /// Applies what a contact sent over a link: messages of the direct chat and changes to them,
    /// receipts and typing. Anything else waits for the server.
    async fn nearby_content(self: &Rc<Self>, account: &str, device: u32, content: Content, ts: i64) -> Result<Verdict> {
        match content {
            Content::Data(mut dm) if fits_nearby(&dm) => {
                if !crate::util::is_id(&dm.id) || target_of(&dm).is_some_and(|t| !crate::util::is_id(t)) {
                    return Ok(Verdict::Later);
                }
                if self.nearby_seen(account, &dm)? {
                    return Ok(Verdict::Taken);
                }
                // About a message that is not here (it waits on the server, or in the sender's
                // outbox): it comes after it, from the server.
                if let Some(target) = target_of(&dm) {
                    if self.message_row(target)?.is_none() {
                        return Ok(Verdict::Later);
                    }
                }
                // These make us ask the server, which is not there; the server's copy has them.
                (dm.via_alias, dm.profile_key, dm.kt) = (None, None, None);
                let (id, sent_at) = (dm.id.clone(), dm.sent_at);
                let change = latest_wins(&dm).map(|(kind, target)| (kind, target.to_string()));
                self.nearby.applying.borrow_mut().insert(id.clone());
                let applied = self.handle_data(account, device, dm, false, 0).await;
                self.nearby.applying.borrow_mut().remove(&id);
                applied?;
                self.nearby_remember(account, &id, change, sent_at)?;
                Ok(Verdict::Taken)
            }
            Content::Receipt { kind, ids } => {
                self.apply_receipts(account, kind, &ids, ts.min(now_ms()))?;
                Ok(Verdict::Taken)
            }
            Content::Typing { typing, group_id: None, status } => {
                self.handle_typing(account, typing, None, status)?;
                Ok(Verdict::Taken)
            }
            _ => Ok(Verdict::Later),
        }
    }

    /// Whether the message being stored came over a link (engine/receive.rs marks it).
    pub(super) fn came_nearby(&self, id: &str) -> bool {
        self.nearby.applying.borrow().contains(id)
    }

    /// Whether a direct message from `sender` has nothing to do here anymore: it already came
    /// over a link, or it is a change older than one that did.
    pub(super) fn nearby_seen(&self, sender: &str, dm: &DataMessage) -> Result<bool> {
        let db = self.db.borrow();
        let exists = |sql: &str, p: &[&dyn rusqlite::ToSql]| -> Result<bool> {
            Ok(db.conn.query_row(sql, p, |_| Ok(())).optional()?.is_some())
        };
        if exists("SELECT 1 FROM nearby_seen WHERE sender = ?1 AND id = ?2", params![sender, seen_hash(&dm.id)])? {
            return Ok(true);
        }
        match latest_wins(dm) {
            Some((change, target)) => exists(
                "SELECT 1 FROM nearby_seen WHERE sender = ?1 AND change = ?2 AND target = ?3 AND sent_at > ?4 LIMIT 1",
                params![sender, change, seen_hash(target), dm.sent_at],
            ),
            None => Ok(false),
        }
    }

    fn nearby_remember(&self, sender: &str, id: &str, change: Option<(&str, String)>, sent_at: i64) -> Result<()> {
        let now = now_ms();
        let (change, target) = change.map(|(c, t)| (c, seen_hash(&t))).unzip();
        // As the change itself was applied: a time far ahead must not outrank all later ones.
        let sent_at = sent_at.min(now + MAX_AHEAD_MS);
        self.db.borrow().conn.execute(
            "INSERT OR IGNORE INTO nearby_seen (sender, id, change, target, sent_at, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![sender, seen_hash(id), change, target, sent_at, now],
        )?;
        Ok(())
    }

    /// Forgets what the server cannot bring anymore (engine/net.rs `maintenance_loop`).
    pub(super) fn nearby_prune(&self) {
        if let Err(e) = self.db.borrow().conn.execute("DELETE FROM nearby_seen WHERE at < ?1", [now_ms() - SEEN_MS]) {
            log::warn!("nearby: {e}");
        }
    }

    // --- sending ----------------------------------------------------------------------------------

    /// The best link to a contact: one on which both know each other if there is one, and of
    /// those the one that showed life last.
    fn nearby_link_to(&self, account: &str) -> Option<Rc<Link>> {
        let links = self.nearby.links.borrow();
        links.values().filter(|l| l.account().as_deref() == Some(account)).max_by_key(|l| (l.ready.get(), l.heard.get())).cloned()
    }

    /// The account a job is for, if it may go over a link: messages of a direct chat without
    /// attachments, changes to them, and receipts.
    fn nearby_recipient(&self, job: &Job) -> Result<Option<String>> {
        let conversation_id = match job {
            Job::Message { message_id } => match self.message_row(message_id)? {
                Some(m) if m.attachments.is_empty() && !m.deleted && m.view_once == 0 => m.conversation_id,
                _ => return Ok(None),
            },
            Job::Data { conversation_id, data } if fits_nearby(data) => conversation_id.clone(),
            Job::Account { account_id, content: Content::Receipt { .. } } => return Ok(Some(account_id.clone())),
            _ => return Ok(None),
        };
        Ok(self.conversation_row(&conversation_id)?.peer_account_id)
    }

    /// Whether the user did this, for this contact: worth showing ourselves for when we are
    /// visible to nobody. Not what the app does by itself (the assistant's answers, positions of
    /// a live location, screenshot notices, names of sessions) nor what the contact can cause (a
    /// message sent again because they asked).
    fn nearby_by_user(&self, w: &Waiting) -> Result<bool> {
        Ok(match &w.job {
            Job::Message { message_id } => w.first && self.message_row(message_id)?.is_some_and(|m| m.assistant.is_none()),
            Job::Data { data: d, .. } => {
                d.reaction.is_some()
                    || d.edit.is_some()
                    || d.delete.is_some()
                    || d.pin.is_some()
                    || d.poll_vote.is_some()
                    || d.poll_close.is_some()
                    || d.prompt_answer.is_some()
                    || d.prompt_cancel.is_some()
                    || d.stop.is_some()
                    || d.timer_update
                    || d.screenshot_notices.is_some()
            }
            _ => false,
        })
    }

    /// Something may have to go over a link: each looks for itself.
    pub(super) fn nearby_wake(&self) {
        for link in self.nearby.links.borrow().values() {
            link.work.notify_one();
        }
    }

    fn nearby_waiting(&self, id: i64, job: Job) -> Result<Waiting> {
        let first = match &job {
            Job::Message { message_id } => self.message_row(message_id)?.is_some_and(|m| m.status == "pending"),
            _ => false,
        };
        Ok(Waiting { id, job, first })
    }

    /// An outbox job about to go to the server, which we reach: if its recipient is linked and
    /// does not, the link gets it as well. Never waits.
    pub(super) fn nearby_offer(&self, id: i64, job: &Job) {
        if self.nearby.links.borrow().is_empty() || !self.nearby_server_reachable() {
            return;
        }
        let offer = || -> Result<()> {
            let Some(peer) = self.nearby_recipient(job)? else { return Ok(()) };
            let Some(link) = self.nearby_link_to(&peer).filter(|l| l.ready.get() && !l.peer_online()) else { return Ok(()) };
            // Tried again by the outbox: once is enough here.
            let known = link.queue.borrow().iter().any(|w| w.id == id);
            if known || link.queue.borrow().len() >= MAX_QUEUE || self.nearby_state(id)? != Some(NOT_YET) {
                return Ok(());
            }
            link.queue.borrow_mut().push_back(self.nearby_waiting(id, job.clone())?);
            link.work.notify_one();
            Ok(())
        };
        if let Err(e) = offer() {
            log::warn!("nearby: job {id}: {e}");
        }
    }

    /// `outbox.nearby` of a job.
    fn nearby_state(&self, id: i64) -> Result<Option<i64>> {
        let db = self.db.borrow();
        Ok(db.conn.query_row("SELECT nearby FROM outbox WHERE id = ?1", [id], |r| r.get(0)).optional()?)
    }

    /// The task of a link that sends: one message after the other, each with its answer.
    async fn nearby_sender(self: Rc<Self>, link: Rc<Link>) {
        while !link.closed.get() {
            if let Some(peer) = link.account() {
                if let Err(e) = self.nearby_send_waiting(&link, &peer).await {
                    log::warn!("nearby: {e}");
                }
                if link.closed.get() {
                    return;
                }
            }
            link.work.notified().await;
        }
    }

    /// Sends what was offered to this link, then, while the server cannot be reached, what waits
    /// for its contact in the outbox.
    async fn nearby_send_waiting(&self, link: &Rc<Link>, peer: &str) -> Result<()> {
        let mut after = 0i64;
        loop {
            // Another link to them may be the better one by now: it was woken too.
            let mine = self.nearby_link_to(peer).is_some_and(|l| Rc::ptr_eq(&l, link));
            if link.closed.get() || !mine || !self.nearby_allows(peer) {
                return Ok(());
            }
            let offered = link.queue.borrow_mut().pop_front();
            let waiting = match offered {
                Some(w) => w,
                None if self.nearby_server_reachable() => return Ok(()),
                None => {
                    let next: Option<(i64, String)> = self
                        .db
                        .borrow()
                        .conn
                        .query_row("SELECT id, job FROM outbox WHERE id > ?1 AND nearby = ?2 ORDER BY id LIMIT 1", [after, NOT_YET], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })
                        .optional()?;
                    let Some((id, json)) = next else { return Ok(()) };
                    after = id;
                    let Ok(job) = serde_json::from_str::<Job>(&json) else { continue };
                    if self.nearby_recipient(&job)?.as_deref() != Some(peer) {
                        continue;
                    }
                    self.nearby_waiting(id, job)?
                }
            };
            if !link.ready.get() {
                // Visible to nobody, or the proof is still on its way: what is sent then starts
                // this again (`nearby_ready`).
                if link.engaged() {
                    return Ok(());
                }
                if self.nearby_by_user(&waiting)? {
                    return self.nearby_reveal(link);
                }
                continue;
            }
            if !self.nearby_holds(link, peer) {
                self.nearby_drop(link, Some("contact"));
                return Ok(());
            }
            if let Err(e) = self.nearby_send_one(link, peer, &waiting).await {
                log::warn!("nearby: job {}: {e}", waiting.id);
            }
        }
    }

    /// Sends one job over the link and notes the answer. The job stays in the outbox.
    async fn nearby_send_one(&self, link: &Rc<Link>, peer: &str, w: &Waiting) -> Result<()> {
        // Not what `deliver_data` (engine/send.rs) adds for the server's sake: the profile key,
        // the head of the key log, the alias. The copy the server delivers has them.
        let content = match &w.job {
            Job::Message { message_id } => match self.build_data_message(message_id).await? {
                Some((_, data)) => Content::Data(data),
                None => return Ok(()),
            },
            Job::Data { data, .. } => Content::Data(data.clone()),
            Job::Account { content, .. } => content.clone(),
            _ => return Ok(()),
        };
        let state = match self.nearby_deliver(link, peer, &content).await? {
            Some(Verdict::Taken) => DELIVERED,
            Some(_) => LEFT_TO_SERVER,
            // The link closed first: the next one tries again.
            None => return Ok(()),
        };
        self.db.borrow().conn.execute("UPDATE outbox SET nearby = ?2 WHERE id = ?1", [w.id, state])?;
        if let (Job::Message { message_id }, DELIVERED, true) = (&w.job, state, w.first) {
            self.mark_nearby(message_id)?;
            // Their receipt may have been faster than this: then the status stays.
            self.set_message_status(message_id, "sent")?;
            self.emit_message(message_id, false);
        }
        Ok(())
    }

    /// Sends `content` to the device at the other end and waits for its answer. None: the link
    /// closed first.
    async fn nearby_deliver(&self, link: &Rc<Link>, peer: &str, content: &Content) -> Result<Option<Verdict>> {
        let (plaintext, ts) = (content.encode(), content_timestamp(content));
        if plaintext.len() > MAX_CONTENT {
            return Ok(Some(Verdict::Later));
        }
        let Some(device) = link.device() else { return Ok(None) };
        let mut fresh = !self.has_usable_session(peer, device).await?;
        for _ in 0..2 {
            if fresh && !self.nearby_start_session(link, peer, device).await? {
                return Ok(if link.closed.get() { None } else { Some(Verdict::Later) });
            }
            // No `send_lock`: encrypting for one device reads and writes the session without
            // ever waiting, and messages may arrive in any order.
            let Some(m) = self.encrypt_for(peer, &[device], &plaintext).await?.pop() else { return Ok(None) };
            if link.closed.get() {
                return Ok(None);
            }
            let n = link.next_n.get();
            link.next_n.set(n + 1);
            let (tx, rx) = oneshot::channel();
            link.waits.borrow_mut().insert(n, tx);
            let content = unb64(&m.content)?;
            let patience = link.timing.ack + Duration::from_secs((content.len() / SLOWEST) as u64);
            self.nearby_send(link, &PairMessage::Msg { n, ts, kind: m.kind, eph: false, content })?;
            match timeout(patience, rx).await {
                // Their copy of the session is gone or out of step: once more with a new one.
                Ok(Ok(Verdict::Session)) => fresh = true,
                Ok(Ok(v)) => return Ok(Some(v)),
                Ok(Err(_)) => return Ok(None),
                Err(_) => {
                    // A link that does not carry one message holds up all the others.
                    self.nearby_drop(link, Some("timeout"));
                    return Ok(None);
                }
            }
        }
        Ok(Some(Verdict::Later))
    }

    /// Starts a Signal session with the device at the other end from keys it gives us, as from
    /// those the server hands out: the signatures and the pinned identity are checked the same.
    async fn nearby_start_session(&self, link: &Rc<Link>, peer: &str, device: u32) -> Result<bool> {
        let (tx, rx) = oneshot::channel();
        link.key_waits.borrow_mut().push(tx);
        self.nearby_send(link, &PairMessage::NeedKeys)?;
        // The keys are about 2 KB.
        let keys = match timeout(link.timing.ack + Duration::from_secs(10), rx).await {
            Ok(Ok(Some(k))) => k,
            Ok(_) => return Ok(false),
            Err(_) => {
                self.nearby_drop(link, Some("timeout"));
                return Ok(false);
            }
        };
        let Some((_, key)) = self.nearby_contacts(Some(peer))?.pop() else { return Ok(false) };
        let dto = |k: SignedKey| SignedKeyDto { id: k.id, public_key: b64(k.public_key), signature: b64(k.signature) };
        let bundle = DeviceBundleDto {
            device_id: device,
            registration_id: keys.registration_id,
            signed_prekey: dto(keys.signed_prekey),
            kyber_prekey: dto(keys.kyber_prekey),
            prekey: None,
        };
        if let Err(e) = self.start_session(peer, IdentityKey::new(key), &bundle).await? {
            log::error!("nearby: rejecting the keys of {peer}.{device}: {e}");
            return Ok(false);
        }
        Ok(true)
    }

    /// Our current signed pre-key and last-resort Kyber key (the ones on the server).
    fn nearby_own_keys(&self) -> Result<Option<DeviceKeys>> {
        let s = self.session()?;
        let db = self.db.borrow();
        let signed: Option<Vec<u8>> = match db.kv_get_json::<u32>("current_signed_prekey")? {
            Some(id) => db.conn.query_row("SELECT record FROM signed_prekeys WHERE id = ?1", [id], |r| r.get(0)).optional()?,
            None => None,
        };
        let kyber: Option<Vec<u8>> = db
            .conn
            .query_row("SELECT record FROM kyber_prekeys WHERE last_resort = 1 ORDER BY id DESC LIMIT 1", [], |r| r.get(0))
            .optional()?;
        let (Some(signed), Some(kyber)) = (signed, kyber) else { return Ok(None) };
        let (signed, kyber) = (SignedPreKeyRecord::deserialize(&signed)?, KyberPreKeyRecord::deserialize(&kyber)?);
        Ok(Some(DeviceKeys {
            registration_id: s.registration_id,
            signed_prekey: SignedKey {
                id: signed.id()?.into(),
                public_key: signed.public_key()?.serialize().into_vec(),
                signature: signed.signature()?,
            },
            kyber_prekey: SignedKey {
                id: kyber.id()?.into(),
                public_key: kyber.public_key()?.serialize().into_vec(),
                signature: kyber.signature()?,
            },
        }))
    }

    /// Typing goes over a link that is already open both ways, when the server is no use.
    /// Returns whether it went (then the server is not asked).
    pub(super) async fn nearby_ephemeral(&self, peer: &str, content: &Content) -> Result<bool> {
        let Some(link) = self.nearby_link_to(peer).filter(|l| l.ready.get()) else { return Ok(false) };
        if self.nearby_server_reachable() && link.peer_online() {
            return Ok(false);
        }
        let Some(device) = link.device() else { return Ok(false) };
        if !self.nearby_allows(peer) || !self.has_usable_session(peer, device).await? {
            return Ok(false); // never start a session for it
        }
        let Some(m) = self.encrypt_for(peer, &[device], &content.encode()).await?.pop() else { return Ok(false) };
        self.nearby_send(&link, &PairMessage::Msg { n: 0, ts: now_ms(), kind: m.kind, eph: true, content: unb64(&m.content)? })?;
        Ok(true)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "nearby_tests.rs"]
mod tests;
