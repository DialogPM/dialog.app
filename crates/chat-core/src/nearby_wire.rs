//! Nearby links: framing, recognition of contacts and the encrypted channel between two phones
//! that reach each other directly (engine/nearby.rs drives this; nothing here touches the
//! database or the radio).
//!
//! A link is a pipe of bytes between two devices that know nothing about each other. On it:
//!
//! ```text
//! frame     = length (u32, big endian) || body
//! hello     = version (1) || ephemeral X25519 key (32)              both sides, in the clear
//! h         = SHA-256(label || version || E_initiator || E_responder)
//! link keys = HKDF(salt = h, ikm = DH(E_i, E_r))                    one per direction
//! every later body = AEAD(link key, type (1) || payload)
//!
//! pair secret = HKDF(DH(identity_A, identity_B))                    A and B alone can compute it
//! tag         = HMAC(pair secret, role || identity key of the sender || h)[..6]
//! announce    = 128 tags: one for each contact the sender lets recognise it, in random order,
//!               the rest random bytes
//! pair keys   = HKDF(salt = SHA-256(h || both identities and account ids),
//!                    ikm = DH(E_i, E_r) || DH(E_i, I_r) || DH(I_i, E_r) || DH(I_i, I_r))
//! pair body   = AEAD(pair key, PairMessage), inside a frame of the link
//! ```
//!
//! What this gives:
//! - A tag means something only to the one contact it is for: it takes the private identity key
//!   of one of the two to compute or check it. To anyone else, another contact included, an
//!   announce is 128 random strings, always the same number of them.
//! - Tags change with every link (`h` holds two fresh keys), so there is no clock to agree on,
//!   nothing to replay and nothing that is the same on two links.
//! - A tag names its sender: a phone whose own link is led back to it, or another device of the
//!   same account, does not take its own tag for the contact's.
//! - Someone in the middle has a different `h` on each side, so no tag they pass on matches.
//! - A matching tag proves the other side holds that contact's identity key (or ours) and is
//!   answering this very link; the pair keys mix the ephemeral keys in as well, so a recorded
//!   link stays closed when an identity key leaks later. All devices of an account hold the
//!   same identity key, also one that was removed: which device this is, and that it still
//!   belongs to the account, is what the certificate in the first `State` says.
//!
//! Links are slow (a few hundred bytes a second at worst): everything here is binary and short,
//! and both sides speak at once where they can.
//!
//! The primitives are those of the rest of the core: X25519 (libsignal), HKDF, HMAC, SHA-256,
//! and the AES-256-GCM of `crypto::aead_seal`.

use hkdf::Hkdf;
use hmac::Mac;
use libsignal_protocol::{KeyPair, PrivateKey, PublicKey};
use rand::seq::SliceRandom;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::crypto::{aead_open, aead_seal, random_bytes, HmacSha256};
use crate::error::{CoreError, Result};

/// The protocol version in the hello. Another one means an app that speaks something else: the
/// link is closed.
pub const VERSION: u8 = 1;
pub const HELLO_LEN: usize = 1 + 32;
/// Largest frame taken from someone who has not proven to be a contact (an announce is the
/// largest they have a reason to send).
pub const MAX_FRAME_STRANGER: usize = 2 * 1024;
/// Largest frame taken from a contact.
pub const MAX_FRAME: usize = 16 * 1024;
/// Tags in an announce, whatever the number of contacts: the number says nothing.
pub const TAGS: usize = 128;
/// Enough that nobody hits one by chance; a wrong match would only end in a channel that does
/// not open.
pub const TAG_LEN: usize = 6;
const ANNOUNCE_LEN: usize = TAGS * TAG_LEN;

const HELLO_LABEL: &[u8] = b"chatapp-nearby-hello-v1";
const LINK_LABEL: &[u8] = b"chatapp-nearby-link-v1";
const PAIR_LABEL: &[u8] = b"chatapp-nearby-pair-v1";
const SECRET_LABEL: &[u8] = b"chatapp-nearby-secret-v1";

const KIND_ANNOUNCE: u8 = 1;
const KIND_PAIR: u8 = 2;
const KIND_PING: u8 = 3;
const KIND_PONG: u8 = 4;
const KIND_BYE: u8 = 5;

