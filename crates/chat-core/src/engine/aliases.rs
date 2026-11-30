//! Username aliases: more names that lead to this account (server-rs api/username.rs), and
//! "found you through @alias".
//!
//! Someone who gives support for several products puts a different alias in each of them and
//! wants to see, when a stranger writes, which one led to the account. The server cannot say:
//! it only answers lookups. So the sender's app says it, inside the encrypted message:
//!
//! - looking up a name that is an alias returns the directory entry with `via_alias`; the app
//!   remembers it for that account (`kv found_via`), and forgets it when the same account is
//!   later looked up some other way (number, main username);
//! - while it is remembered, every data message sent to that account carries
//!   `DataMessage::via_alias`; it is forgotten once they answer, so only the opening of a
//!   conversation carries it;
//! - the receiver keeps it on the contact (`contacts.via_alias`) only if the name really is
//!   an alias of its own account (the set of aliases this device has seen for the account,
//!   refreshed from the server when a claim does not match), so a modified app cannot make up
//!   a label.
//!
//! The server learns nothing new: it already saw the lookup of the alias. Aliases are not
//! separate identities: number and identity key are the account's, whichever name was used.

use std::collections::BTreeMap;
use std::rc::Rc;

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::username_link::{encrypt_username, format_link, StoredLink, UsernameLink};
use super::Inner;
use crate::api::ApiErrorOrNet;
use crate::crypto::{self, b64, unb64};
use crate::error::{CoreError, ErrorCode, Result};
use crate::util::now_ms;

/// account id -> the alias we found the account by (and have not been answered yet).
const KV_FOUND_VIA: &str = "found_via";
/// Every alias this device has seen as ours (removed ones stay: people may still hold them).
const KV_OWN_ALIASES: &str = "own_aliases";
/// alias -> the key of its link.
const KV_ALIAS_LINKS: &str = "alias_links";
/// A claim of an alias we do not know makes us ask the server at most this often.
const REFRESH_EVERY_MS: i64 = 60_000;

/// One alias of the account.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Alias {
    pub alias: String,
    pub created_at: i64,
    #[serde(default, skip_serializing)]
    link_handle: Option<String>,
}

/// The account's aliases and how many it may have (None: any number).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AliasList {
    pub aliases: Vec<Alias>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Deserialize)]
struct HandleDto {
    handle: String,
}

/// A name in the form the server stores (and None for what cannot be a username).
pub(crate) fn normalize_alias(input: &str) -> Option<String> {
    let t = input.trim();
    let u = t.strip_prefix('@').unwrap_or(t).trim();
    if !u.is_ascii() {
        return None;
    }
    let u = u.to_ascii_lowercase();
    let b = u.as_bytes();
    let ok = (3..=32).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'.')
        && !u.contains("..");
    ok.then_some(u)
}

fn alias_error(e: ApiErrorOrNet) -> CoreError {
    match e {
        ApiErrorOrNet::Api(a) if a.body.get("reason").and_then(|v| v.as_str()) == Some("alias_limit") => {
            CoreError::new(ErrorCode::AliasLimit, a.message)
        }
        ApiErrorOrNet::Api(a) if a.status == 409 => CoreError::new(ErrorCode::Conflict, "this username is taken"),
        ApiErrorOrNet::Api(a) if a.status == 400 => CoreError::invalid(a.message),
        e => e.into(),
    }
}

impl Inner {
    /// The account's aliases, from the server.
    pub async fn list_aliases(&self) -> Result<AliasList> {
        let list: AliasList = self.session()?.api.get("/v1/account/aliases").await?;
        self.remember_own_aliases(&list)?;
        Ok(list)
    }

    /// Adds an alias (same rules as a username) and returns the new list.
    pub async fn add_alias(&self, alias: &str) -> Result<AliasList> {
        let alias = normalize_alias(alias)
            .ok_or_else(|| CoreError::invalid("an alias must be 3-32 characters: letters, digits, _ or ., starting with a letter"))?;
        let api = self.session()?.api.clone();
        let _: serde_json::Value = api
            .send_json(reqwest::Method::POST, "/v1/account/aliases", Some(&json!({ "alias": alias })))
            .await
            .map_err(alias_error)?;
        self.list_aliases().await
    }

    /// Removes an alias (the server keeps the name reserved for this account for a while) and
    /// returns the new list.
    pub async fn remove_alias(&self, alias: &str) -> Result<AliasList> {
        let alias = normalize_alias(alias).ok_or_else(|| CoreError::not_found("unknown alias"))?;
        self.session()?.api.delete::<()>(&format!("/v1/account/aliases/{alias}"), None).await?;
        let mut links: BTreeMap<String, StoredLink> = self.db.borrow().kv_get_json(KV_ALIAS_LINKS)?.unwrap_or_default();
        if links.remove(&alias).is_some() {
            self.db.borrow().kv_set_json(KV_ALIAS_LINKS, &links)?;
        }
        self.list_aliases().await
    }

