//! The second layer over a direct file transfer (engine/file_transfers.rs): every piece of a
//! file is sealed with a key that only the two apps hold, and the whole file is fingerprinted.
//!
//! The bytes of a transfer travel over a WebRTC data channel, whose own encryption (DTLS) is
//! agreed with classic elliptic curves: whoever records the traffic today could open it once
//! those are broken. The transfer's key is drawn at random by the sender and reaches the
//! receiver inside the offer, over the Signal sessions (post-quantum key agreement), never over
//! the channel. With it:
//!
//! * A file travels as records of at most [`PLAIN`] bytes, each sealed with AES-256-GCM under a
//!   random nonce: `nonce (12) || ciphertext || tag (16)`, at most [`RECORD`] bytes. What is
//!   authenticated with a record says where it belongs (the transfer, the file's index, the
//!   offset of its first byte), so a record cannot be replayed, moved or taken from another file.
//! * Both sides keep a SHA-256 of the file as it goes. After an interruption the receiver names
//!   the fingerprint of what it already has and the sender checks it against the same bytes of
//!   its file before continuing; at the end the sender names the fingerprint of the whole file
//!   and the receiver gives the file its name only if its own is the same.
//!
//! The phone does the same in Kotlin (TransferFiles.kt); `known_answer` below and its twin
//! there hold the two to one format.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::RngCore;
use sha2::{Digest, Sha256};

/// Largest record on the channel.
pub const RECORD: usize = 65_536;
const NONCE: usize = 12;
const TAG: usize = 16;
/// Bytes a record adds to what it carries.
pub const OVERHEAD: usize = NONCE + TAG;
/// Most file bytes in one record.
pub const PLAIN: usize = RECORD - OVERHEAD;
pub const KEY_LEN: usize = 32;
const LABEL: &[u8] = b"dialog-file-transfer-v1";

/// A transfer key as it travels in the offer (base64), or `None` if it is not one.
pub fn parse_key(b64: &str) -> Option<[u8; KEY_LEN]> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(b64).ok()?.try_into().ok()
}

pub fn new_key() -> String {
    use base64::Engine;
    let mut key = [0u8; KEY_LEN];
    rand::rng().fill_bytes(&mut key);
    base64::engine::general_purpose::STANDARD.encode(key)
}

/// Bytes of a file carried by `sealed` bytes of whole records (the last may be short).
pub fn plain_len(sealed: usize) -> usize {
    sealed - OVERHEAD * sealed.div_ceil(RECORD)
}

/// One file of a transfer on one side: seals or opens its records in order and keeps the
/// fingerprint of everything before `position`.
pub struct FileCipher {
    cipher: Aes256Gcm,
    transfer: Vec<u8>,
    index: u32,
    hasher: Sha256,
    position: u64,
}

impl FileCipher {
    pub fn new(key: &[u8; KEY_LEN], transfer_id: &str, index: u32) -> Self {
        FileCipher { cipher: Aes256Gcm::new_from_slice(key).expect("32-byte key"), transfer: transfer_id.as_bytes().to_vec(), index, hasher: Sha256::new(), position: 0 }
    }

    /// Bytes of the file gone through so far.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Fingerprint (hex) of the file up to `position`.
    pub fn fingerprint(&self) -> String {
        hex::encode(self.hasher.clone().finalize())
    }

    /// Takes in bytes that are already on this side (the part before a continued transfer).
    pub fn absorb(&mut self, plain: &[u8]) {
        self.hasher.update(plain);
        self.position += plain.len() as u64;
    }

    /// Starts the file over.
    pub fn reset(&mut self) {
        self.hasher = Sha256::new();
        self.position = 0;
    }

    fn aad(&self) -> Vec<u8> {
        let mut aad = Vec::with_capacity(LABEL.len() + self.transfer.len() + 13);
        aad.extend_from_slice(LABEL);
        aad.push(0);
        aad.extend_from_slice(&self.transfer);
        aad.extend_from_slice(&self.index.to_be_bytes());
        aad.extend_from_slice(&self.position.to_be_bytes());
        aad
    }

    /// Seals the next bytes of the file as records, appended to `out`.
    pub fn seal(&mut self, plain: &[u8], out: &mut Vec<u8>) {
        for piece in plain.chunks(PLAIN) {
            let mut nonce = [0u8; NONCE];
            rand::rng().fill_bytes(&mut nonce);
            self.seal_with(&nonce, piece, out);
        }
    }

    fn seal_with(&mut self, nonce: &[u8; NONCE], piece: &[u8], out: &mut Vec<u8>) {
        let aad = self.aad();
        let sealed = self.cipher.encrypt(Nonce::from_slice(nonce), Payload { msg: piece, aad: &aad }).expect("AES-GCM seals in memory");
        out.extend_from_slice(nonce);
        out.extend_from_slice(&sealed);
        self.absorb(piece);
    }