fn refused(what: &str) -> CoreError {
    CoreError::invalid(format!("nearby: {what}"))
}

/// Which side of a link: the one that connected, or the one that was connected to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Initiator,
    Responder,
}

impl Role {
    pub fn other(self) -> Self {
        match self {
            Self::Initiator => Self::Responder,
            Self::Responder => Self::Initiator,
        }
    }

    fn byte(self) -> u8 {
        match self {
            Self::Initiator => 1,
            Self::Responder => 2,
        }
    }
}

// --- framing ----------------------------------------------------------------------------------

/// A body with its length in front.
pub fn frame(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// Puts the frames back together from the pieces a link delivers.
#[derive(Default)]
pub struct FrameReader {
    buf: Vec<u8>,
}

impl FrameReader {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Bytes waiting to be read.
    pub fn waiting(&self) -> usize {
        self.buf.len()
    }

    /// The next whole frame, if it is here. A length of zero or above `max` is an error as soon
    /// as it is announced: the bytes that would follow are never waited for.
    pub fn next(&mut self, max: usize) -> Result<Option<Vec<u8>>> {
        let Some(head) = self.buf.first_chunk::<4>() else { return Ok(None) };
        let len = u32::from_be_bytes(*head) as usize;
        if len == 0 || len > max {
            return Err(refused("a frame of a size that is not allowed"));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let body = self.buf[4..4 + len].to_vec();
        self.buf.drain(..4 + len);
        Ok(Some(body))
    }
}

// --- channel ----------------------------------------------------------------------------------

/// Two keys, one per direction, and the number of the next message in each. The number is part
/// of what is authenticated: a message replayed, dropped or moved ends the link.
pub struct Channel {
    label: &'static [u8],
    role: Role,
    send_key: Zeroizing<[u8; 32]>,
    recv_key: Zeroizing<[u8; 32]>,
    sent: u64,
    received: u64,
}

impl Channel {
    fn derive(label: &'static [u8], role: Role, salt: &[u8], ikm: &[u8]) -> Self {
        let mut keys = Zeroizing::new([0u8; 64]);
        Hkdf::<Sha256>::new(Some(salt), ikm).expand(label, &mut keys[..]).expect("64 bytes is a valid HKDF length");
        let (mut initiator, mut responder) = (Zeroizing::new([0u8; 32]), Zeroizing::new([0u8; 32]));
        initiator.copy_from_slice(&keys[..32]);
        responder.copy_from_slice(&keys[32..]);
        let (send_key, recv_key) = match role {
            Role::Initiator => (initiator, responder),
            Role::Responder => (responder, initiator),
        };
        Self { label, role, send_key, recv_key, sent: 0, received: 0 }
    }

    fn aad(label: &[u8], sender: Role, n: u64) -> Vec<u8> {
        [label, &[sender.byte()], &n.to_be_bytes()].concat()
    }

    pub fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>> {
        let aad = Self::aad(self.label, self.role, self.sent);
        self.sent += 1;
        aead_seal(&self.send_key, plain, &aad)
    }

    pub fn open(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        let aad = Self::aad(self.label, self.role.other(), self.received);
        let plain = aead_open(&self.recv_key, data, &aad)?;
        self.received += 1;
        Ok(plain)
    }
}

// --- handshake --------------------------------------------------------------------------------

/// X25519 between a private and a public key. A public key that forces the result to zero is
/// refused.
fn agree(private: &PrivateKey, public: &PublicKey) -> Result<Zeroizing<[u8; 32]>> {
    let shared = Zeroizing::new(private.calculate_agreement(public)?.into_vec());
    let mut out = Zeroizing::new([0u8; 32]);
    if shared.len() != 32 || shared.iter().all(|b| *b == 0) {
        return Err(refused("a key that agrees on nothing"));
    }
    out.copy_from_slice(&shared);
    Ok(out)
}

/// What two accounts share by their identity keys alone. It never leaves the device and is
/// never used as a key of a channel by itself, only to compute tags.
pub fn pair_secret(mine: &PrivateKey, theirs: &PublicKey) -> Result<Zeroizing<[u8; 32]>> {
    let shared = agree(mine, theirs)?;
    let mut out = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, &shared[..]).expand(SECRET_LABEL, &mut out[..]).expect("32 bytes is a valid HKDF length");
    Ok(out)
}

/// Whether a public key agrees on something with ours: not one of the few that force every
/// agreement to the same value, which no honest account has.
pub fn usable_key(key: &PublicKey) -> bool {
    agree(&KeyPair::generate(&mut rand::rng()).private_key, key).is_ok()
}

/// A link that opened: our ephemeral key, for this link only.
pub struct Hello {
    role: Role,
    ephemeral: KeyPair,
}

impl Hello {
    pub fn new(role: Role) -> Self {
        Self { role, ephemeral: KeyPair::generate(&mut rand::rng()) }
    }

    /// The body of our hello.
    pub fn body(&self) -> Vec<u8> {
        let mut out = vec![VERSION];
        out.extend_from_slice(self.ephemeral.public_key.public_key_bytes());
        out
    }

    /// Reads the other side's hello.
    pub fn finish(self, body: &[u8]) -> Result<LinkCrypto> {
        if body.len() != HELLO_LEN || body[0] != VERSION {
            return Err(refused("a hello of another version"));
        }
        let theirs = PublicKey::from_djb_public_key_bytes(&body[1..]).map_err(|_| refused("a malformed key"))?;
        let ours = self.ephemeral.public_key;
        if theirs == ours {
            return Err(refused("our own key came back"));
        }
        let ee = agree(&self.ephemeral.private_key, &theirs)?;
        let (initiator, responder) = match self.role {
            Role::Initiator => (&ours, &theirs),
            Role::Responder => (&theirs, &ours),
        };
        let mut h = Sha256::new();
        h.update(HELLO_LABEL);
        h.update([VERSION]);
        h.update(initiator.public_key_bytes());
        h.update(responder.public_key_bytes());
        let hash: [u8; 32] = h.finalize().into();
        let channel = Channel::derive(LINK_LABEL, self.role, &hash, &ee[..]);
        Ok(LinkCrypto { role: self.role, hash, ephemeral: self.ephemeral, theirs, ee, channel })
    }
}

/// What a frame of an encrypted link holds.
#[derive(Debug, PartialEq)]
pub enum LinkMessage {
    /// The tags of the other side.
    Announce(Vec<[u8; TAG_LEN]>),
    /// Something for the channel between the two accounts ([`Channel::open`]).
    Pair(Vec<u8>),
    /// Is the link alive? Answered with a pong.
    Ping,
    Pong,
    /// The other side closes the link: the radio may not say so.
    Bye,
}

/// A link after both hellos: encrypted, with nobody recognised yet.
pub struct LinkCrypto {
    role: Role,
    /// Both ephemeral keys: names this link, the same on both sides, never seen before.
    pub hash: [u8; 32],
    ephemeral: KeyPair,
    theirs: PublicKey,
    ee: Zeroizing<[u8; 32]>,
    channel: Channel,
}

impl LinkCrypto {
    fn tag(&self, secret: &[u8; 32], from: Role, sender: &PublicKey) -> [u8; TAG_LEN] {
        let mut mac = <HmacSha256 as Mac>::new_from_slice(secret).expect("any key size");
        mac.update(&[from.byte()]);
        mac.update(sender.public_key_bytes());
        mac.update(&self.hash);
        let full = mac.finalize().into_bytes();
        let mut out = [0u8; TAG_LEN];
        out.copy_from_slice(&full[..TAG_LEN]);
        out
    }

    /// The tag the contact behind `secret` recognises us (`mine`) by on this link.
    pub fn our_tag(&self, secret: &[u8; 32], mine: &PublicKey) -> [u8; TAG_LEN] {
        self.tag(secret, self.role, mine)
    }

    /// The tag that contact (`theirs`) would send us on this link.
    pub fn their_tag(&self, secret: &[u8; 32], theirs: &PublicKey) -> [u8; TAG_LEN] {
        self.tag(secret, self.role.other(), theirs)
    }

    /// A frame with `tags` (at most [`TAGS`]) among random ones. With none it is what a phone
    /// that tells nobody who it is sends: nobody can tell the difference.
    pub fn announce(&mut self, mut tags: Vec<[u8; TAG_LEN]>) -> Result<Vec<u8>> {
        tags.truncate(TAGS);
        while tags.len() < TAGS {
            tags.push(random_bytes());
        }
        tags.shuffle(&mut rand::rng());
        let mut plain = vec![KIND_ANNOUNCE];
        plain.extend(tags.iter().flatten());
        Ok(frame(&self.channel.seal(&plain)?))
    }

    /// A frame that carries a message of the channel between the two accounts.
    pub fn wrap(&mut self, sealed: &[u8]) -> Result<Vec<u8>> {
        let mut plain = vec![KIND_PAIR];
        plain.extend_from_slice(sealed);
        Ok(frame(&self.channel.seal(&plain)?))
    }

    pub fn ping(&mut self) -> Result<Vec<u8>> {
        Ok(frame(&self.channel.seal(&[KIND_PING])?))
    }

    pub fn pong(&mut self) -> Result<Vec<u8>> {
        Ok(frame(&self.channel.seal(&[KIND_PONG])?))
    }

    pub fn bye(&mut self) -> Result<Vec<u8>> {
        Ok(frame(&self.channel.seal(&[KIND_BYE])?))
    }

    pub fn open(&mut self, body: &[u8]) -> Result<LinkMessage> {
        let plain = self.channel.open(body)?;
        match plain.split_first() {
            Some((&KIND_ANNOUNCE, tags)) if tags.len() == ANNOUNCE_LEN => {
                Ok(LinkMessage::Announce(tags.as_chunks::<TAG_LEN>().0.to_vec()))
            }
            Some((&KIND_PAIR, sealed)) => Ok(LinkMessage::Pair(sealed.to_vec())),
            Some((&KIND_PING, [])) => Ok(LinkMessage::Ping),
            Some((&KIND_PONG, [])) => Ok(LinkMessage::Pong),
            Some((&KIND_BYE, [])) => Ok(LinkMessage::Bye),
            _ => Err(refused("a message that is not one")),
        }
    }

    /// The channel between the two accounts of this link: only the holders of both identity
    /// keys, on this link, have its keys.
    pub fn pair_channel(&self, mine: &PrivateKey, my_id: &str, their_key: &PublicKey, their_id: &str) -> Result<Channel> {
        let my_key = mine.public_key()?;
        // The other ephemeral with our identity, our ephemeral with the other identity.
        let from_identity = agree(mine, &self.theirs)?;
        let to_identity = agree(&self.ephemeral.private_key, their_key)?;
        let ss = agree(mine, their_key)?;
        let (es, se, first, second) = match self.role {
            Role::Initiator => (&to_identity, &from_identity, (&my_key, my_id), (their_key, their_id)),
            Role::Responder => (&from_identity, &to_identity, (their_key, their_id), (&my_key, my_id)),
        };
        let mut salt = Sha256::new();
        salt.update(self.hash);
        for (key, id) in [first, second] {
            salt.update(key.public_key_bytes());
            salt.update((id.len() as u32).to_be_bytes());
            salt.update(id.as_bytes());
        }
        let ikm = Zeroizing::new([&self.ee[..], &es[..], &se[..], &ss[..]].concat());
        Ok(Channel::derive(PAIR_LABEL, self.role, &salt.finalize(), &ikm))
    }
}

// --- between two contacts -------------------------------------------------------------------------

/// The public half of a key with its id and the identity's signature.
#[derive(Debug, Clone, PartialEq)]
pub struct SignedKey {
    pub id: u32,
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
}

/// The keys a session starts from. No one-time key: those a device has are on the server too,
/// which may hand the same one to someone else. The identity is not repeated: it is the pinned
/// one.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceKeys {
    pub registration_id: u32,
    pub signed_prekey: SignedKey,
    pub kyber_prekey: SignedKey,
}

