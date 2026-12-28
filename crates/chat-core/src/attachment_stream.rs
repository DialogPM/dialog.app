//! The encryption of attachments (crypto.rs `encrypt_attachment`) in pieces, so that a large
//! file is never whole in memory and an interrupted transfer can go on:
//! - [`Sealer`] makes the ciphertext from the start to the end. With the same key, IV and
//!   content it makes the same bytes, so an upload goes on after those the server holds. A key
//!   and IV must only ever be used for one content.
//! - [`open`] checks a received ciphertext, all of it, before it decrypts any of it.

use std::io::{Read, Seek, SeekFrom, Write};

use aes::cipher::{generic_array::GenericArray, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use hmac::Mac;
use sha2::{Digest, Sha256};

use crate::crypto::HmacSha256;
use crate::error::{CoreError, Result};
use crate::media_crypto;

type CbcEnc = cbc::Encryptor<aes::Aes256>;
type CbcDec = cbc::Decryptor<aes::Aes256>;

const BLOCK: usize = 16;
const IV: usize = 16;
const MAC: usize = 32;
const PIECE: usize = 1 << 20;

/// Size of the ciphertext of `padded` bytes.
pub fn sealed_len(padded: u64) -> u64 {
    IV as u64 + (padded / BLOCK as u64 + 1) * BLOCK as u64 + MAC as u64
}

/// Encrypts what `source` gives (`len` bytes, then zeros up to `padded`).
pub struct Sealer<R> {
    source: R,
    len: u64,
    padded: u64,
    /// Bytes of the padded plaintext encrypted so far.
    done: u64,
    cipher: CbcEnc,
    mac: Option<HmacSha256>,
    hash: Sha256,
    /// Made, not yet taken by `next`.
    out: Vec<u8>,
}

impl<R: Read> Sealer<R> {
    pub fn new(key: &[u8], iv: &[u8], source: R, len: u64, padded: u64) -> Result<Self> {
        if key.len() != 64 || iv.len() != IV || padded < len {
            return Err(CoreError::invalid("bad attachment key"));
        }
        let mut s = Self {
            source,
            len,
            padded,
            done: 0,
            cipher: CbcEnc::new_from_slices(&key[..32], iv).expect("valid key/iv sizes"),
            mac: Some(<HmacSha256 as Mac>::new_from_slice(&key[32..]).expect("any key size")),
            hash: Sha256::new(),
            out: Vec::new(),
        };
        s.push(iv);
        Ok(s)
    }

    /// Adds bytes of the ciphertext covered by the MAC.
    fn push(&mut self, bytes: &[u8]) {
        if let Some(mac) = &mut self.mac {
            mac.update(bytes);
        }
        self.hash.update(bytes);
        self.out.extend_from_slice(bytes);
    }

    fn fill(&mut self) -> Result<()> {
        let n = (self.padded - self.done).min(PIECE as u64) as usize;
        let mut buf = vec![0u8; n];
        let real = self.len.saturating_sub(self.done).min(n as u64) as usize;
        self.source.read_exact(&mut buf[..real])?;
        self.done += n as u64;
        let last = self.done == self.padded;
        if last {
            let pad = BLOCK - n % BLOCK;
            buf.resize(n + pad, pad as u8);
        }
        for block in buf.chunks_exact_mut(BLOCK) {
            self.cipher.encrypt_block_mut(GenericArray::from_mut_slice(block));
        }
        self.push(&buf);
        if last {
            let tag = self.mac.take().expect("taken only here").finalize().into_bytes();
            self.hash.update(tag);
            self.out.extend_from_slice(&tag);
        }
        Ok(())
    }

    /// The next `n` bytes of the ciphertext; fewer only at its end.
    pub fn next(&mut self, n: usize) -> Result<Vec<u8>> {
        while self.out.len() < n && self.mac.is_some() {
            self.fill()?;
        }
        let rest = self.out.split_off(n.min(self.out.len()));
        Ok(std::mem::replace(&mut self.out, rest))
    }

    /// Passes over `n` bytes (they still count for the digest).
    pub fn skip(&mut self, mut n: u64) -> Result<()> {
        while n > 0 {
            let got = self.next(n.min(PIECE as u64) as usize)?.len() as u64;
            if got == 0 {
                return Err(CoreError::internal("the upload is longer than the file"));
            }
            n -= got;
        }
        Ok(())
    }

    /// The digest of the whole ciphertext, once all of it was made.
    pub fn digest(&self) -> Option<[u8; 32]> {
        self.mac.is_none().then(|| self.hash.clone().finalize().into())
    }
}

/// Reads `len` bytes of `file` from `at` on, in pieces.
fn pieces(file: &mut (impl Read + Seek), at: u64, len: u64, mut each: impl FnMut(&mut [u8]) -> Result<()>) -> Result<()> {
    file.seek(SeekFrom::Start(at))?;
    let mut buf = vec![0u8; PIECE];
    let mut left = len;
    while left > 0 {
        let n = left.min(PIECE as u64) as usize;
        file.read_exact(&mut buf[..n])?;
        each(&mut buf[..n])?;
        left -= n as u64;
    }
    Ok(())
}

/// Decrypts an attachment of `total` bytes, held in `file` from `at` on, into `out` as a media
/// file at rest (media_crypto.rs), without the padding after `size` bytes.
///
/// The digest and the MAC of the whole file are checked before anything is decrypted. The digest
/// is checked again over the bytes that were decrypted: `out` is to be used only when this
/// succeeds, whoever else can write to the file.
#[allow(clippy::too_many_arguments)]
pub fn open<W: Write>(file: &mut (impl Read + Seek), at: u64, total: u64, key: &[u8], digest: &[u8], size: u64, master: &[u8; 32], out: W) -> Result<W> {
    if key.len() != 64 {
        return Err(CoreError::invalid("attachment key must be 64 bytes"));
    }
    let body = total.saturating_sub((IV + MAC) as u64);
    if body < BLOCK as u64 {
        return Err(CoreError::internal("attachment too short"));
    }
    let check = |hash: Sha256| {
        let ok = bool::from(subtle::ConstantTimeEq::ct_eq(&hash.finalize()[..], digest));
        if ok { Ok(()) } else { Err(CoreError::internal("attachment digest mismatch")) }
    };
    let mut hash = Sha256::new();
    let mut mac = <HmacSha256 as Mac>::new_from_slice(&key[32..]).expect("any key size");
    pieces(file, at, IV as u64 + body, |b| {
        hash.update(&*b);
        mac.update(b);
        Ok(())
    })?;
    let mut tag = [0u8; MAC];
    file.read_exact(&mut tag)?;
    hash.update(tag);
    check(hash)?;
    mac.verify_slice(&tag).map_err(|_| CoreError::internal("attachment MAC mismatch"))?;
    if !body.is_multiple_of(BLOCK as u64) {
        return Err(CoreError::internal("attachment padding error"));
    }

    // The last block tells how long the plaintext is.
    let decryptor = |iv: &[u8]| CbcDec::new_from_slices(&key[..32], iv).expect("valid key/iv sizes");
    let mut last = [0u8; 2 * BLOCK];
    file.seek(SeekFrom::Start(at + IV as u64 + body - 2 * BLOCK as u64))?;
    file.read_exact(&mut last)?;
    let (before, last) = last.split_at_mut(BLOCK);
    decryptor(before).decrypt_block_mut(GenericArray::from_mut_slice(last));
    let pad = last[BLOCK - 1];
    if pad == 0 || pad as usize > BLOCK || last[BLOCK - pad as usize..].iter().any(|b| *b != pad) {
        return Err(CoreError::internal("attachment padding error"));
    }
    let len = (body - pad as u64).min(size);

    let mut iv = [0u8; IV];
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(&mut iv)?;
    let mut hash = Sha256::new();
    hash.update(iv);
    let mut cipher = decryptor(&iv);
    let mut sealed = media_crypto::Encryptor::new(master, len, out)?;
    let mut left = len;
    pieces(file, at + IV as u64, body, |b| {
        hash.update(&*b);
        for block in b.chunks_exact_mut(BLOCK) {
            cipher.decrypt_block_mut(GenericArray::from_mut_slice(block));
        }
        let n = left.min(b.len() as u64);
        left -= n;
        sealed.write(&b[..n as usize])
    })?;
    file.read_exact(&mut tag)?;
    hash.update(tag);
    check(hash)?;
    sealed.finish()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::crypto::{decrypt_attachment, encrypt_attachment, padded_attachment_size, random_bytes, sha256};

    fn sample(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 253) as u8).collect()
    }

    fn sealer(key: &[u8; 64], iv: &[u8; 16], plain: &[u8], padded: usize) -> Sealer<Cursor<Vec<u8>>> {
        Sealer::new(key, iv, Cursor::new(plain.to_vec()), plain.len() as u64, padded as u64).unwrap()
    }

    fn all(s: &mut Sealer<Cursor<Vec<u8>>>, step: usize) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let piece = s.next(step).unwrap();
            if piece.is_empty() {
                return out;
            }
            out.extend(piece);
        }
    }

    #[test]
    fn every_client_can_read_what_is_sealed_in_pieces() {
        for size in [1usize, 15, 16, 541, PIECE - 1, PIECE, PIECE + 1, 2 * PIECE + 77] {
            let (key, iv, plain) = (random_bytes::<64>(), random_bytes::<16>(), sample(size));
            let padded = padded_attachment_size(size, usize::MAX);
            let mut s = sealer(&key, &iv, &plain, padded);
            assert!(s.digest().is_none());
            let sealed = all(&mut s, 300_000);
            assert_eq!(sealed.len() as u64, sealed_len(padded as u64), "{size}");
            let digest = s.digest().unwrap();
            assert_eq!(digest, sha256(&sealed));
            let opened = decrypt_attachment(&key, &digest, &sealed).unwrap();
            assert_eq!(opened.len(), padded);
            assert!(opened[..size] == plain[..] && opened[size..].iter().all(|b| *b == 0), "{size}");
        }
    }

    #[test]
    fn it_goes_on_with_the_same_bytes() {
        let (key, iv, plain) = (random_bytes::<64>(), random_bytes::<16>(), sample(3 * PIECE + 5));
        let mut first = sealer(&key, &iv, &plain, plain.len());
        let sealed = all(&mut first, 1000);
        for at in [0, 1, 16, PIECE + 3, sealed.len() - 1, sealed.len()] {
            let mut again = sealer(&key, &iv, &plain, plain.len());
            again.skip(at as u64).unwrap();
            assert!(all(&mut again, 777_777) == sealed[at..], "{at}");
            assert_eq!(again.digest(), first.digest());
        }
        assert!(sealer(&key, &iv, &plain, plain.len()).skip(sealed.len() as u64 + 1).is_err());
        // A file shorter than it was.
        let mut short = Sealer::new(&key, &iv, Cursor::new(vec![1u8; 10]), 20, 20).unwrap();
        assert!(short.next(100).is_err());
    }

    #[test]
    fn opens_only_what_is_whole_and_genuine() {
        let master = random_bytes::<32>();
        for size in [1usize, 16, 541, PIECE, 2 * PIECE + 100] {
            let plain = sample(size);
            let enc = encrypt_attachment(&plain);
            let try_open = |data: &[u8], key: &[u8], digest: &[u8], size: u64| {
                let mut file = b"head".to_vec();
                file.extend_from_slice(data);
                open(&mut Cursor::new(file), 4, data.len() as u64, key, digest, size, &master, Vec::new())
            };
            let out = try_open(&enc.ciphertext, &enc.key, &enc.digest, u64::MAX).unwrap();
            assert!(media_crypto::decrypt(&master, &out).unwrap() == plain, "{size}");
            let cut = try_open(&enc.ciphertext, &enc.key, &enc.digest, size as u64 / 2).unwrap();
            assert!(media_crypto::decrypt(&master, &cut).unwrap() == plain[..size / 2]);

            for at in [0, 20, enc.ciphertext.len() - 1] {
                let mut bad = enc.ciphertext.clone();
                bad[at] ^= 1;
                assert!(try_open(&bad, &enc.key, &enc.digest, size as u64).is_err(), "a changed byte {at}");
                assert!(try_open(&bad, &enc.key, &sha256(&bad), size as u64).is_err(), "the MAC, not only the digest");
            }
            let short = &enc.ciphertext[..enc.ciphertext.len() - 16];
            assert!(try_open(short, &enc.key, &enc.digest, size as u64).is_err());
            assert!(try_open(&enc.ciphertext, &random_bytes::<64>(), &enc.digest, size as u64).is_err());
            assert!(try_open(&enc.ciphertext[..40], &enc.key, &enc.digest, size as u64).is_err());
        }
    }
}
