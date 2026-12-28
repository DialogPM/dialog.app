//! The file format of local backups (engine/backup.rs): the history of an account written to
//! a folder the user chose, readable again only with the account's keys.
//!
//! ```text
//! header (64 bytes, in the clear, authenticated with every frame):
//!   MAGIC "DLGBKUP1" (8) || format version u16 BE || flags u16 BE (0) || salt (32)
//!   || created at, ms, i64 BE || 12 zero bytes
//! frames, one after the other, until the end frame:
//!   length of the sealed frame u32 BE || AES-256-GCM(frame key, plaintext)
//! ```
//!
//! The frame key is HKDF-SHA256(salt = the header's salt, ikm = the account's backup key,
//! info "chatapp/local-backup/v1"). The backup key is derived from the account secret (the
//! 24 words, with the seed passphrase if the account has one: crypto::AccountKeys), so a
//! backup opens on any device the account signs in on, and nowhere else. Every file has its
//! own random salt and so its own key, which makes counter nonces safe: frame `i` uses the
//! nonce `0u32 || i (u64 BE)` and authenticates the header, its index and whether it is the
//! end frame. Frames cannot be reordered, dropped, swapped between files or cut off without
//! the reader noticing.
//!
//! A frame's plaintext is a kind byte and its body: the summary first (JSON), then records
//! (JSON, as the server vault holds them), media (a start frame naming the attachment and its
//! size, then its bytes in chunks of at most [`MEDIA_CHUNK`]), and the end frame with the
//! counts. Media is never held whole in memory, on either side.

use std::io::{BufRead, BufReader, Read, Seek, Write};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::crypto::random_bytes;
use crate::error::{CoreError, Result};

pub const MAGIC: &[u8; 8] = b"DLGBKUP1";
pub const VERSION: u16 = 1;
pub const HEADER_LEN: usize = 64;
/// Most bytes of media in one frame.
pub const MEDIA_CHUNK: usize = 1024 * 1024;
/// Largest sealed frame a reader accepts (a record holds at most a few hundred KiB).
const MAX_FRAME: usize = 4 * 1024 * 1024;
const TAG: usize = 16;
/// Largest end frame (a few numbers).
const MAX_END: usize = 4096;

pub const KIND_SUMMARY: u8 = 1;
pub const KIND_RECORD: u8 = 2;
pub const KIND_MEDIA_START: u8 = 3;
pub const KIND_MEDIA_CHUNK: u8 = 4;
pub const KIND_END: u8 = 5;

/// First frame: whose backup it is and what it holds.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Summary {
    pub account_id: String,
    pub created_at: i64,
    pub with_media: bool,
}

/// A media file follows: the attachment of a message restored from an earlier record.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MediaStart {
    pub message_id: String,
    pub attachment_id: String,
    pub size: u64,
}

/// Last frame.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct End {
    pub records: u64,
    pub messages: u64,
    pub media: u64,
}

fn frame_cipher(backup_key: &[u8; 32], salt: &[u8]) -> Aes256Gcm {
    let hk = Hkdf::<Sha256>::new(Some(salt), backup_key);
    let mut key = [0u8; 32];
    hk.expand(b"chatapp/local-backup/v1", &mut key).expect("valid length");
    Aes256Gcm::new_from_slice(&key).expect("32-byte key")
}

fn nonce(index: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[4..].copy_from_slice(&index.to_be_bytes());
    n
}

fn aad(header: &[u8], index: u64, last: bool) -> Vec<u8> {
    let mut a = Vec::with_capacity(header.len() + 9);
    a.extend_from_slice(header);
    a.extend_from_slice(&index.to_be_bytes());
    a.push(last as u8);
    a
}

fn corrupt() -> CoreError {
    CoreError::invalid("backup_corrupt")
}

pub struct Writer<W: Write> {
    out: W,
    cipher: Aes256Gcm,
    header: [u8; HEADER_LEN],
    index: u64,
    done: bool,
}

impl<W: Write> Writer<W> {
    /// Writes the header; the summary is the first frame the caller writes.
    pub fn new(backup_key: &[u8; 32], created_at: i64, mut out: W) -> Result<Self> {
        let salt = random_bytes::<32>();
        let mut header = [0u8; HEADER_LEN];
        header[..8].copy_from_slice(MAGIC);
        header[8..10].copy_from_slice(&VERSION.to_be_bytes());
        header[12..44].copy_from_slice(&salt);
        header[44..52].copy_from_slice(&created_at.to_be_bytes());
        out.write_all(&header)?;
        Ok(Self { out, cipher: frame_cipher(backup_key, &salt), header, index: 0, done: false })
    }