    /// Opens whole records that follow each other (only the last may be short). Fails, changing
    /// nothing, when one of them is not the next record of this file under this key.
    pub fn open(&mut self, sealed: &[u8]) -> Option<Vec<u8>> {
        let mut plain = Vec::with_capacity(sealed.len());
        let (hasher, position) = (self.hasher.clone(), self.position);
        for record in sealed.chunks(RECORD) {
            let opened = (record.len() > OVERHEAD)
                .then(|| self.cipher.decrypt(Nonce::from_slice(&record[..NONCE]), Payload { msg: &record[NONCE..], aad: &self.aad() }).ok())
                .flatten();
            let Some(piece) = opened else {
                self.hasher = hasher;
                self.position = position;
                return None;
            };
            self.absorb(&piece);
            plain.extend_from_slice(&piece);
        }
        Some(plain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "ee866c10-dc2d-4b84-bb56-8e6599eab4d5";

    fn bytes(n: usize) -> Vec<u8> {
        (0..n).map(|k| (k * 31 + (k >> 9)) as u8).collect()
    }

    #[test]
    fn a_file_goes_through_whole() {
        let key = parse_key(&new_key()).unwrap();
        for size in [0, 1, PLAIN - 1, PLAIN, PLAIN + 1, 3 * PLAIN + 17] {
            let file = bytes(size);
            let (mut tx, mut rx) = (FileCipher::new(&key, ID, 2), FileCipher::new(&key, ID, 2));
            let mut sealed = Vec::new();
            tx.seal(&file, &mut sealed);
            assert_eq!(plain_len(sealed.len()), size);
            assert!(sealed.chunks(RECORD).all(|r| r.len() <= RECORD));
            assert_eq!(rx.open(&sealed).unwrap(), file);
            assert_eq!(rx.position(), size as u64);
            assert_eq!(tx.fingerprint(), rx.fingerprint());
            assert_eq!(tx.fingerprint(), hex::encode(Sha256::digest(&file)));
        }
    }

    #[test]
    fn a_continued_file_has_the_fingerprint_of_the_whole() {
        let key = parse_key(&new_key()).unwrap();
        let file = bytes(2 * PLAIN + 500);
        let have = PLAIN + 123;
        let (mut tx, mut rx) = (FileCipher::new(&key, ID, 0), FileCipher::new(&key, ID, 0));
        rx.absorb(&file[..have]);
        tx.absorb(&file[..have]);
        assert_eq!(tx.fingerprint(), rx.fingerprint());
        let mut sealed = Vec::new();
        tx.seal(&file[have..], &mut sealed);
        assert_eq!(rx.open(&sealed).unwrap(), &file[have..]);
        assert_eq!(rx.fingerprint(), hex::encode(Sha256::digest(&file)));
        // A different beginning shows before a byte is sent.
        let mut other = FileCipher::new(&key, ID, 0);
        let mut changed = file[..have].to_vec();
        changed[7] ^= 1;
        other.absorb(&changed);
        assert_ne!(other.fingerprint(), tx.fingerprint());
    }

    #[test]
    fn a_record_is_only_good_in_its_place() {
        let key = parse_key(&new_key()).unwrap();
        let file = bytes(2 * PLAIN);
        let mut sealed = Vec::new();
        FileCipher::new(&key, ID, 1).seal(&file, &mut sealed);
        let (first, second) = sealed.split_at(RECORD);
        let fresh = || FileCipher::new(&key, ID, 1);
        // In order: fine. Out of order, repeated, in another file, another transfer, under
        // another key, changed or cut: refused, and the cipher is where it was.
        let mut rx = fresh();
        assert!(rx.open(first).is_some() && rx.open(second).is_some());
        let mut rx = fresh();
        assert!(rx.open(second).is_none());
        assert_eq!(rx.position(), 0);
        assert!(rx.open(first).is_some());
        let at = rx.fingerprint();
        assert!(rx.open(first).is_none(), "a record twice");
        assert_eq!((rx.position(), rx.fingerprint()), (PLAIN as u64, at));
        assert!(FileCipher::new(&key, ID, 0).open(first).is_none(), "another file");
        assert!(FileCipher::new(&key, "0b0e7a52-3c41-4a37-9c55-1d2f3a4b5c6d", 1).open(first).is_none(), "another transfer");
        assert!(FileCipher::new(&[9u8; 32], ID, 1).open(first).is_none(), "another key");
        let mut bad = first.to_vec();
        bad[100] ^= 1;
        assert!(fresh().open(&bad).is_none(), "a changed byte");
        assert!(fresh().open(&first[..RECORD - 1]).is_none(), "a cut record");
        assert!(fresh().open(&first[..OVERHEAD]).is_none(), "an empty record");
        // Two records where the first is good and the second is not: nothing is taken.
        let mut rx = fresh();
        let mut both = first.to_vec();
        both.extend_from_slice(first);
        assert!(rx.open(&both).is_none());
        assert_eq!(rx.position(), 0);
    }

    #[test]
    fn keys_are_32_bytes() {
        assert!(parse_key(&new_key()).is_some());
        assert_ne!(new_key(), new_key());
        assert!(parse_key("").is_none());
        assert!(parse_key("AAAA").is_none());
        assert!(parse_key("not base64 at all").is_none());
    }

    /// The same record the phone must produce and open (TransferFiles.kt, `knownAnswer`).
    #[test]
    fn known_answer() {
        let key: [u8; 32] = std::array::from_fn(|k| k as u8);
        let mut tx = FileCipher::new(&key, ID, 3);
        tx.absorb(b"before");
        let mut out = Vec::new();
        tx.seal_with(&[7u8; NONCE], b"hello, direct transfer", &mut out);
        assert_eq!(hex::encode(&out), KNOWN_RECORD);
        assert_eq!(tx.fingerprint(), hex::encode(Sha256::digest(b"beforehello, direct transfer")));
        let mut rx = FileCipher::new(&key, ID, 3);
        rx.absorb(b"before");
        assert_eq!(rx.open(&hex::decode(KNOWN_RECORD).unwrap()).unwrap(), b"hello, direct transfer");
    }

    const KNOWN_RECORD: &str = "070707070707070707070707670fca300023f790afef76e3f47180e9c032fe15ed8524452e47e203738a86c0f14e147e982a";
}
