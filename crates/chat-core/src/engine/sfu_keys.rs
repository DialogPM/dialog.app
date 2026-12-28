//! Media keys of group calls through the media server (engine/group_calls.rs, "large calls").
//!
//! In a large call every participant sends one stream to the media server, which copies it to
//! the others. The media server must not be able to see or hear anything, so every frame is
//! encrypted by its sender before it leaves the device (insertable streams on desktop and web,
//! the frame cryptor on phones) and decrypted by each receiver:
//!
//! * **Format** (the same as libwebrtc's frame cryptor, so phones and computers understand each
//!   other): the first bytes of a frame stay in the clear (1 for Opus, 10 for a VP8 keyframe, 3
//!   for other VP8 frames: the media server reads the keyframe flag and the size there), the
//!   rest is AES-128-GCM with those bytes as additional data, followed by the 12-byte IV, the IV
//!   length and the key index (0..[`KEY_RING`]).
//! * **Keys**: every sender has its own 32-byte key material; the AES key is
//!   PBKDF2-HMAC-SHA256(material, [`RATCHET_SALT`], 100 000, 128 bits). One key per sender, not
//!   one for the call: a media server that relabels streams cannot make one participant's media
//!   pass for another's (it would not decrypt).
//! * **Distribution**: a sender gives its key to each participant's device in a pairwise
//!   end-to-end encrypted signal (`group_key`, which names the sender's tag: the key counts
//!   only for that tag), never through the group (members not in the call, and devices that
//!   left, do not get it). A message that could not be sent is sent again ([`retry_delay_ms`])
//!   for as long as the device is in the call.
//! * **Someone joins**: every sender ratchets its key forward ([`ratchet`]: the next material is
//!   PBKDF2 of the current one, same index) and gives the ratcheted key to the newcomer only.
//!   The others ratchet on their own when a frame no longer decrypts (up to
//!   [`RATCHET_WINDOW`] steps), so the newcomer cannot decrypt anything sent before it joined
//!   and nobody else needs a message. Joins that come close together share one step: the chain
//!   moves at most once in [`RATCHET_INTERVAL_MS`], so a burst of joins stays far inside the
//!   window. A receiver that fell behind anyway (it got no frame of a sender for a long time)
//!   asks that sender for its key (`group_key_request`, engine/group_calls.rs).
//! * **Someone leaves or is removed**: every sender makes a fresh random key under the next
//!   index and gives it to each remaining participant; it starts using it once those messages
//!   went out (at most [`SWITCH_MAX_WAIT_MS`] later) plus [`SWITCH_GRACE_MS`]. From then on,
//!   what the device that left still receives (it may stay connected to the media server for a
//!   moment) is noise.
//! * **An admin removes someone**: besides the new keys, the call moves to another room of the
//!   media server, which the removed account cannot find ([`room_id`] with the secret of a
//!   [`RoomCert`]).
//!
//! [`KeyState::plan`] decides which of the two applies, from who may have our current key and
//! who is in the call now.

use std::collections::BTreeSet;

use hmac::{Hmac, Mac};
use sha2::Sha256;

/// Salt of the key derivation and of the ratchet, the same on every platform.
pub const RATCHET_SALT: &[u8] = b"dialog-sfu-e2ee-v1";
/// Iterations of PBKDF2 (as libwebrtc's frame cryptor and its web counterparts use).
pub const PBKDF2_ROUNDS: u32 = 100_000;
/// Key indexes go round this ring (the frame trailer has one byte for it).
pub const KEY_RING: u8 = 16;
/// How many ratchet steps ahead of its key a receiver tries before it gives up on a frame.
/// THE value for every platform: the apps read it from `GroupCallInfo::ratchet_window` (the
/// desktop's frame worker and the phones' key provider must both use it).
pub const RATCHET_WINDOW: u32 = 8;
/// Our key is ratcheted at most once in this long: joins in between share the next step.
pub const RATCHET_INTERVAL_MS: i64 = 2_000;
/// A sender waits at most this long for a rotated key to go out to everyone before using it...
pub const SWITCH_MAX_WAIT_MS: i64 = 4_000;
/// ...and this long after the last message went out (the others receive and install it).
pub const SWITCH_GRACE_MS: i64 = 300;