    fn frame(&mut self, kind: u8, body: &[u8], last: bool) -> Result<()> {
        if self.done {
            return Err(CoreError::internal("backup already finished"));
        }
        let mut plain = Vec::with_capacity(1 + body.len());
        plain.push(kind);
        plain.extend_from_slice(body);
        let sealed = self
            .cipher
            .encrypt(Nonce::from_slice(&nonce(self.index)), Payload { msg: &plain, aad: &aad(&self.header, self.index, last) })
            .map_err(|_| CoreError::internal("encryption failed"))?;
        if sealed.len() > MAX_FRAME {
            return Err(CoreError::invalid("backup frame too large"));
        }
        self.out.write_all(&(sealed.len() as u32).to_be_bytes())?;
        self.out.write_all(&sealed)?;
        self.index += 1;
        Ok(())
    }

    pub fn json<T: Serialize>(&mut self, kind: u8, value: &T) -> Result<()> {
        let body = serde_json::to_vec(value)?;
        self.frame(kind, &body, false)
    }

    pub fn raw(&mut self, kind: u8, body: &[u8]) -> Result<()> {
        self.frame(kind, body, false)
    }

    /// Writes the end frame and flushes; returns the output.
    pub fn finish(mut self, end: &End) -> Result<W> {
        let body = serde_json::to_vec(end)?;
        self.frame(KIND_END, &body, true)?;
        self.done = true;
        self.out.flush()?;
        Ok(self.out)
    }
}

/// The parts of the header anyone can read (no key needed).
#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub version: u16,
    pub created_at: i64,
}

pub fn parse_header(header: &[u8]) -> Result<Header> {
    if header.len() < HEADER_LEN || &header[..8] != MAGIC {
        return Err(CoreError::invalid("not_a_backup"));
    }
    let version = u16::from_be_bytes([header[8], header[9]]);
    if version != VERSION {
        return Err(CoreError::invalid("backup_version"));
    }
    Ok(Header { version, created_at: i64::from_be_bytes(header[44..52].try_into().expect("8 bytes")) })
}

pub struct Reader<R: Read> {
    input: R,
    cipher: Aes256Gcm,
    header: [u8; HEADER_LEN],
    index: u64,
    ended: bool,
    pub info: Header,
}

/// One frame read back: its kind and body.
pub struct Frame {
    pub kind: u8,
    pub body: Vec<u8>,
}

impl<R: Read> Reader<R> {
    pub fn new(backup_key: &[u8; 32], mut input: R) -> Result<Self> {
        let mut header = [0u8; HEADER_LEN];
        input.read_exact(&mut header).map_err(|_| CoreError::invalid("not_a_backup"))?;
        let info = parse_header(&header)?;
        let cipher = frame_cipher(backup_key, &header[12..44]);
        Ok(Self { input, cipher, header, index: 0, ended: false, info })
    }

    /// The next frame; `None` after the end frame. A file cut short, altered, or written for
    /// another account fails here.
    pub fn next(&mut self) -> Result<Option<Frame>> {
        if self.ended {
            return Ok(None);
        }
        let mut len = [0u8; 4];
        self.input.read_exact(&mut len).map_err(|_| corrupt())?;
        let len = u32::from_be_bytes(len) as usize;
        if !(TAG + 1..=MAX_FRAME).contains(&len) {
            return Err(corrupt());
        }
        let mut sealed = vec![0u8; len];
        self.input.read_exact(&mut sealed).map_err(|_| corrupt())?;
        let n = Nonce::from_slice(&nonce(self.index)).to_owned();
        // Not knowing whether it is the end frame, both are tried: only one can open.
        let (plain, last) = match self.cipher.decrypt(&n, Payload { msg: &sealed, aad: &aad(&self.header, self.index, false) }) {
            Ok(p) => (p, false),
            Err(_) => match self.cipher.decrypt(&n, Payload { msg: &sealed, aad: &aad(&self.header, self.index, true) }) {
                Ok(p) => (p, true),
                // The first frame failing: the wrong account (or a damaged file).
                Err(_) if self.index == 0 => return Err(CoreError::invalid("backup_wrong_account")),
                Err(_) => return Err(corrupt()),
            },
        };
        if plain.is_empty() || (plain[0] == KIND_END) != last {
            return Err(corrupt());
        }
        self.index += 1;
        self.ended = last;
        let kind = plain[0];
        Ok(Some(Frame { kind, body: plain[1..].to_vec() }))
    }
}

