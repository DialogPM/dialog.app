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
//!
//! An alias may have a display name ("Ana from MyApp support"), public like the alias: the
//! directory hands it to whoever looks the alias up. The side that looks up keeps both on the
//! contact (`contacts.found_alias`, `found_alias_name`), and from then on the person is
//! named by them here (engine/contacts.rs `contact_model`: after a name the user gave, before
//! the profile name). Looking the account up some other way later does not undo that; looking
//! it up through another alias replaces it. The side that is found shows its own name for the
//! alias next to the label (`Contact::via_alias_name`, from `kv own_alias_names`).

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
/// The accounts of `found_via` that were told at least once. Only then is a message from them
/// an answer: one that arrives between our lookup and our first message must not make us
/// forget what to say (a conversation that already existed).
const KV_FOUND_VIA_SENT: &str = "found_via_sent";
/// The display names of our aliases, alias -> name (as this device last saw them).
const KV_OWN_ALIAS_NAMES: &str = "own_alias_names";
/// Longest display name of an alias, in characters (the server's limit).
const ALIAS_NAME_MAX: usize = 64;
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
    /// The display name shown to whoever finds the account through this alias.
    #[serde(default)]
    pub name: Option<String>,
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

/// A display name as the server stores it (server-rs api/username.rs `clean_alias_name`): no
/// control or invisible formatting characters, white space runs as one space, trimmed, at
/// most 64 characters. None: no name. Applied to what we send and, because a name comes from
/// the other side through a server, to what we are given.
pub(crate) fn clean_alias_name(input: &str) -> Option<String> {
    let visible: String = input
        .chars()
        .filter(|c| !c.is_control() || c.is_whitespace())
        .filter(|c| !matches!(*c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'))
        .collect();
    let name: String = visible.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(ALIAS_NAME_MAX).collect();
    let name = name.trim_end().to_string();
    (!name.is_empty()).then_some(name)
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

    /// Adds an alias (same rules as a username), with an optional display name, and returns
    /// the new list.
    pub async fn add_alias(&self, alias: &str, name: Option<&str>) -> Result<AliasList> {
        let alias = normalize_alias(alias)
            .ok_or_else(|| CoreError::invalid("an alias must be 3-32 characters: letters, digits, _ or ., starting with a letter"))?;
        let api = self.session()?.api.clone();
        let _: serde_json::Value = api
            .send_json(reqwest::Method::POST, "/v1/account/aliases", Some(&json!({ "alias": alias, "name": name.and_then(clean_alias_name) })))
            .await
            .map_err(alias_error)?;
        self.list_aliases().await
    }

    /// Sets, changes or (None / empty) removes the display name of an alias and returns the
    /// new list. The name is public like the alias.
    pub async fn set_alias_name(&self, alias: &str, name: Option<&str>) -> Result<AliasList> {
        let alias = normalize_alias(alias).ok_or_else(|| CoreError::not_found("unknown alias"))?;
        let _: serde_json::Value =
            self.session()?.api.put(&format!("/v1/account/aliases/{alias}"), &json!({ "name": name.and_then(clean_alias_name) })).await?;
        let list = self.list_aliases().await?;
        // The labels "found you through ..." show the name: have the open screens redraw them.
        let ids: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT account_id FROM contacts WHERE via_alias = ?1")?;
            let rows = st.query_map([&alias], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        for id in ids {
            self.emit_contact(&id);
        }
        Ok(list)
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
        // Names: those of the aliases listed are as listed; a removed alias keeps the name it
        // had (people who found us through it are still labelled with it).
        let old: BTreeMap<String, String> = self.db.borrow().kv_get_json(KV_OWN_ALIAS_NAMES)?.unwrap_or_default();
        let mut names = old.clone();
        for a in &list.aliases {
            match a.name.as_deref().and_then(clean_alias_name) {
                Some(n) => names.insert(a.alias.clone(), n),
                None => names.remove(&a.alias),
            };
        }
        if names != old {
            self.db.borrow().kv_set_json(KV_OWN_ALIAS_NAMES, &names)?;
        }
        Ok(())
    }

    /// The display name we gave one of our aliases, as this device last saw it.
    pub(super) fn own_alias_name(&self, alias: &str) -> Option<String> {
        let names: BTreeMap<String, String> = self.db.borrow().kv_get_json(KV_OWN_ALIAS_NAMES).ok().flatten()?;
        names.get(alias).cloned()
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
            // Whatever there is to say now has not been said.
            self.set_found_via_sent(account_id, false)?;
        }
        Ok(())
    }

    fn set_found_via_sent(&self, account_id: &str, sent: bool) -> Result<()> {
        let mut told: Vec<String> = self.db.borrow().kv_get_json(KV_FOUND_VIA_SENT)?.unwrap_or_default();
        let was = told.iter().any(|a| a == account_id);
        if was == sent {
            return Ok(());
        }
        if sent {
            told.push(account_id.to_string());
        } else {
            told.retain(|a| a != account_id);
        }
        self.db.borrow().kv_set_json(KV_FOUND_VIA_SENT, &told)
    }

    /// The alias our messages to `account_id` still announce.
    pub(super) fn found_via(&self, account_id: &str) -> Option<String> {
        let map: BTreeMap<String, String> = self.db.borrow().kv_get_json(KV_FOUND_VIA).ok().flatten()?;
        map.get(account_id).cloned()
    }

    /// The alias a message being sent to `account_id` announces; from now on a message from
    /// them counts as their answer.
    pub(super) fn announce_found_via(&self, account_id: &str) -> Option<String> {
        let alias = self.found_via(account_id)?;
        if let Err(e) = self.set_found_via_sent(account_id, true) {
            log::warn!("cannot update the alias hints: {e}");
        }
        Some(alias)
    }

    /// We found `account_id` through `alias`, which its owner named `name`: that is how the
    /// person is called here from now on (see the module comment). The row is created when
    /// the account is new to this device, as ensure_contact would (`updated_at` 0: not a
    /// change of the user's, the vault record of our other devices wins over it).
    pub(super) fn remember_found_alias(&self, account_id: &str, number: &str, alias: &str, name: Option<&str>) -> Result<()> {
        let Some(alias) = normalize_alias(alias) else { return Ok(()) };
        let name = name.and_then(clean_alias_name);
        let existed: bool = self.db.borrow().conn.query_row("SELECT COUNT(*) FROM contacts WHERE account_id = ?1", [account_id], |r| r.get::<_, i64>(0))? > 0;
        let changed = self.db.borrow().conn.execute(
            "INSERT INTO contacts (account_id, number, found_alias, found_alias_name, updated_at) VALUES (?1, ?2, ?3, ?4, 0)
             ON CONFLICT(account_id) DO UPDATE SET found_alias = excluded.found_alias, found_alias_name = excluded.found_alias_name,
                number = CASE WHEN contacts.number = '' THEN excluded.number ELSE contacts.number END
             WHERE contacts.found_alias IS NOT excluded.found_alias OR contacts.found_alias_name IS NOT excluded.found_alias_name OR contacts.number = ''",
            params![account_id, number, alias, name],
        )?;
        // Someone only looked up is not worth a vault record or an event; someone we already
        // know is renamed on every screen and on our other devices.
        if changed > 0 && existed {
            self.vault_put_contact(account_id);
            self.emit_contact(account_id);
        }
        Ok(())
    }

    // --- the side that is found -----------------------------------------------------------

    /// A direct message from `sender` arrived (they answered: nothing left to announce to
    /// them), maybe saying which alias of ours led them here.
    pub(super) async fn on_direct_message_from(self: &Rc<Self>, sender: &str, claimed: Option<&str>) {
        // An answer only if we told them: see KV_FOUND_VIA_SENT.
        let told: Vec<String> = self.db.borrow().kv_get_json(KV_FOUND_VIA_SENT).ok().flatten().unwrap_or_default();
        if told.iter().any(|a| a == sender) {
            if let Err(e) = self.note_found_via(sender, None) {
                log::warn!("cannot update the alias hints: {e}");
            }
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
            // The name of the alias may have been set on another device since we last looked:
            // a new label is rare enough to ask (not more often than the check above).
            let now = now_ms();
            if now - self.aliases_refreshed_at.get() >= REFRESH_EVERY_MS {
                self.aliases_refreshed_at.set(now);
                let _ = self.list_aliases().await;
            }
            self.vault_put_contact(sender);
            self.emit_contact(sender);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{clean_alias_name, normalize_alias};

    #[test]
    fn alias_names_are_cleaned() {
        assert_eq!(clean_alias_name("  Ana \t Pop\n"), Some("Ana Pop".into()));
        assert_eq!(clean_alias_name("Sup\u{202E}port\u{200B}"), Some("Support".into()));
        assert_eq!(clean_alias_name(" \u{200B} "), None);
        assert_eq!(clean_alias_name(&"x".repeat(200)).unwrap().len(), 64);
    }

    #[test]
    fn aliases_are_usernames() {
        assert_eq!(normalize_alias(" @My_App "), Some("my_app".into()));
        for bad in ["ab", "1app", "a..b", "p\u{0430}ypal", "has space", "x".repeat(33).as_str()] {
            assert_eq!(normalize_alias(bad), None, "{bad}");
        }
    }
}
