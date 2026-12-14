//! Where the key of a contact comes from, and the contact link / QR code that carries it.
//!
//! The contact link (`chatapp://add?n=<number>&s=<server>&k=<key fingerprint>`) names the
//! account and, since `k` exists, the account's identity key: 16 bytes of a SHA-256 of the
//! key (`key_fingerprint`). Older apps ignore `k` (they take only `n` and `s`), and links
//! without `k` are added as before, on the server's word.
//!
//! With `k`, the key the directory gives (or the one already pinned) must match it, or the
//! contact is not added (`key_mismatch`). A match pins that key. Only when the interface says
//! it read the code with the camera (`LinkSource::Camera`; nothing in the link can say so)
//! is the contact also marked verified: a link that travelled through a message or the
//! clipboard may have been changed on the way, together with its `k`.
//!
//! Contact cards shared in a chat (`SharedContact.key_fp`) carry the same fingerprint, of the
//! key the sender has pinned for that person. Adding the card checks it the same way and
//! records that the sender introduced them: a weaker trust than having met.
//!
//! The trust origin of a contact (`TrustOrigin`) is kept with the contact and synced to the
//! account's other devices in its vault record. Records written by older versions have none;
//! applying one keeps the origin this device has (engine/vault.rs).

use std::rc::Rc;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::Inner;
use crate::api::DirectoryEntryDto;
use crate::crypto::{self, unb64};
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::{Contact, TrustOriginView};
use crate::util::{normalize_number, normalize_server_url, now_ms};

const FP_DOMAIN: &[u8] = b"dialog-contact-key-v1\0";
/// Bytes of the fingerprint (128 bits: finding another key with the same one is out of reach).
pub const FP_LEN: usize = 16;

/// Fingerprint of a serialized identity key, as put in contact links and shared contacts:
/// base64url without padding (22 characters).
pub fn key_fingerprint(identity_key: &[u8]) -> String {
    use base64::Engine as _;
    let h = crypto::sha256(&[FP_DOMAIN, identity_key].concat());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&h[..FP_LEN])
}

/// A well-formed fingerprint (22 base64url characters for 16 bytes), normalized; None otherwise.
pub fn parse_fingerprint(s: &str) -> Option<String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim()).ok()?;
    (bytes.len() == FP_LEN).then(|| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

/// How the interface obtained a contact link. Given by the interface next to the link, never
/// read from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkSource {
    /// Read from a code shown on the other person's screen, with this device's camera.
    Camera,
    /// Pasted, typed, opened from a message or read from a picture: it may have been changed.
    #[default]
    Other,
}

/// The parts of a contact link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactLink {
    pub number: String,
    pub server: Option<String>,
    /// The key fingerprint (`k`), normalized; None in links from older versions.
    pub key_fp: Option<String>,
}

/// Parses a contact link, or a bare account number. Parameters other than `n`, `s` and `k`
/// are ignored (as older versions ignore `k`).
pub fn parse_contact_link(link: &str) -> Result<ContactLink> {
    let link = link.trim();
    let Ok(url) = url::Url::parse(link) else {
        return Ok(ContactLink { number: link.to_string(), server: None, key_fp: None });
    };
    let mut number = None;
    let mut server = None;
    let mut key_fp = None;
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "n" => number = Some(v.to_string()),
            "s" => server = Some(v.to_string()),
            "k" => {
                // A link with two different keys, or one that is not a fingerprint, was made
                // by something else than our apps: not used at all.
                let fp = parse_fingerprint(&v).ok_or_else(|| CoreError::invalid("this contact link is damaged"))?;
                if key_fp.as_ref().is_some_and(|f| f != &fp) {
                    return Err(CoreError::invalid("this contact link is damaged"));
                }
                key_fp = Some(fp);
            }
            _ => {}
        }
    }
    Ok(ContactLink { number: number.ok_or_else(|| CoreError::invalid("not a contact link"))?, server, key_fp })
}

/// How we came to trust a contact's key. Stored as JSON in `contacts.trust_origin` and in the
/// contact's vault record; `kind` is a string so that kinds added later pass through older
/// versions untouched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TrustOrigin {
    /// "scanned": their code read with the camera, the key matched.
    /// "compared": marked verified after comparing safety numbers.
    /// "introduced": added from a contact card whose key matched; `by` sent it.
    /// "server": nothing beyond the server's directory (also: a verification taken back).
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default)]
    pub at: i64,
}

pub const ORIGIN_SCANNED: &str = "scanned";
pub const ORIGIN_COMPARED: &str = "compared";
pub const ORIGIN_INTRODUCED: &str = "introduced";
pub const ORIGIN_SERVER: &str = "server";