/// When to try again after the `attempt`th failed send of a key (1, 2, 4, 8, then every 15 s).
pub fn retry_delay_ms(attempt: u32) -> u64 {
    (1_000u64 << attempt.min(4)).min(15_000)
}

/// One block of PBKDF2-HMAC-SHA256 (32 bytes: all we ever derive).
pub fn pbkdf2_sha256(password: &[u8], salt: &[u8], rounds: u32) -> [u8; 32] {
    let prf = Hmac::<Sha256>::new_from_slice(password).expect("hmac takes any key");
    let mut u = {
        let mut m = prf.clone();
        m.update(salt);
        m.update(&1u32.to_be_bytes());
        m.finalize().into_bytes()
    };
    let mut out = [0u8; 32];
    out.copy_from_slice(&u);
    for _ in 1..rounds {
        let mut m = prf.clone();
        m.update(&u);
        u = m.finalize().into_bytes();
        for (o, x) in out.iter_mut().zip(u.iter()) {
            *o ^= x;
        }
    }
    out
}

/// The next key material of a sender (same index): what receivers compute on their own when a
/// frame does not decrypt with the key they have.
pub fn ratchet(material: &[u8; 32]) -> [u8; 32] {
    pbkdf2_sha256(material, RATCHET_SALT, PBKDF2_ROUNDS)
}

/// The media server's room of a call: an opaque id derived from the call's secret, which only
/// travels in the participants' end-to-end encrypted signaling, and, once an admin removed
/// someone, from the secret of the newest [`RoomCert`] (`epoch`), which the removed account
/// never gets: it cannot find the room the others moved to.
pub fn room_id(secret: &[u8; 32], epoch: Option<&[u8; 32]>) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(secret).expect("hmac takes any key");
    m.update(b"dialog-sfu-room");
    if let Some(e) = epoch {
        m.update(&[1]);
        m.update(e);
    }
    hex::encode(&m.finalize().into_bytes()[..16])
}

/// The stream tag of a device on the media server (it labels its tracks there; the others learn
/// it from its presence, together with `nonce`): derived from the call's secret, the device and
/// a nonce that is new every time the device enters. The media server cannot tell whose it is;
/// a participant can check it, so nobody can announce someone else's tag as its own.
pub fn tag_for(secret: &[u8; 32], account: &str, device: u32, nonce: &[u8; 16]) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(secret).expect("hmac takes any key");
    m.update(b"dialog-sfu-tag");
    m.update(&[0]);
    m.update(account.as_bytes());
    m.update(&[0]);
    m.update(&device.to_be_bytes());
    m.update(nonce);
    hex::encode(&m.finalize().into_bytes()[..12])
}

/// The nonce of a tag as presences carry it (`tn`: 32 hex digits).
pub fn tag_nonce(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 || s.bytes().any(|c| c.is_ascii_uppercase()) {
        return None;
    }
    hex::decode(s).ok()?.try_into().ok()
}

/// An admin's signed word on who was taken out of a call and which room the others use now
/// (`group_room`, only ever sent pairwise). Whoever is in the call hands it to those who join
/// later; they check the signature against the admin's identity key and their own admin list,
/// so neither the removed account nor a server can make one up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomCert {
    /// Counts the rooms of the call (the first room, before any removal, is 0 and has no
    /// certificate).
    pub n: u32,
    /// The room's secret (see [`room_id`]).
    pub secret: [u8; 32],
    /// Every account taken out of the call so far, sorted.
    pub removed: Vec<String>,
    /// The admin who signed.
    pub by: String,
    pub sig: Vec<u8>,
}

impl RoomCert {
    /// What the admin signs.
    pub fn signed_bytes(call_id: &str, group_id: &str, n: u32, secret: &[u8; 32], removed: &[String]) -> Vec<u8> {
        let mut m = b"dialog-call-room-v1\0".to_vec();
        for part in [call_id, group_id] {
            m.extend_from_slice(part.as_bytes());
            m.push(0);
        }
        m.extend_from_slice(&n.to_be_bytes());
        m.extend_from_slice(secret);
        for a in removed {
            m.extend_from_slice(a.as_bytes());
            m.push(b'\n');
        }
        m
    }