/// What two contacts say to each other, inside the channel of their identities.
#[derive(Debug, Clone, PartialEq)]
pub enum PairMessage {
    /// First on every link (it proves the channel works), then whenever `online` changes:
    /// which device this is, whether it reaches the server, and the certificate the server signed
    /// for it (engine/sealed.rs), which proves the first.
    State { device: u8, online: bool, certificate: Vec<u8> },
    /// A Signal message of type `kind` for this device, as the server would deliver it. `eph`:
    /// worth something only now, not answered.
    Msg { n: u64, ts: i64, kind: u8, eph: bool, content: Vec<u8> },
    /// Message `n` is here (or was before).
    Ack { n: u64 },
    /// Message `n` is not. `session`: it does not decrypt, a new session is needed; otherwise
    /// it is left to the server.
    Nack { n: u64, session: bool },
    /// Asks for the keys to start a session with this device.
    NeedKeys,
    Keys(Option<DeviceKeys>),
    /// From a newer app: ignored.
    Unknown,
}

fn put(out: &mut Vec<u8>, field: &[u8]) {
    out.extend_from_slice(&(field.len() as u16).to_be_bytes());
    out.extend_from_slice(field);
}

/// Reads the fields of a message in order; running out of bytes is an error.
struct Fields<'a>(&'a [u8]);