/// The end frame of a finished backup, without opening the others: their lengths are in the
/// clear, so they are stepped over. Tells what a file holds, whatever its size; that the rest
/// of it is intact is not checked.
pub fn read_end<R: Read + Seek>(backup_key: &[u8; 32], input: R) -> Result<(Header, End)> {
    let mut r = Reader::new(backup_key, BufReader::new(input))?;
    loop {
        let mut len = [0u8; 4];
        r.input.read_exact(&mut len).map_err(|_| corrupt())?;
        let len = u32::from_be_bytes(len) as usize;
        if !(TAG + 1..=MAX_FRAME).contains(&len) {
            return Err(corrupt());
        }
        // Only a short frame can be the end one: opened when nothing follows it.
        if len <= MAX_END {
            let mut sealed = vec![0u8; len];
            r.input.read_exact(&mut sealed).map_err(|_| corrupt())?;
            if r.input.fill_buf()?.is_empty() {
                let n = nonce(r.index);
                let plain = r
                    .cipher
                    .decrypt(Nonce::from_slice(&n), Payload { msg: &sealed, aad: &aad(&r.header, r.index, true) })
                    .map_err(|_| corrupt())?;
                let body = plain.strip_prefix(&[KIND_END]).ok_or_else(corrupt)?;
                return Ok((r.info, serde_json::from_slice(body).map_err(|_| corrupt())?));
            }
        } else {
            r.input.seek_relative(len as i64)?;
        }
        r.index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(key: &[u8; 32]) -> Vec<u8> {
        let mut w = Writer::new(key, 1234, Vec::new()).unwrap();
        w.json(KIND_SUMMARY, &Summary { account_id: "a".into(), created_at: 1234, with_media: true }).unwrap();
        w.json(KIND_RECORD, &serde_json::json!({ "r": "settings" })).unwrap();
        w.json(KIND_MEDIA_START, &MediaStart { message_id: "m".into(), attachment_id: "m-0".into(), size: 3 }).unwrap();
        w.raw(KIND_MEDIA_CHUNK, b"abc").unwrap();
        w.finish(&End { records: 1, messages: 0, media: 1 }).unwrap()
    }

    fn read_all(key: &[u8; 32], data: &[u8]) -> Result<Vec<(u8, Vec<u8>)>> {
        let mut r = Reader::new(key, std::io::Cursor::new(data))?;
        let mut out = Vec::new();
        while let Some(f) = r.next()? {
            out.push((f.kind, f.body));
        }
        Ok(out)
    }

    #[test]
    fn roundtrip() {
        let key = random_bytes::<32>();
        let data = sample(&key);
        assert_eq!(parse_header(&data).unwrap().created_at, 1234);
        let frames = read_all(&key, &data).unwrap();
        assert_eq!(frames.iter().map(|f| f.0).collect::<Vec<_>>(), vec![KIND_SUMMARY, KIND_RECORD, KIND_MEDIA_START, KIND_MEDIA_CHUNK, KIND_END]);
        assert_eq!(frames[3].1, b"abc");
        assert!(!data.windows(3).any(|w| w == b"abc"), "media in the clear");
    }

    #[test]
    fn the_end_is_read_without_the_rest() {
        let key = [3u8; 32];
        let mut w = Writer::new(&key, 77, Vec::new()).unwrap();
        w.raw(KIND_RECORD, b"{}").unwrap();
        w.raw(KIND_MEDIA_CHUNK, &vec![1; MEDIA_CHUNK]).unwrap();
        w.raw(KIND_RECORD, &vec![b' '; MAX_END]).unwrap();
        let end = End { records: 2, messages: 1, media: 1 };
        let data = w.finish(&end).unwrap();
        let read = |key: &[u8; 32], data: &[u8]| read_end(key, std::io::Cursor::new(data.to_vec()));
        let (h, got) = read(&key, &data).unwrap();
        assert_eq!((h.created_at, got), (77, end));
        assert!(read(&[4u8; 32], &data).is_err());
        for cut in [0, 10, HEADER_LEN, HEADER_LEN + 3, data.len() / 2, data.len() - 1] {
            assert!(read(&key, &data[..cut]).is_err(), "{cut}");
        }
    }

    #[test]
    fn another_key_cut_files_and_changes_are_refused() {
        let key = random_bytes::<32>();
        let data = sample(&key);
        let e = read_all(&random_bytes::<32>(), &data).err().unwrap();
        assert_eq!(e.message, "backup_wrong_account");
        // Cut before the end frame: never a complete-looking backup.
        for cut in [HEADER_LEN + 10, data.len() - 1, data.len() - 40] {
            assert!(read_all(&key, &data[..cut]).is_err(), "cut at {cut}");
        }
        // One bit flipped anywhere after the magic.
        for at in [20, HEADER_LEN + 6, data.len() / 2, data.len() - 3] {
            let mut d = data.clone();
            d[at] ^= 1;
            assert!(read_all(&key, &d).is_err(), "flip at {at}");
        }
        // A frame dropped (lengths are in the clear, so this is easy to try).
        let first = u32::from_be_bytes(data[HEADER_LEN..HEADER_LEN + 4].try_into().unwrap()) as usize;
        let second_at = HEADER_LEN + 4 + first;
        let second = u32::from_be_bytes(data[second_at..second_at + 4].try_into().unwrap()) as usize;
        let mut d = data[..second_at].to_vec();
        d.extend_from_slice(&data[second_at + 4 + second..]);
        assert!(read_all(&key, &d).is_err());
        assert_eq!(parse_header(b"something else entirely, not a backup file at all.......................").unwrap_err().message, "not_a_backup");
    }
}