    /// Whether this certificate replaces `current`: a later room; between two made at the same
    /// time (two admins), every device picks the same one.
    pub fn newer_than(&self, current: Option<&RoomCert>) -> bool {
        match current {
            None => true,
            Some(c) => self.n > c.n || (self.n == c.n && self.secret < c.secret),
        }
    }
}

/// A tag as the media server accepts it.
pub fn valid_tag(tag: &str) -> bool {
    (8..=32).contains(&tag.len()) && tag.bytes().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
}

#[derive(Clone, PartialEq, Eq)]
pub struct SenderKey {
    pub material: [u8; 32],
    pub index: u8,
}

impl std::fmt::Debug for SenderKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SenderKey(index {})", self.index)
    }
}

impl SenderKey {
    pub fn random(index: u8) -> Self {
        SenderKey { material: rand::random(), index: index % KEY_RING }
    }
}

/// What to do with our own key after the participants changed.
#[derive(Debug, PartialEq, Eq)]
pub enum KeyAction {
    Nothing,
    /// Ratchet (same index) and give the result to these newcomers.
    Ratchet(Vec<(String, u32)>),
    /// Newcomers wait: the key was ratcheted a moment ago. Plan again in this many ms.
    Later(i64),
    /// A new random key under the next index, for all of these.
    Rotate(Vec<(String, u32)>),
}

/// Our sending key in a call and who has it.
#[derive(Debug, Clone)]
pub struct KeyState {
    pub key: SenderKey,
    /// Devices we began to give our current key (or one it was ratcheted from) to: each of them
    /// may have it, whether or not we know that the message went out.
    pub given: BTreeSet<(String, u32)>,
    /// Those of them whose message did go out.
    pub delivered: BTreeSet<(String, u32)>,
    /// Another number for every fresh random key: a message that went out for an earlier key
    /// says nothing about this one.
    pub rotation: u64,
    /// When the key was last ratcheted (0: never).
    pub ratcheted_at: i64,
    /// Ratchet steps since the key was made.
    pub steps: u32,
}

impl KeyState {
    pub fn new() -> Self {
        KeyState {
            key: SenderKey::random(rand::random::<u8>()),
            given: BTreeSet::new(),
            delivered: BTreeSet::new(),
            rotation: rand::random::<u32>() as u64,
            ratcheted_at: 0,
            steps: 0,
        }
    }

    /// What the change to `present` (the other participants of the call who take part through
    /// the media server) means for our key at `now`.
    pub fn plan(&self, present: &BTreeSet<(String, u32)>, now: i64) -> KeyAction {
        if self.given.iter().any(|h| !present.contains(h)) {
            return KeyAction::Rotate(present.iter().cloned().collect());
        }
        let new: Vec<(String, u32)> = present.difference(&self.given).cloned().collect();
        if new.is_empty() {
            return KeyAction::Nothing;
        }
        // A key nobody has is given as it is; one that must move first moves at most once per
        // interval (a clock that went back does not hold the newcomers up).
        let since = now - self.ratcheted_at;
        if !self.given.is_empty() && self.ratcheted_at > 0 && (0..RATCHET_INTERVAL_MS).contains(&since) {
            return KeyAction::Later(RATCHET_INTERVAL_MS - since);
        }
        KeyAction::Ratchet(new)
    }