impl<'a> Fields<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n).ok_or_else(|| refused("a message cut short"))?;
        self.0 = rest;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("the length asked for"))
    }

    fn field(&mut self) -> Result<Vec<u8>> {
        let len = u16::from_be_bytes(self.array()?) as usize;
        Ok(self.take(len)?.to_vec())
    }

    fn key(&mut self) -> Result<SignedKey> {
        Ok(SignedKey { id: u32::from_be_bytes(self.array()?), public_key: self.field()?, signature: self.field()? })
    }
}

impl PairMessage {
    /// Sizes say little: the content of a `Msg` was padded before it was encrypted, and the
    /// rest have one size each.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::State { device, online, certificate } => {
                let mut out = vec![1, *device, *online as u8];
                put(&mut out, certificate);
                out
            }
            Self::Msg { n, ts, kind, eph, content } => {
                let mut out = vec![2, *kind, *eph as u8];
                out.extend_from_slice(&n.to_be_bytes());
                out.extend_from_slice(&ts.to_be_bytes());
                out.extend_from_slice(content);
                out
            }
            Self::Ack { n } => [&[3][..], &n.to_be_bytes()].concat(),
            Self::Nack { n, session } => [&[4, *session as u8][..], &n.to_be_bytes()].concat(),
            Self::NeedKeys => vec![5],
            Self::Keys(None) => vec![6],
            Self::Keys(Some(k)) => {
                let mut out = vec![6];
                out.extend_from_slice(&k.registration_id.to_be_bytes());
                for key in [&k.signed_prekey, &k.kyber_prekey] {
                    out.extend_from_slice(&key.id.to_be_bytes());
                    put(&mut out, &key.public_key);
                    put(&mut out, &key.signature);
                }
                out
            }
            Self::Unknown => vec![0],
        }
    }

    pub fn decode(data: &[u8]) -> Result<Self> {
        let mut f = Fields(data);
        let [kind] = f.array()?;
        Ok(match kind {
            1 => {
                let [device, online] = f.array()?;
                Self::State { device, online: online != 0, certificate: f.field()? }
            }
            2 => {
                let [kind, eph] = f.array()?;
                let (n, ts) = (u64::from_be_bytes(f.array()?), i64::from_be_bytes(f.array()?));
                Self::Msg { n, ts, kind, eph: eph != 0, content: f.0.to_vec() }
            }
            3 => Self::Ack { n: u64::from_be_bytes(f.array()?) },
            4 => {
                let [session] = f.array()?;
                Self::Nack { n: u64::from_be_bytes(f.array()?), session: session != 0 }
            }
            5 => Self::NeedKeys,
            6 if f.0.is_empty() => Self::Keys(None),
            6 => Self::Keys(Some(DeviceKeys {
                registration_id: u32::from_be_bytes(f.array()?),
                signed_prekey: f.key()?,
                kyber_prekey: f.key()?,
            })),
            _ => Self::Unknown,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn keys() -> KeyPair {
        KeyPair::generate(&mut rand::rng())
    }

    /// Both ends of a fresh link.
    fn link() -> (LinkCrypto, LinkCrypto) {
        let (a, b) = (Hello::new(Role::Initiator), Hello::new(Role::Responder));
        let (ha, hb) = (a.body(), b.body());
        (a.finish(&hb).unwrap(), b.finish(&ha).unwrap())
    }

    fn body(framed: Vec<u8>) -> Vec<u8> {
        let mut r = FrameReader::default();
        r.push(&framed);
        r.next(MAX_FRAME).unwrap().unwrap()
    }

    fn tags(m: LinkMessage) -> Vec<[u8; TAG_LEN]> {
        match m {
            LinkMessage::Announce(t) => t,
            m => panic!("{m:?}"),
        }
    }

    #[test]
    fn frames_survive_any_chunking() {
        let bodies: Vec<Vec<u8>> = [1usize, 3, 4, 500, 2048].iter().map(|n| vec![*n as u8; *n]).collect();
        let stream: Vec<u8> = bodies.iter().flat_map(|b| frame(b)).collect();
        for chunk in [1usize, 2, 7, 182, 509, stream.len()] {
            let mut r = FrameReader::default();
            let mut got = Vec::new();
            for piece in stream.chunks(chunk) {
                r.push(piece);
                while let Some(b) = r.next(MAX_FRAME_STRANGER).unwrap() {
                    got.push(b);
                }
            }
            assert_eq!(got, bodies, "in pieces of {chunk}");
            assert_eq!(r.waiting(), 0);
        }
    }

    #[test]
    fn a_frame_too_large_is_refused_from_its_length_alone() {
        for len in [0u32, MAX_FRAME_STRANGER as u32 + 1, u32::MAX] {
            let mut r = FrameReader::default();
            r.push(&len.to_be_bytes());
            assert!(r.next(MAX_FRAME_STRANGER).is_err(), "{len}");
        }
        let mut r = FrameReader::default();
        r.push(&(MAX_FRAME_STRANGER as u32).to_be_bytes());
        assert!(r.next(MAX_FRAME_STRANGER).unwrap().is_none());
    }

    #[test]
    fn contacts_recognise_each_other_and_share_a_channel() {
        let (alice, bob) = (keys(), keys());
        let (mut a, mut b) = link();
        assert_eq!(a.hash, b.hash);
        let at_alice = pair_secret(&alice.private_key, &bob.public_key).unwrap();
        let at_bob = pair_secret(&bob.private_key, &alice.public_key).unwrap();
        assert_eq!(at_alice, at_bob);
        let f = a.announce(vec![a.our_tag(&at_alice, &alice.public_key)]).unwrap();
        assert!(tags(b.open(&body(f)).unwrap()).contains(&b.their_tag(&at_bob, &alice.public_key)));
        let f = b.announce(vec![b.our_tag(&at_bob, &bob.public_key)]).unwrap();
        assert!(tags(a.open(&body(f)).unwrap()).contains(&a.their_tag(&at_alice, &bob.public_key)));

        let mut ca = a.pair_channel(&alice.private_key, "alice", &bob.public_key, "bob").unwrap();
        let mut cb = b.pair_channel(&bob.private_key, "bob", &alice.public_key, "alice").unwrap();
        for text in [&b"one"[..], b"two"] {
            let f = a.wrap(&ca.seal(text).unwrap()).unwrap();
            let LinkMessage::Pair(sealed) = b.open(&body(f)).unwrap() else { panic!() };
            assert_eq!(cb.open(&sealed).unwrap(), text);
        }
        let back = cb.seal(b"three").unwrap();
        assert_eq!(ca.open(&back).unwrap(), b"three");
    }

    /// What a stranger, or a contact of only one of the two, sees of a phone: nothing that
    /// repeats, and nothing that says how many contacts it has or whether it hides.
    #[test]
    fn an_announce_means_nothing_to_anyone_else() {
        let (alice, bob, eve) = (keys(), keys(), keys());
        let secret = pair_secret(&alice.private_key, &bob.public_key).unwrap();
        let mut seen: HashSet<[u8; TAG_LEN]> = HashSet::new();
        for contacts in [0usize, 1, 127, 128, 300] {
            let (mut a, mut e) = link();
            let mut list: Vec<_> = (0..contacts.saturating_sub(1)).map(|_| a.our_tag(&random_bytes(), &alice.public_key)).collect();
            if contacts > 0 {
                list.insert(0, a.our_tag(&secret, &alice.public_key));
            }
            let f = a.announce(list).unwrap();
            assert_eq!(f.len(), 4 + 12 + 1 + ANNOUNCE_LEN + 16, "the size with {contacts} contacts");
            let got = tags(e.open(&body(f)).unwrap());
            assert_eq!(got.len(), TAGS);
            // Eve has both public identity keys and her own private one: no use.
            for theirs in [&alice, &bob] {
                let hers = pair_secret(&eve.private_key, &theirs.public_key).unwrap();
                assert!(!got.contains(&e.their_tag(&hers, &alice.public_key)));
            }
            for t in got {
                assert!(seen.insert(t), "a tag seen on another link");
            }
        }
    }

    /// The tag for the same contact is another one on every link and in each direction; no
    /// clock is involved, so phones whose clocks disagree still recognise each other.
    #[test]
    fn tags_rotate_with_every_link_and_direction() {
        let (alice, bob) = (keys(), keys());
        let secret = pair_secret(&alice.private_key, &bob.public_key).unwrap();
        let (a, b) = link();
        let (c, _) = link();
        let me = &alice.public_key;
        assert_ne!(a.our_tag(&secret, me), c.our_tag(&secret, me));
        assert_ne!(a.our_tag(&secret, me), a.their_tag(&secret, me));
        assert_eq!(a.our_tag(&secret, me), b.their_tag(&secret, me));
        // From Alice or from Bob: not the same, also at the same end.
        assert_ne!(a.our_tag(&secret, me), a.our_tag(&secret, &bob.public_key));
    }

    /// Two devices of one account, or one phone whose two links someone leads into each other:
    /// the tag for a contact is not taken for one from that contact.
    #[test]
    fn our_own_tag_is_not_a_contacts() {
        let (alice, bob) = (keys(), keys());
        let secret = pair_secret(&alice.private_key, &bob.public_key).unwrap();
        let (mut one, mut two) = link();
        let f = one.announce(vec![one.our_tag(&secret, &alice.public_key)]).unwrap();
        assert!(!tags(two.open(&body(f)).unwrap()).contains(&two.their_tag(&secret, &bob.public_key)));
    }

    #[test]
    fn keys_that_agree_on_nothing_are_not_usable() {
        assert!(usable_key(&keys().public_key));
        for first in [0u8, 1] {
            let mut bytes = [0u8; 32];
            bytes[0] = first;
            let key = PublicKey::from_djb_public_key_bytes(&bytes).unwrap();
            assert!(!usable_key(&key) && pair_secret(&keys().private_key, &key).is_err());
        }
    }

    #[test]
    fn a_replayed_link_does_not_open() {
        let (alice, bob) = (keys(), keys());
        let secret = pair_secret(&alice.private_key, &bob.public_key).unwrap();
        // Recorded: everything Alice sent on a link to Bob.
        let (a, b) = (Hello::new(Role::Initiator), Hello::new(Role::Responder));
        let (hello, hb) = (a.body(), b.body());
        let mut a = a.finish(&hb).unwrap();
        let announce = a.announce(vec![a.our_tag(&secret, &alice.public_key)]).unwrap();
        let mut b = b.finish(&hello).unwrap();
        assert!(b.open(&body(announce.clone())).is_ok());
        // Within the link, the same frame again is refused.
        assert!(b.open(&body(announce.clone())).is_err());
        // On a new link Bob has a new key: the recorded hello passes, nothing after it does.
        let mut again = Hello::new(Role::Responder).finish(&hello).unwrap();
        assert!(again.open(&body(announce)).is_err());
    }

    /// Someone who relays between two contacts with keys of their own reads the announces, but
    /// no tag they pass on matches on the other side.
    #[test]
    fn the_middle_cannot_pass_tags_on() {
        let (alice, bob) = (keys(), keys());
        let secret = pair_secret(&alice.private_key, &bob.public_key).unwrap();
        let (a, mut middle_a) = link();
        let (mut middle_b, mut b) = link();
        let mut a = a;
        let f = a.announce(vec![a.our_tag(&secret, &alice.public_key)]).unwrap();
        let passed = tags(middle_a.open(&body(f)).unwrap());
        assert!(passed.contains(&middle_a.their_tag(&secret, &alice.public_key)));
        let f = middle_b.announce(passed).unwrap();
        assert!(!tags(b.open(&body(f)).unwrap()).contains(&b.their_tag(&secret, &alice.public_key)));
    }

    #[test]
    fn the_wrong_identity_or_account_has_other_keys() {
        let (alice, bob, eve) = (keys(), keys(), keys());
        let (a, b) = link();
        let mut ca = a.pair_channel(&alice.private_key, "alice", &bob.public_key, "bob").unwrap();
        let sealed = ca.seal(b"for bob").unwrap();
        // Another private key, another idea of who is there, another account id.
        assert!(b.pair_channel(&eve.private_key, "bob", &alice.public_key, "alice").unwrap().open(&sealed).is_err());
        assert!(b.pair_channel(&bob.private_key, "bob", &eve.public_key, "alice").unwrap().open(&sealed).is_err());
        assert!(b.pair_channel(&bob.private_key, "bob", &alice.public_key, "eve").unwrap().open(&sealed).is_err());
        assert_eq!(b.pair_channel(&bob.private_key, "bob", &alice.public_key, "alice").unwrap().open(&sealed).unwrap(), b"for bob");
    }

    #[test]
    fn a_hello_that_does_not_hold_is_refused() {
        let good = Hello::new(Role::Responder).body();
        let finish = |b: &[u8]| Hello::new(Role::Initiator).finish(b).map(|_| ());
        assert!(finish(&good).is_ok());
        assert!(finish(&good[..32]).is_err());
        assert!(finish(&[&good[..], &[0]].concat()).is_err());
        assert!(finish(&[&[VERSION + 1], &good[1..]].concat()).is_err());
        // The key that would make the agreement zero whatever ours is.
        assert!(finish(&[&[VERSION], &[0u8; 32][..]].concat()).is_err());
        // Our own hello sent back.
        let h = Hello::new(Role::Initiator);
        let own = h.body();
        assert!(h.finish(&own).is_err());
    }

    #[test]
    fn pair_messages_survive_and_cut_ones_are_refused() {
        let key = |id| SignedKey { id, public_key: vec![id as u8; 33], signature: vec![9; 64] };
        let all = [
            PairMessage::State { device: 3, online: true, certificate: vec![4; 300] },
            PairMessage::Msg { n: 7, ts: 1_800_000_000_000, kind: 3, eph: false, content: vec![1, 2, 3] },
            PairMessage::Ack { n: u64::MAX },
            PairMessage::Nack { n: 1, session: true },
            PairMessage::NeedKeys,
            PairMessage::Keys(None),
            PairMessage::Keys(Some(DeviceKeys { registration_id: 5, signed_prekey: key(1), kyber_prekey: key(2) })),
        ];
        for m in &all {
            assert_eq!(&PairMessage::decode(&m.encode()).unwrap(), m);
        }
        for m in [&all[0], &all[2], &all[3], &all[6]] {
            let bytes = m.encode();
            // (Keys with nothing after the first byte are "no keys".)
            for cut in 2..bytes.len() {
                assert!(PairMessage::decode(&bytes[..cut]).is_err(), "{m:?} cut at {cut}");
            }
        }
        assert!(PairMessage::decode(&[]).is_err());
        assert_eq!(PairMessage::decode(&[200, 1, 2]).unwrap(), PairMessage::Unknown);
    }

    #[test]
    fn pings_and_goodbyes_are_small() {
        let (mut a, mut b) = link();
        for (f, m) in [(a.ping(), LinkMessage::Ping), (a.pong(), LinkMessage::Pong), (a.bye(), LinkMessage::Bye)] {
            let f = f.unwrap();
            assert_eq!(f.len(), 33);
            assert_eq!(b.open(&body(f)).unwrap(), m);
        }
    }

    #[test]
    fn a_channel_takes_messages_once_and_in_order() {
        let mut a = Channel::derive(LINK_LABEL, Role::Initiator, b"s", b"k");
        let mut b = Channel::derive(LINK_LABEL, Role::Responder, b"s", b"k");
        let (one, two) = (a.seal(b"1").unwrap(), a.seal(b"2").unwrap());
        assert!(b.open(&two).is_err());
        assert_eq!(b.open(&one).unwrap(), b"1");
        assert!(b.open(&one).is_err());
        assert_eq!(b.open(&two).unwrap(), b"2");
        // Not back to its sender either.
        assert!(a.open(&two).is_err());
    }
}