    /// The shareable link of one alias (engine/username_link.rs: same format, so every app
    /// that opens username links opens it), created when there is none this device can
    /// rebuild. Whoever opens it reaches the account through the alias.
    pub async fn alias_link(&self, alias: &str) -> Result<UsernameLink> {
        let alias = normalize_alias(alias).ok_or_else(|| CoreError::not_found("unknown alias"))?;
        let s = self.session()?;
        let list = self.list_aliases().await?;
        let entry = list.aliases.iter().find(|a| a.alias == alias).ok_or_else(|| CoreError::not_found("unknown alias"))?;
        let mut links: BTreeMap<String, StoredLink> = self.db.borrow().kv_get_json(KV_ALIAS_LINKS)?.unwrap_or_default();
        if let Some(st) = links.get(&alias).filter(|st| entry.link_handle.as_deref() == Some(st.handle.as_str())) {
            let key = crypto::key32(&unb64(&st.key)?)?;
            return Ok(UsernameLink { link: format_link(&s.account.server_url, &key, &st.handle)?, username: alias });
        }
        let key = crypto::random_bytes::<32>();
        let blob = encrypt_username(&key, &alias)?;
        let h: HandleDto = s
            .api
            .put(&format!("/v1/account/aliases/{alias}/link"), &json!({ "encrypted_username": b64(&blob) }))
            .await?;
        links.insert(alias.clone(), StoredLink { handle: h.handle.clone(), key: b64(key), username: alias.clone() });
        self.db.borrow().kv_set_json(KV_ALIAS_LINKS, &links)?;
        Ok(UsernameLink { link: format_link(&s.account.server_url, &key, &h.handle)?, username: alias })
    }

    fn remember_own_aliases(&self, list: &AliasList) -> Result<()> {
        let mut seen: Vec<String> = self.db.borrow().kv_get_json(KV_OWN_ALIASES)?.unwrap_or_default();
        let before = seen.len();
        for a in &list.aliases {
            if !seen.contains(&a.alias) {
                seen.push(a.alias.clone());
            }
        }
        if seen.len() != before {
            self.db.borrow().kv_set_json(KV_OWN_ALIASES, &seen)?;
        }
        Ok(())
    }

    fn is_own_alias(&self, alias: &str) -> bool {
        let seen: Vec<String> = self.db.borrow().kv_get_json(KV_OWN_ALIASES).ok().flatten().unwrap_or_default();
        seen.iter().any(|a| a == alias)
    }

    // --- the side that looks up -----------------------------------------------------------

    /// A directory lookup of `account_id` just answered: through `alias`, or (None) some
    /// other way, which makes an alias remembered earlier stale.
    pub(super) fn note_found_via(&self, account_id: &str, alias: Option<&str>) -> Result<()> {
        let mut map: BTreeMap<String, String> = self.db.borrow().kv_get_json(KV_FOUND_VIA)?.unwrap_or_default();
        let changed = match alias.and_then(normalize_alias) {
            Some(a) => map.insert(account_id.to_string(), a.clone()).as_deref() != Some(a.as_str()),
            None => map.remove(account_id).is_some(),
        };
        if changed {
            self.db.borrow().kv_set_json(KV_FOUND_VIA, &map)?;
        }
        Ok(())
    }

    /// The alias our messages to `account_id` still announce.
    pub(super) fn found_via(&self, account_id: &str) -> Option<String> {
        let map: BTreeMap<String, String> = self.db.borrow().kv_get_json(KV_FOUND_VIA).ok().flatten()?;
        map.get(account_id).cloned()
    }

    // --- the side that is found -----------------------------------------------------------

    /// A direct message from `sender` arrived (they answered: nothing left to announce to
    /// them), maybe saying which alias of ours led them here.
    pub(super) async fn on_direct_message_from(self: &Rc<Self>, sender: &str, claimed: Option<&str>) {
        if let Err(e) = self.note_found_via(sender, None) {
            log::warn!("cannot update the alias hints: {e}");
        }
        let Some(alias) = claimed.and_then(normalize_alias) else { return };
        if !self.is_own_alias(&alias) {
            // Maybe added on another device since: ask, but not for every message of someone
            // who makes names up.
            let now = now_ms();
            if now - self.aliases_refreshed_at.get() < REFRESH_EVERY_MS {
                return;
            }
            self.aliases_refreshed_at.set(now);
            if self.list_aliases().await.is_err() || !self.is_own_alias(&alias) {
                log::warn!("{sender} names an alias that is not ours; ignored");
                return;
            }
        }
        let changed = self.db.borrow().conn.execute(
            "UPDATE contacts SET via_alias = ?2 WHERE account_id = ?1 AND via_alias IS NOT ?2",
            params![sender, alias],
        );
        if matches!(changed, Ok(n) if n > 0) {
            self.vault_put_contact(sender);
            self.emit_contact(sender);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_alias;

    #[test]
    fn aliases_are_usernames() {
        assert_eq!(normalize_alias(" @My_App "), Some("my_app".into()));
        for bad in ["ab", "1app", "a..b", "p\u{0430}ypal", "has space", "x".repeat(33).as_str()] {
            assert_eq!(normalize_alias(bad), None, "{bad}");
        }
    }
}