    /// Applies a plan: the new key and who it is given to. Returns who must get the key now. A
    /// key nobody has yet is not ratcheted (nothing sent with it could be decrypted by anyone).
    pub fn apply(&mut self, action: &KeyAction, now: i64) -> Vec<(String, u32)> {
        match action {
            KeyAction::Nothing | KeyAction::Later(_) => Vec::new(),
            KeyAction::Ratchet(new) => {
                if !self.given.is_empty() {
                    self.key.material = ratchet(&self.key.material);
                    self.ratcheted_at = now.max(1);
                    self.steps += 1;
                }
                self.given.extend(new.iter().cloned());
                new.clone()
            }
            KeyAction::Rotate(all) => {
                self.key = SenderKey::random(self.key.index.wrapping_add(1) % KEY_RING);
                self.given = all.iter().cloned().collect();
                self.delivered.clear();
                self.rotation += 1;
                self.ratcheted_at = 0;
                self.steps = 0;
                all.clone()
            }
        }
    }

    /// A key message to `device` went out for the key of `rotation`: it has our key, unless we
    /// made a fresh one meanwhile or it left.
    pub fn sent(&mut self, rotation: u64, device: &(String, u32)) -> bool {
        rotation == self.rotation && self.given.contains(device) && self.delivered.insert(device.clone())
    }

    /// Whether everyone we gave the current key to was sent it.
    pub fn all_delivered(&self) -> bool {
        self.given.is_subset(&self.delivered)
    }
}