impl TrustOrigin {
    fn new(kind: &str, by: Option<String>) -> Self {
        Self { kind: kind.to_string(), by, at: now_ms() }
    }

    /// An origin that stands for a verification (it only counts while the contact is verified).
    fn is_verification(&self) -> bool {
        self.kind == ORIGIN_SCANNED || self.kind == ORIGIN_COMPARED
    }
}

/// What the interface is shown, given the stored origin and the verified flag. Verification
/// origins count only together with `verified` (a device of an older version may have taken
/// the verification back without touching the origin); a verified contact without an origin
/// was verified before origins existed, by comparing safety numbers.
pub fn origin_view(origin: Option<&TrustOrigin>, verified: bool) -> Option<TrustOrigin> {
    match origin {
        Some(o) if o.is_verification() => verified.then(|| o.clone()),
        Some(o) if o.kind == ORIGIN_INTRODUCED && o.by.is_some() => {
            Some(o.clone()).filter(|_| !verified).or_else(|| verified.then(|| TrustOrigin { kind: ORIGIN_COMPARED.into(), by: None, at: 0 }))
        }
        _ if verified => Some(TrustOrigin { kind: ORIGIN_COMPARED.into(), by: None, at: 0 }),
        _ => None,
    }
}

impl Inner {
    pub(super) fn trust_origin(&self, account_id: &str) -> Option<TrustOrigin> {
        let json: Option<String> = self
            .db
            .borrow()
            .conn
            .query_row("SELECT trust_origin FROM contacts WHERE account_id = ?1", [account_id], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
            .flatten();
        json.and_then(|j| serde_json::from_str(&j).ok())
    }

    pub(super) fn trust_origin_view(&self, account_id: &str, verified: bool) -> Option<TrustOriginView> {
        let o = origin_view(self.trust_origin(account_id).as_ref(), verified)?;
        let by_name = o.by.as_deref().map(|by| self.contact_name_plain(by));
        Some(TrustOriginView { kind: o.kind, by_account_id: o.by, by_name, at: o.at })
    }

    /// Stores the origin (no vault upload, no event: the caller does both).
    fn store_trust_origin(&self, account_id: &str, origin: &TrustOrigin, verified: Option<bool>) -> Result<()> {
        let json = serde_json::to_string(origin)?;
        self.db.borrow().conn.execute(
            "UPDATE contacts SET trust_origin = ?2, verified = COALESCE(?3, verified), updated_at = ?4 WHERE account_id = ?1",
            params![account_id, json, verified, now_ms()],
        )?;
        Ok(())
    }

    /// `set_verified` records how: comparing safety numbers (unless the code was scanned), or
    /// taking it back.
    pub(super) fn note_verified(&self, account_id: &str, verified: bool) -> Result<()> {
        let cur = self.trust_origin(account_id);
        let keep = cur.as_ref().is_some_and(|o| if verified { o.is_verification() } else { !o.is_verification() });
        if !keep {
            let o = TrustOrigin::new(if verified { ORIGIN_COMPARED } else { ORIGIN_SERVER }, None);
            self.store_trust_origin(account_id, &o, None)?;
        }
        Ok(())
    }

    /// The identity key the fingerprint must match: the pinned one if any (it is the key every
    /// session with them uses), else the directory's. Returns that key; `key_mismatch` when
    /// the fingerprint is of another key.
    fn key_matching(&self, account_id: &str, directory_key: &str, fp: &str) -> Result<Vec<u8>> {
        let pinned: Option<Vec<u8>> = self
            .db
            .borrow()
            .conn
            .query_row("SELECT identity_key FROM identities WHERE account_id = ?1", [account_id], |r| r.get(0))
            .optional()?;
        let key = match pinned {
            Some(k) => k,
            None => unb64(directory_key)?,
        };
        if key_fingerprint(&key) != fp {
            return Err(CoreError::new(
                ErrorCode::KeyMismatch,
                "the security key in the code is not the key of this account: the contact was not added",
            ));
        }
        Ok(key)
    }

    /// Checks a fingerprint against an account's key, then pins that key (after the key
    /// transparency check, as the safety number does).
    async fn check_and_pin(&self, entry: &DirectoryEntryDto, fp: &str) -> Result<()> {
        let key = self.key_matching(&entry.account_id, &entry.identity_key, fp)?;
        if entry.account_id != self.me()? {
            self.kt_require(&entry.account_id, &key).await?;
            self.pin_identity(&entry.account_id, &key)?;
        }
        Ok(())
    }

    async fn directory_by_number(&self, number: &str) -> Result<DirectoryEntryDto> {
        let number = normalize_number(number).ok_or_else(|| CoreError::invalid("invalid account number"))?;
        self.session()?
            .api
            .get(&format!("/v1/directory/number/{number}"))
            .await
            .map_err(|e| if e.code == ErrorCode::NotFound { CoreError::not_found("no account with this number") } else { e })
    }

    pub async fn add_contact_from_link(self: &Rc<Self>, link: &str, source: LinkSource) -> Result<Contact> {
        let link = link.trim();
        if super::username_link::is_username_link(link) {
            return self.add_contact_from_username_link(link).await;
        }
        let parsed = parse_contact_link(link)?;
        if let Some(server) = &parsed.server {
            let mine = self.session()?.account.server_url.clone();
            if normalize_server_url(server).as_deref() != normalize_server_url(&mine).as_deref() {
                return Err(CoreError::new(ErrorCode::DifferentServer, format!("this contact uses another server ({server})")));
            }
        }
        let Some(fp) = parsed.key_fp else {
            // A link from an older version: the server's word, as before.
            return self.add_contact_by_number(&parsed.number, None).await;
        };
        let entry = self.directory_by_number(&parsed.number).await?;
        // Nothing is saved before the key matched.
        self.check_and_pin(&entry, &fp).await?;
        self.save_directory_entry(&entry, None)?;
        if source == LinkSource::Camera && entry.account_id != self.me()? {
            self.store_trust_origin(&entry.account_id, &TrustOrigin::new(ORIGIN_SCANNED, None), Some(true))?;
            self.vault_put_contact(&entry.account_id);
            self.emit_contact(&entry.account_id);
        }
        self.contact_model(&entry.account_id)
    }

    /// Adds the person of a contact card shared in a message. When the card carries a key
    /// fingerprint it must match their key; the contact then records who introduced them.
    pub async fn add_shared_contact(self: &Rc<Self>, message_id: &str, account_id: &str) -> Result<Contact> {
        let msg = self.message_row(message_id)?.ok_or_else(|| CoreError::not_found("message not found"))?;
        let card = msg
            .contacts
            .iter()
            .find(|c| c.account_id == account_id)
            .cloned()
            .ok_or_else(|| CoreError::not_found("no such contact card in this message"))?;
        let name = Some(card.name.clone()).filter(|n| !n.trim().is_empty());
        let Some(fp) = card.key_fp.as_deref().and_then(parse_fingerprint) else {
            return self.add_contact_by_number(&card.number, name).await;
        };
        let entry = self.directory_by_number(&card.number).await?;
        if entry.account_id != card.account_id {
            return Err(CoreError::new(
                ErrorCode::KeyMismatch,
                "the server gives another account for this number than the card names: the contact was not added",
            ));
        }
        self.check_and_pin(&entry, &fp).await?;
        let me = self.me()?;
        // Keep our own name for them if they were saved before.
        let had_name: bool = self
            .db
            .borrow()
            .conn
            .query_row("SELECT local_name IS NOT NULL FROM contacts WHERE account_id = ?1", [&entry.account_id], |r| r.get(0))
            .optional()?
            .unwrap_or(false);
        self.save_directory_entry(&entry, if had_name { None } else { name })?;
        let introducer = msg.sender_account_id.clone();
        if !msg.outgoing && introducer != me && introducer != entry.account_id && entry.account_id != me {
            // An introduction never replaces a verification.
            if !self.contact_model(&entry.account_id)?.verified {
                self.store_trust_origin(&entry.account_id, &TrustOrigin::new(ORIGIN_INTRODUCED, Some(introducer)), None)?;
                self.vault_put_contact(&entry.account_id);
                self.emit_contact(&entry.account_id);
            }
        }
        self.contact_model(&entry.account_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 33] = [5u8; 33];

    #[test]
    fn fingerprint_shape() {
        let fp = key_fingerprint(&KEY);
        assert_eq!(fp.len(), 22);
        assert_eq!(parse_fingerprint(&fp).as_deref(), Some(fp.as_str()));
        assert_ne!(fp, key_fingerprint(&[6u8; 33]));
        assert!(parse_fingerprint("abc").is_none());
        assert!(parse_fingerprint(&"A".repeat(43)).is_none());
        assert!(parse_fingerprint("not base64 at all!!!!!").is_none());
    }

    #[test]
    fn links_from_older_versions_parse_as_before() {
        let l = parse_contact_link("chatapp://add?n=1234567812345678&s=https%3A%2F%2Fchat.example.org").unwrap();
        assert_eq!(l, ContactLink { number: "1234567812345678".into(), server: Some("https://chat.example.org".into()), key_fp: None });
        // A bare number.
        let l = parse_contact_link(" 1234 5678 1234 5678 ").unwrap();
        assert_eq!(l.number, "1234 5678 1234 5678");
        assert_eq!(l.key_fp, None);
        assert!(parse_contact_link("chatapp://add?s=x").is_err());
    }

    #[test]
    fn links_with_a_key() {
        let fp = key_fingerprint(&KEY);
        let l = parse_contact_link(&format!("chatapp://add?n=1234567812345678&s=https%3A%2F%2Fx.org&k={fp}")).unwrap();
        assert_eq!(l.key_fp.as_deref(), Some(fp.as_str()));
        // Unknown parameters are ignored, as older versions ignore `k`; nothing in the link
        // says how it was obtained.
        let l = parse_contact_link(&format!("chatapp://add?n=1234567812345678&k={fp}&src=camera&verified=1")).unwrap();
        assert_eq!(l.key_fp.as_deref(), Some(fp.as_str()));
        // Damaged or contradictory keys make the link unusable.
        assert!(parse_contact_link("chatapp://add?n=1234567812345678&k=short").is_err());
        let other = key_fingerprint(&[6u8; 33]);
        assert!(parse_contact_link(&format!("chatapp://add?n=1234567812345678&k={fp}&k={other}")).is_err());
        assert!(parse_contact_link(&format!("chatapp://add?n=1234567812345678&k={fp}&k={fp}")).is_ok());
    }

    /// The parsing of released versions (only `n` and `s`, everything else ignored) accepts
    /// the new links.
    #[test]
    fn older_parsers_accept_new_links() {
        let fp = key_fingerprint(&KEY);
        let link = format!("chatapp://add?n=1234567812345678&s=https%3A%2F%2Fx.org&k={fp}");
        let url = url::Url::parse(&link).unwrap();
        let (mut n, mut s) = (None, None);
        for (k, v) in url.query_pairs() {
            match k.as_ref() {
                "n" => n = Some(v.to_string()),
                "s" => s = Some(v.to_string()),
                _ => {}
            }
        }
        assert_eq!(n.as_deref(), Some("1234567812345678"));
        assert_eq!(s.as_deref(), Some("https://x.org"));
    }

    #[test]
    fn link_source_comes_only_from_the_request() {
        #[derive(Deserialize)]
        struct Req {
            #[serde(default)]
            source: LinkSource,
        }
        assert_eq!(serde_json::from_str::<Req>("{}").unwrap().source, LinkSource::Other);
        assert_eq!(serde_json::from_str::<Req>(r#"{"source":"camera"}"#).unwrap().source, LinkSource::Camera);
        assert!(serde_json::from_str::<Req>(r#"{"source":"verified"}"#).is_err());
    }

    #[test]
    fn origin_shown() {
        let scanned = TrustOrigin { kind: ORIGIN_SCANNED.into(), by: None, at: 5 };
        assert_eq!(origin_view(Some(&scanned), true).unwrap().kind, ORIGIN_SCANNED);
        // Verification taken back (e.g. by a device of an older version): not shown.
        assert_eq!(origin_view(Some(&scanned), false), None);
        let intro = TrustOrigin { kind: ORIGIN_INTRODUCED.into(), by: Some("x".into()), at: 5 };
        assert_eq!(origin_view(Some(&intro), false).unwrap().kind, ORIGIN_INTRODUCED);
        assert_eq!(origin_view(Some(&intro), true).unwrap().kind, ORIGIN_COMPARED);
        assert_eq!(origin_view(None, true).unwrap().kind, ORIGIN_COMPARED);
        assert_eq!(origin_view(None, false), None);
        let server = TrustOrigin { kind: ORIGIN_SERVER.into(), by: None, at: 5 };
        assert_eq!(origin_view(Some(&server), false), None);
        // A kind from a later version.
        let later = TrustOrigin { kind: "group".into(), by: None, at: 5 };
        assert_eq!(origin_view(Some(&later), false), None);
    }

    #[test]
    fn origin_json_tolerates_other_versions() {
        let o: TrustOrigin = serde_json::from_str(r#"{"kind":"introduced","by":"a","at":3,"extra":true}"#).unwrap();
        assert_eq!(o, TrustOrigin { kind: "introduced".into(), by: Some("a".into()), at: 3 });
        let o: TrustOrigin = serde_json::from_str("{}").unwrap();
        assert_eq!(o.kind, "");
    }
}