impl Default for KeyState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[(&str, u32)]) -> BTreeSet<(String, u32)> {
        items.iter().map(|(a, d)| (a.to_string(), *d)).collect()
    }

    #[test]
    fn pbkdf2_matches_known_vectors() {
        // RFC 7914 section 11 / common PBKDF2-HMAC-SHA256 test vectors.
        assert_eq!(hex::encode(pbkdf2_sha256(b"password", b"salt", 1)), "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b");
        assert_eq!(hex::encode(pbkdf2_sha256(b"password", b"salt", 2)), "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43");
        assert_eq!(hex::encode(pbkdf2_sha256(b"password", b"salt", 4096)), "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a");
    }

    /// The same vector is in app/src/lib/frameCryptoFormat.test.ts (WebCrypto): the phones,
    /// the computers and the core ratchet alike.
    #[test]
    fn ratchet_vector_shared_with_the_apps() {
        let m: [u8; 32] = std::array::from_fn(|i| i as u8);
        assert_eq!(hex::encode(ratchet(&m)), "2d2c30656badfc907106a82d289ddb51f48a19e3970aa7b20983da2a4acd7903");
    }

    #[test]
    fn ratchet_is_deterministic_and_one_way_looking() {
        let m = [7u8; 32];
        let r1 = ratchet(&m);
        assert_eq!(r1, ratchet(&m));
        assert_ne!(r1, m);
        assert_ne!(ratchet(&r1), r1);
        assert_eq!(r1, pbkdf2_sha256(&m, RATCHET_SALT, PBKDF2_ROUNDS));
    }

    #[test]
    fn rooms_and_tags() {
        let r = room_id(&[1u8; 32], None);
        assert_eq!(r.len(), 32);
        assert!(r.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(r, room_id(&[2u8; 32], None));
        // The room after a removal needs both secrets: the call's alone (all the removed
        // account has) leads nowhere, and neither does the new one alone.
        let moved = room_id(&[1u8; 32], Some(&[9u8; 32]));
        assert_eq!(moved.len(), 32);
        assert_ne!(moved, r);
        assert_ne!(moved, room_id(&[1u8; 32], Some(&[8u8; 32])));
        assert_ne!(moved, room_id(&[2u8; 32], Some(&[9u8; 32])));
        assert_ne!(moved, room_id(&[9u8; 32], None));
        assert!(!valid_tag("short"));
        assert!(!valid_tag("UPPERCASEUPPER"));
    }

    /// A tag belongs to one device of one call: another device, account, call or nonce gives
    /// another tag, so a tag cannot be announced by anyone but its owner.
    #[test]
    fn tags_are_bound_to_their_device() {
        let (secret, nonce) = ([1u8; 32], [2u8; 16]);
        let t = tag_for(&secret, "ana", 1, &nonce);
        assert!(valid_tag(&t), "{t}");
        assert_eq!(t, tag_for(&secret, "ana", 1, &nonce));
        assert_ne!(t, tag_for(&secret, "ana", 2, &nonce));
        assert_ne!(t, tag_for(&secret, "bob", 1, &nonce));
        assert_ne!(t, tag_for(&[3u8; 32], "ana", 1, &nonce));
        assert_ne!(t, tag_for(&secret, "ana", 1, &[4u8; 16]));
        // Account and device do not run into each other.
        assert_ne!(tag_for(&secret, "ana1", 1, &nonce), tag_for(&secret, "ana", 0x3100_0001, &nonce));
        assert_eq!(tag_nonce(&hex::encode(nonce)), Some(nonce));
        assert_eq!(tag_nonce("abc"), None);
        assert_eq!(tag_nonce(&"A".repeat(32)), None);
        assert_eq!(tag_nonce(&"g".repeat(32)), None);
    }

    #[test]
    fn room_certificates_order() {
        let cert = |n, s: u8| RoomCert { n, secret: [s; 32], removed: vec![], by: "a".into(), sig: vec![] };
        assert!(cert(1, 5).newer_than(None));
        assert!(cert(2, 9).newer_than(Some(&cert(1, 1))));
        assert!(!cert(1, 1).newer_than(Some(&cert(2, 9))));
        // Two admins at once: everyone settles on the same one of the two.
        assert!(cert(2, 1).newer_than(Some(&cert(2, 9))));
        assert!(!cert(2, 9).newer_than(Some(&cert(2, 1))));
        assert!(!cert(2, 9).newer_than(Some(&cert(2, 9))));
        // The signature covers the call, the group, the number, the secret and the list.
        let base = RoomCert::signed_bytes("call", "group", 1, &[1; 32], &["x".to_string()]);
        assert_ne!(base, RoomCert::signed_bytes("call2", "group", 1, &[1; 32], &["x".to_string()]));
        assert_ne!(base, RoomCert::signed_bytes("call", "group2", 1, &[1; 32], &["x".to_string()]));
        assert_ne!(base, RoomCert::signed_bytes("call", "group", 2, &[1; 32], &["x".to_string()]));
        assert_ne!(base, RoomCert::signed_bytes("call", "group", 1, &[2; 32], &["x".to_string()]));
        assert_ne!(base, RoomCert::signed_bytes("call", "group", 1, &[1; 32], &[]));
        assert_ne!(RoomCert::signed_bytes("ca", "llgroup", 1, &[1; 32], &[]), RoomCert::signed_bytes("call", "group", 1, &[1; 32], &[]));
    }

    #[test]
    fn joins_ratchet_and_reach_only_newcomers() {
        let mut k = KeyState::new();
        let first = k.key.clone();
        let t = 1_000_000;
        // Alone, then Bob joins: he gets the key as it is (nobody had it, no ratchet needed).
        let a = k.plan(&set(&[("bob", 1)]), t);
        assert_eq!(a, KeyAction::Ratchet(vec![("bob".into(), 1)]));
        assert_eq!(k.apply(&a, t), vec![("bob".to_string(), 1)]);
        assert_eq!(k.key, first);
        // Carol joins: the key moves forward (same index) and only Carol is sent it; Bob
        // ratchets on his own.
        let a = k.plan(&set(&[("bob", 1), ("carol", 2)]), t + 10);
        assert_eq!(a, KeyAction::Ratchet(vec![("carol".into(), 2)]));
        assert_eq!(k.apply(&a, t + 10), vec![("carol".to_string(), 2)]);
        assert_eq!(k.key.index, first.index);
        assert_eq!(k.key.material, ratchet(&first.material));
        // Nothing changed: nothing to do.
        assert_eq!(k.plan(&set(&[("bob", 1), ("carol", 2)]), t + 20), KeyAction::Nothing);
    }

    /// A burst of joins: the chain moves at most once per interval however many join, nobody
    /// gets a key from before it joined, everyone gets one, and whoever had the first key stays
    /// within the receivers' window.
    #[test]
    fn a_burst_of_joins_shares_ratchet_steps() {
        let mut k = KeyState::new();
        let first = k.key.clone();
        let t0 = 1_000_000;
        let mut present = BTreeSet::new();
        let mut got: Vec<((String, u32), [u8; 32])> = Vec::new();
        let mut materials = vec![first.material];
        // 45 devices join 100 ms apart (4.5 s); the planner runs at every join and whenever it
        // asked to be called again.
        let mut again: Option<i64> = None;
        let step = |k: &mut KeyState, present: &BTreeSet<(String, u32)>, now: i64, again: &mut Option<i64>, got: &mut Vec<((String, u32), [u8; 32])>, materials: &mut Vec<[u8; 32]>| {
            match k.plan(present, now) {
                KeyAction::Later(ms) => {
                    assert!(ms > 0 && ms <= RATCHET_INTERVAL_MS);
                    *again = Some(now + ms);
                }
                a => {
                    assert!(!matches!(a, KeyAction::Rotate(_)), "nobody left");
                    for d in k.apply(&a, now) {
                        got.push((d, k.key.material));
                    }
                    if materials.last() != Some(&k.key.material) {
                        materials.push(k.key.material);
                    }
                    *again = None;
                }
            }
        };
        let end = t0 + 45 * 100 + RATCHET_INTERVAL_MS;
        let mut now = t0;
        let mut joined = 0;
        while now <= end {
            if joined < 45 && now == t0 + joined * 100 {
                present.insert((format!("dev{joined:02}"), 1));
                joined += 1;
                step(&mut k, &present, now, &mut again, &mut got, &mut materials);
            }
            if again.is_some_and(|at| at <= now) {
                step(&mut k, &present, now, &mut again, &mut got, &mut materials);
            }
            now += 50;
        }
        assert_eq!(got.len(), 45, "everyone was given the key, once");
        assert_eq!(k.given, present);
        let steps = materials.len() as u32 - 1;
        assert_eq!(steps, k.steps);
        // 4.5 s of joins: one step at once, then one per interval (without batching: 44).
        assert!(steps <= 1 + (4_500 / RATCHET_INTERVAL_MS) as u32 + 1, "{steps} steps");
        assert!(steps < RATCHET_WINDOW, "the first holder can still follow");
        // What each one got is the chain at or after its join, never an earlier key.
        for (i, (dev, material)) in got.iter().enumerate() {
            let at = materials.iter().position(|m| m == material).expect("a key of the chain");
            if i > 0 {
                let before = materials.iter().position(|m| *m == got[i - 1].1).unwrap();
                assert!(at >= before, "{dev:?} got an older key than the one who joined before");
            }
        }
        // The second and the third joiner did not get the key the first one had been using.
        assert_eq!(got[0].1, first.material);
        assert_ne!(got[1].1, first.material);
        // The chain is the ratchet, step by step.
        for w in materials.windows(2) {
            assert_eq!(w[1], ratchet(&w[0]));
        }
    }

    /// A later join after a quiet time is not held up; one right after a step waits for the
    /// rest of the interval; a departure never waits.
    #[test]
    fn ratchet_interval() {
        let t = 1_000_000;
        let mut k = KeyState::new();
        let a = k.plan(&set(&[("bob", 1)]), t);
        k.apply(&a, t);
        let a = k.plan(&set(&[("bob", 1), ("carol", 1)]), t);
        assert!(matches!(a, KeyAction::Ratchet(_)), "the first step is at once");
        k.apply(&a, t);
        let all = set(&[("bob", 1), ("carol", 1), ("dan", 1)]);
        assert_eq!(k.plan(&all, t + 500), KeyAction::Later(RATCHET_INTERVAL_MS - 500));
        assert_eq!(k.apply(&KeyAction::Later(5), t + 500), vec![]);
        assert!(!k.given.contains(&("dan".to_string(), 1)), "not given before the step");
        assert!(matches!(k.plan(&all, t + RATCHET_INTERVAL_MS), KeyAction::Ratchet(_)));
        // The clock went back: no waiting for ever.
        assert!(matches!(k.plan(&all, t - 60_000), KeyAction::Ratchet(_)));
        // Carol leaves while Dan waits: a fresh key at once, for Bob and Dan.
        let left = set(&[("bob", 1), ("dan", 1)]);
        assert_eq!(k.plan(&left, t + 600), KeyAction::Rotate(vec![("bob".into(), 1), ("dan".into(), 1)]));
        k.apply(&k.plan(&left, t + 600), t + 600);
        // After a fresh key the next join is not held up by the old key's last step.
        assert!(matches!(k.plan(&set(&[("bob", 1), ("dan", 1), ("erin", 1)]), t + 700), KeyAction::Ratchet(_)));
    }

    /// A key counts as delivered only once its message went out, and only for the key it was
    /// sent for; a device we began to send to and that left still forces a fresh key.
    #[test]
    fn delivery_is_confirmed_per_key() {
        let t = 1_000_000;
        let mut k = KeyState::new();
        let all = set(&[("bob", 1), ("carol", 1)]);
        let a = k.plan(&all, t);
        k.apply(&a, t);
        assert!(k.delivered.is_empty() && !k.all_delivered(), "nothing went out yet");
        let rotation = k.rotation;
        assert!(k.sent(rotation, &("bob".to_string(), 1)));
        assert!(!k.sent(rotation, &("bob".to_string(), 1)), "once");
        assert!(!k.sent(rotation, &("dan".to_string(), 1)), "never given to Dan");
        assert!(!k.all_delivered());
        // Carol's message never went out and she leaves: she may have it all the same.
        let a = k.plan(&set(&[("bob", 1)]), t + 10);
        assert_eq!(a, KeyAction::Rotate(vec![("bob".into(), 1)]));
        k.apply(&a, t + 10);
        assert_ne!(k.rotation, rotation);
        assert!(k.delivered.is_empty(), "the fresh key reached nobody yet");
        assert!(!k.sent(rotation, &("bob".to_string(), 1)), "a message for the old key says nothing about the new one");
        assert!(k.sent(k.rotation, &("bob".to_string(), 1)));
        assert!(k.all_delivered());
        assert_eq!(retry_delay_ms(0), 1_000);
        assert_eq!(retry_delay_ms(1), 2_000);
        assert_eq!(retry_delay_ms(3), 8_000);
        assert_eq!(retry_delay_ms(4), 15_000);
        assert_eq!(retry_delay_ms(400), 15_000);
    }

    #[test]
    fn a_departure_rotates_for_everyone_left() {
        let mut k = KeyState::new();
        let t = 1_000_000;
        let a = k.plan(&set(&[("bob", 1), ("carol", 2), ("dan", 3)]), t);
        k.apply(&a, t);
        let before = k.key.clone();
        // Carol leaves while Erin joins: one rotation reaches Bob, Dan and Erin, not Carol.
        let a = k.plan(&set(&[("bob", 1), ("dan", 3), ("erin", 4)]), t);
        assert_eq!(a, KeyAction::Rotate(vec![("bob".into(), 1), ("dan".into(), 3), ("erin".into(), 4)]));
        let to = k.apply(&a, t);
        assert!(!to.contains(&("carol".to_string(), 2)));
        assert_eq!(k.key.index, (before.index + 1) % KEY_RING);
        assert_ne!(k.key.material, before.material);
        assert_ne!(k.key.material, ratchet(&before.material), "not derivable from the old key");
        assert_eq!(k.given, set(&[("bob", 1), ("dan", 3), ("erin", 4)]));
        // Another device of the same account leaving counts as a departure too.
        let a = k.plan(&set(&[("bob", 1), ("erin", 4)]), t);
        assert!(matches!(a, KeyAction::Rotate(_)));
        // Everyone left: a rotation to nobody (what we still send is for nobody).
        k.apply(&a, t);
        assert_eq!(k.plan(&BTreeSet::new(), t), KeyAction::Rotate(vec![]));
    }

    #[test]
    fn index_wraps_around_the_ring() {
        let mut k = KeyState { key: SenderKey::random(KEY_RING - 1), given: set(&[("bob", 1)]), ..KeyState::new() };
        k.apply(&KeyAction::Rotate(vec![]), 1);
        assert_eq!(k.key.index, 0);
    }
}
