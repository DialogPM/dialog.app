//! Public stories: those of the accounts the operator marked, for every user of the server
//! (docs/API.md, section "Public stories").
//!
//! * Unlike the others (engine/stories.rs) a public story is one text on the server, not sealed
//!   for anyone: whoever has an account reads it, and the key of its photo is in it.
//! * It is signed by the author's identity key. A story is stored here only once that signature
//!   verified against the key this device trusts for the author: the one it pinned, or the one of
//!   the directory entry, in both cases found in the key transparency log when the server has
//!   one. The server can hold a story back, but not write one.
//! * The body carries the author's profile name and picture, since the people who see it do not
//!   hold the author's profile key. They are used only for an author whose key we lack.
//! * The list is read again on connecting, when the server says it changed and with the server's
//!   info. A story that is no longer in it was deleted: it goes from here too. We say which list
//!   we have, and the server answers that it is still that one instead of sending it again.
//! * A view is counted by the server once per account and reported only with read receipts on;
//!   the author sees the number. There are no likes. A reply is an ordinary private message.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use rand::Rng;
use rusqlite::params;
use serde::Deserialize;
use serde_json::json;

use super::send::Job;
use super::stories::{check_post, media_kind, StoryRow, MAX_ACTIVE_STORIES};
use super::Inner;
use crate::content::{AvatarRef, PublicStory, StoryPost};
use crate::crypto::{b64, unb64};
use crate::error::{CoreError, ErrorCode, Result};
use crate::sanitize::clean_display_text;
use crate::util::now_ms;

/// The longest a public story lasts, whatever its body says.
pub const MAX_PUBLIC_STORY_MS: i64 = 7 * 86_400_000;
/// What an author is offered (seconds), as far as the server allows it.
const DURATIONS: [i64; 4] = [86_400, 2 * 86_400, 3 * 86_400, 7 * 86_400];
/// In front of the body in what is signed.
const SIGNATURE_CONTEXT: &str = "dialog-public-story-v1\n";
/// Stories read of one answer, and bytes of one body.
const MAX_LISTED: usize = 500;
const MAX_BODY: usize = 32 * 1024;
/// How long after the server says that the list changed it is read, at most: every app hears it at
/// the same moment.
const READ_SPREAD: Duration = if cfg!(feature = "insecure-test-hooks") { Duration::from_secs(1) } else { Duration::from_secs(30) };
/// How long after a story the server is told of it, so that the report does not say which of the
/// envelopes of that moment were the story.
const REPORT_DELAY_MS: std::ops::Range<i64> = if cfg!(feature = "insecure-test-hooks") { 1000..2000 } else { 5 * 60_000..60 * 60_000 };
/// (version, public stories here when it was read), once all of the list was stored.
const LIST_KEY: &str = "public_stories_list";

#[derive(Deserialize)]
struct ListResp {
    /// The list is the one we said we have: nothing else is in the answer.
    #[serde(default)]
    unchanged: bool,
    /// None: a server that always sends the whole list.
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    stories: Vec<ListedStory>,
    #[serde(default)]
    can_post: bool,
    #[serde(default)]
    max_ttl_seconds: i64,
}

#[derive(Deserialize)]
struct ListedStory {
    id: String,
    account_id: String,
    body: String,
    signature: String,
    /// Our own only.
    #[serde(default)]
    views: Option<i64>,
}

#[derive(Deserialize)]
struct PostedResp {
    created_at: i64,
    expires_at: i64,
}

fn signed_bytes(body: &str) -> Vec<u8> {
    [SIGNATURE_CONTEXT.as_bytes(), body.as_bytes()].concat()
}

fn verifies(identity_key: &[u8], body: &str, signature: &str) -> bool {
    let Ok(signature) = unb64(signature) else { return false };
    libsignal_protocol::IdentityKey::decode(identity_key).is_ok_and(|k| k.public_key().verify_signature(&signed_bytes(body), &signature))
}

/// A listed story as it may be stored: said by its own author, about itself, and not over. The
/// signature is checked apart.
fn check_listed(l: &ListedStory, now: i64) -> Option<(PublicStory, StoryPost)> {
    if l.body.len() > MAX_BODY {
        return None;
    }
    let mut p: PublicStory = serde_json::from_str(&l.body).ok()?;
    let lifetime = p.ttl_seconds.checked_mul(1000).filter(|ms| (1..=MAX_PUBLIC_STORY_MS).contains(ms))?;
    if p.author != l.account_id || p.id != l.id || !crate::util::is_id(&p.author) {
        return None;
    }
    let post = StoryPost {
        id: p.id.clone(),
        kind: p.kind.clone(),
        text: p.text.take(),
        background: p.background.take(),
        link: p.link.take(),
        photo: p.photo.take(),
        created_at: p.created_at,
        audience: None,
    };
    let post = check_post(post, now, now, lifetime)?;
    Some((p, post))
}

impl Inner {
    /// Whether we may post public stories, and for how long at most (seconds): what the server
    /// said with the last list.
    pub(super) fn public_story_rights(&self) -> (bool, i64) {
        self.db.borrow().kv_get_json::<(bool, i64)>("public_story_rights").ok().flatten().unwrap_or((false, 0))
    }

    /// The durations to offer (seconds), shortest first; none when we may not post.
    pub(super) fn public_story_durations(&self) -> Vec<i64> {
        let (can_post, max) = self.public_story_rights();
        DURATIONS.into_iter().filter(|d| can_post && *d <= max).collect()
    }

    /// The lifetime (ms) of a public story about to be posted.
    pub(super) fn public_story_lifetime(&self, duration_seconds: Option<i64>) -> Result<i64> {
        let (can_post, max) = self.public_story_rights();
        if !can_post {
            return Err(CoreError::new(ErrorCode::Forbidden, "this account does not post public stories"));
        }
        let seconds = duration_seconds.unwrap_or(DURATIONS[0].min(max));
        if !(3600..=max.min(MAX_PUBLIC_STORY_MS / 1000)).contains(&seconds) {
            return Err(CoreError::invalid(format!("a public story lasts between an hour and {} hours", max / 3600)));
        }
        Ok(seconds * 1000)
    }

    /// What `/v1/info` says: whether the server has public stories, and whether it wants to know
    /// that a story was posted.
    pub(super) fn note_story_features(&self, public: bool, reports: bool) -> Result<()> {
        let db = self.db.borrow();
        db.kv_set_json("public_stories", &public)?;
        db.kv_set_json("story_reports", &reports)
    }

    fn story_feature(&self, key: &str) -> bool {
        self.db.borrow().kv_get_json::<bool>(key).ok().flatten().unwrap_or(false)
    }

    /// Reads the list in the background, on a server that has one.
    pub(super) fn spawn_public_stories_refresh(self: &Rc<Self>) {
        if !self.story_feature("public_stories") {
            return;
        }
        let me = self.clone();
        crate::platform::rt::spawn_local(async move {
            match me.refresh_public_stories().await {
                Ok(new) => new.iter().for_each(|id| me.spawn_story_photo(id)),
                Err(e) => log::info!("public stories: {e}"),
            }
        });
    }

    /// The server says that the list changed: it is read in a while, once for all that is said
    /// until then.
    pub(super) fn public_stories_announced(self: &Rc<Self>) {
        if !self.story_feature("public_stories") || self.public_stories_due.replace(true) {
            return;
        }
        let me = self.clone();
        crate::platform::rt::spawn_local(async move {
            let wait = rand::rng().random_range(0..READ_SPREAD.as_millis() as u64);
            crate::platform::rt::sleep(Duration::from_millis(wait)).await;
            // From here on another change is not in what we read.
            me.public_stories_due.set(false);
            me.spawn_public_stories_refresh();
        });
    }

    /// Makes the public stories here those of the server's list. Returns the new ones whose photo
    /// is to be fetched.
    pub(super) async fn refresh_public_stories(&self) -> Result<Vec<String>> {
        // One at a time, so that an older answer is never applied after a newer one.
        let _one = self.public_stories_lock.lock().await;
        // Ours that is posted while the list is on its way is not in it, and stays.
        let before = self.public_story_ids()?;
        let known: Option<(String, usize)> = self.db.borrow().kv_get_json::<Option<_>>(LIST_KEY)?.flatten();
        // Only while all of it is here still.
        let path = match known.filter(|(_, n)| *n == before.len()) {
            Some((v, _)) => format!("/v1/stories/public?version={}", url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()),
            None => "/v1/stories/public".into(),
        };
        let list: ListResp = self.session()?.api.get(&path).await?;
        if list.unchanged {
            return Ok(vec![]);
        }
        let me = self.me()?;
        let rights = (list.can_post, list.max_ttl_seconds);
        let mut changed = rights != self.public_story_rights();
        if changed {
            self.db.borrow().kv_set_json("public_story_rights", &rights)?;
        }
        let listed: HashSet<(&str, &str)> = list.stories.iter().map(|s| (s.account_id.as_str(), s.id.as_str())).collect();
        for (id, author, wire_id) in &before {
            if !listed.contains(&(author.as_str(), wire_id.as_str())) {
                changed |= self.remove_story(id)?;
            }
        }
        let mut photos = Vec::new();
        for l in list.stories.iter().take(MAX_LISTED) {
            if l.account_id != me && self.is_blocked(&l.account_id) {
                continue;
            }
            match self.store_public_story(l, l.account_id == me).await {
                Ok((new, photo)) => {
                    changed |= new;
                    photos.extend(photo);
                }
                // Tried again with the next list.
                Err(e) => log::warn!("public story {} of {}: {e}", l.id, l.account_id),
            }
        }
        let mut here = 0;
        for l in &list.stories {
            here += usize::from(self.story_by(&l.account_id, &l.id)?.is_some_and(|r| r.public));
        }
        // What was left out (a blocked author's, one that could not be checked now) is asked for
        // again.
        let whole = list.version.filter(|_| here == list.stories.len()).map(|v| (v, here));
        self.db.borrow().kv_set_json(LIST_KEY, &whole)?;
        if changed {
            self.stories_changed();
        }
        Ok(photos)
    }

    /// The public stories the server has, as far as we know (not ours on its way there): the id
    /// here, the author and the author's id.
    fn public_story_ids(&self) -> Result<Vec<(String, String, String)>> {
        let db = self.db.borrow();
        let mut st = db.conn.prepare("SELECT id, author, wire_id FROM stories WHERE public = 1 AND (outgoing = 0 OR state = 'sent')")?;
        let ids = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    /// Whether something changed, and the story whose photo is to be fetched.
    async fn store_public_story(&self, l: &ListedStory, own: bool) -> Result<(bool, Option<String>)> {
        let same = self.story_by(&l.account_id, &l.id)?;
        if let Some(row) = same.as_ref().filter(|r| r.public) {
            let views = l.views.filter(|v| own && *v != row.public_views);
            if let Some(v) = views {
                self.db.borrow().conn.execute("UPDATE stories SET public_views = ?2 WHERE id = ?1", params![row.id, v])?;
            }
            return Ok((views.is_some(), None));
        }
        let Some((said, p)) = check_listed(l, now_ms()) else {
            log::info!("ignoring public story {}: over or malformed", l.id);
            return Ok((false, None));
        };
        if self.story_deleted_before(&l.account_id, &p.id)? || self.active_stories(&l.account_id, true)? >= MAX_ACTIVE_STORIES {
            return Ok((false, None));
        }
        if !self.signed_by_author(l).await? {
            log::warn!("dropping public story {}: the signature of {} does not verify", l.id, l.account_id);
            return Ok((false, None));
        }
        if !own {
            self.note_public_author(&l.account_id, &said).await?;
        }
        let photo = p.photo.as_ref().map(|a| self.stored_from_pointer(&format!("story-{}", p.id), 0, a));
        if photo.as_ref().is_some_and(|a| a.kind != media_kind(&p.kind)) {
            return Ok((false, None));
        }
        let fetch = photo.as_ref().is_some_and(|a| self.auto_download_allowed(&a.kind, a.size));
        // The same author's story for contacts that has this id gives way to the signed one.
        if let Some(r) = same {
            self.remove_story(&r.id)?;
        }
        let id = self.insert_story(&StoryRow {
            expires_at: p.created_at + said.ttl_seconds * 1000,
            id: p.id.clone(),
            wire_id: p.id,
            author: l.account_id.clone(),
            outgoing: own,
            kind: p.kind,
            text: p.text,
            background: p.background,
            link: p.link,
            photo_state: photo.as_ref().map(|_| "pending".into()),
            photo,
            photo_file: None,
            created_at: p.created_at,
            seen: own,
            liked: false,
            state: own.then(|| "sent".into()),
            audience: None,
            public: true,
            public_views: l.views.filter(|_| own).unwrap_or(0),
        })?;
        Ok((id.is_some(), id.filter(|_| fetch)))
    }

    /// Whether the author signed the story, by the key we trust for them. An error: it could not
    /// be found out now.
    async fn signed_by_author(&self, l: &ListedStory) -> Result<bool> {
        let key = match self.badge_identity(&l.account_id) {
            Some(k) => k,
            None => {
                let entry: crate::api::DirectoryEntryDto = self.session()?.api.get(&format!("/v1/directory/account/{}", l.account_id)).await?;
                if entry.account_id != l.account_id {
                    return Ok(false);
                }
                unb64(&entry.identity_key)?
            }
        };
        if !verifies(&key, &l.body, &l.signature) {
            return Ok(false);
        }
        match self.kt_require(&l.account_id, &key).await {
            Ok(()) => Ok(true),
            Err(e) if e.is_network() => Err(e),
            Err(e) => {
                log::warn!("the key of {} is not the one in the log: {e}", l.account_id);
                Ok(false)
            }
        }
    }

    /// The author's name and picture as the story gives them, unless we hold their profile key:
    /// their profile says it then.
    async fn note_public_author(&self, account_id: &str, said: &PublicStory) -> Result<()> {
        self.ensure_contact(account_id).await?;
        let (key, name, avatar_id): (bool, Option<String>, Option<String>) = self.db.borrow().conn.query_row(
            "SELECT profile_key IS NOT NULL, profile_name, avatar_id FROM contacts WHERE account_id = ?1",
            [account_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if key {
            return Ok(());
        }
        let said_name = Some(clean_display_text(&said.name, 64)).filter(|n| !n.is_empty());
        let said_avatar = said.avatar.as_ref().map(|a| a.cdn_id.clone());
        if said_name == name && said_avatar == avatar_id {
            return Ok(());
        }
        let picture = match &said.avatar {
            Some(a) if said_avatar != avatar_id => match self.download_avatar(a, account_id).await {
                Ok(path) => Some((said_avatar, Some(path))),
                // The story is shown without it; the next one tries again.
                Err(e) => {
                    log::info!("picture of {account_id}: {e}");
                    None
                }
            },
            Some(_) => None,
            None => Some((None, None)),
        };
        {
            let db = self.db.borrow();
            db.conn.execute("UPDATE contacts SET profile_name = ?2 WHERE account_id = ?1 AND profile_key IS NULL", params![account_id, said_name])?;
            if let Some((id, path)) = picture {
                db.conn.execute("UPDATE contacts SET avatar_id = ?2, avatar_path = ?3 WHERE account_id = ?1 AND profile_key IS NULL", params![account_id, id, path])?;
            }
        }
        self.emit_contact(account_id);
        Ok(())
    }

    /// `Job::StoryPost` for a public story: signs it and hands it to the server. Its time starts
    /// now, however long it waited.
    pub(super) async fn publish_public_story(&self, row: StoryRow) -> Result<()> {
        let s = self.session()?;
        let id = row.id.clone();
        let ttl_seconds = (row.expires_at - row.created_at) / 1000;
        let profile = self.get_profile()?;
        let avatar: Option<AvatarRef> = self.db.borrow().kv_get_json("profile_avatar")?;
        let body = serde_json::to_string(&PublicStory {
            id: row.wire_id.clone(),
            author: self.me()?,
            kind: row.kind.clone(),
            photo: row.photo.as_ref().and_then(super::stories::photo_pointer),
            text: row.text,
            background: row.background,
            link: row.link,
            created_at: now_ms(),
            ttl_seconds,
            name: profile.name,
            avatar,
        })?;
        let signature = s.keys.identity.private_key().calculate_signature(&signed_bytes(&body), &mut rand::rng())?;
        let posted: PostedResp = s.api.post("/v1/stories/public", &json!({ "body": body, "signature": b64(signature) })).await?;
        self.db.borrow().conn.execute(
            "UPDATE stories SET state = 'sent', created_at = ?2, expires_at = ?3 WHERE id = ?1",
            params![id, posted.created_at, posted.expires_at],
        )?;
        self.expiry_notify.notify_one();
        self.stories_changed();
        Ok(())
    }

    /// `Job::StoryPublicDelete`.
    pub(super) async fn delete_public_story(&self, id: &str) -> Result<()> {
        self.session()?.api.delete::<()>(&format!("/v1/stories/public/{id}"), None).await
    }

    /// `Job::StoryPublicViewed`. Not a word when the story ended meanwhile.
    pub(super) async fn report_public_view(&self, id: &str) -> Result<()> {
        let r: Result<serde_json::Value> = self.session()?.api.post(&format!("/v1/stories/public/{id}/view"), &json!({})).await;
        match r {
            Err(e) if e.code == ErrorCode::NotFound => Ok(()),
            r => r.map(|_| ()),
        }
    }

    pub(super) fn enqueue_public_delete(&self, id: &str) -> Result<()> {
        self.enqueue(&Job::StoryPublicDelete { story_id: id.to_string() })
    }

    /// Has the server told, some time later, that this account posted an ordinary story, on one
    /// that asks. In temporary mode a report still waiting when the app closes is lost.
    pub(super) fn enqueue_story_report(&self, kind: &str) -> Result<()> {
        if !self.story_feature("story_reports") {
            return Ok(());
        }
        self.enqueue_at(&Job::StoryReport { kind: kind.into() }, now_ms() + rand::rng().random_range(REPORT_DELAY_MS))
    }

    /// `Job::StoryReport`: the kind and nothing else. Not on a server that does not ask any more.
    pub(super) async fn report_story_posted(&self, kind: &str) -> Result<()> {
        if !self.story_feature("story_reports") {
            return Ok(());
        }
        let _: serde_json::Value = self.session()?.api.post("/v1/stories/posted", &json!({ "kind": kind })).await?;
        Ok(())
    }
}

#[cfg(feature = "insecure-test-hooks")]
impl Inner {
    /// TEST ONLY: an app that believes it may post public stories, whatever the server said.
    pub fn insecure_allow_public_stories(&self) -> Result<()> {
        self.db.borrow().kv_set_json("public_story_rights", &(true, MAX_PUBLIC_STORY_MS / 1000))
    }

    /// TEST ONLY: reports a view again, as a modified app would.
    pub async fn insecure_view_public_story(&self, id: &str) -> Result<()> {
        self.report_public_view(id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::backup::test_support::{core, sign_in, uuid, ME};
    use crate::model::StoryPostRequest;
    use libsignal_protocol::IdentityKeyPair;

    fn listed(key: &IdentityKeyPair, author: &str, change: serde_json::Value) -> ListedStory {
        let mut v = json!({ "id": uuid(9), "author": author, "kind": "text", "text": "to everyone", "created_at": now_ms() - 5000, "ttl_seconds": 172_800, "name": "Ana" });
        v.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        let body = v.to_string();
        let signature = b64(key.private_key().calculate_signature(&signed_bytes(&body), &mut rand::rng()).unwrap());
        ListedStory { id: v["id"].as_str().unwrap().into(), account_id: author.into(), body, signature, views: None }
    }

    #[test]
    fn what_is_listed_is_checked() {
        let key = IdentityKeyPair::generate(&mut rand::rng());
        let ana = uuid(1);
        let ok = |change| check_listed(&listed(&key, &ana, change), now_ms());
        let (said, p) = ok(json!({ "link": "https://example.org" })).unwrap();
        assert_eq!((said.name.as_str(), said.ttl_seconds, p.link.as_deref()), ("Ana", 172_800, Some("https://example.org/")));
        for bad in [
            json!({ "author": uuid(2) }),
            json!({ "ttl_seconds": MAX_PUBLIC_STORY_MS / 1000 + 1 }),
            json!({ "ttl_seconds": 0 }),
            json!({ "ttl_seconds": i64::MAX }),
            json!({ "created_at": now_ms() - 172_800_001 }),
            json!({ "text": " " }),
            json!({ "kind": "video" }),
            json!({ "text": "x".repeat(MAX_BODY) }),
        ] {
            assert!(check_listed(&listed(&key, &uuid(1), bad.clone()), now_ms()).is_none(), "{bad}");
        }
        // Listed for someone else, or under another id, than its author signed.
        let l = listed(&key, &ana, json!({}));
        assert!(check_listed(&ListedStory { account_id: uuid(2), ..listed(&key, &ana, json!({})) }, now_ms()).is_none());
        assert!(check_listed(&ListedStory { id: uuid(8), ..listed(&key, &ana, json!({})) }, now_ms()).is_none());
        // More than two days old is not over here: it lasts as long as it says.
        assert!(ok(json!({ "created_at": now_ms() - 100_000_000 })).is_some());

        let ours = key.identity_key().serialize();
        assert!(verifies(&ours, &l.body, &l.signature));
        assert!(!verifies(&ours, &l.body.replace("everyone", "nobody"), &l.signature));
        assert!(!verifies(&ours, &l.body, "") && !verifies(&ours, &l.body, "?") && !verifies(b"x", &l.body, &l.signature));
        let other = IdentityKeyPair::generate(&mut rand::rng());
        assert!(!verifies(&other.identity_key().serialize(), &l.body, &l.signature));
    }

    fn pin(i: &Inner, account: &str, key: &IdentityKeyPair) -> Result<()> {
        let db = i.db.borrow();
        db.conn.execute("INSERT INTO contacts (account_id, number, updated_at) VALUES (?1, '1234567890123456', 0)", [account])?;
        db.conn.execute("INSERT INTO identities (account_id, identity_key, first_seen) VALUES (?1, ?2, 0)", params![account, key.identity_key().serialize().to_vec()])?;
        // The log vouches for the key (no server here to ask).
        db.kv_set_json(
            &format!("kt_contact:{account}"),
            &json!({ "status": "verified", "identity_key": b64(key.identity_key().serialize()), "index": 1, "tree_size": 1, "checked_at": 1 }),
        )?;
        db.kv_set_json("kt_public_key", &b64([7u8; 32]))
    }

    #[tokio::test]
    async fn only_what_the_author_signed_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            let (ana, key, other) = (uuid(1), IdentityKeyPair::generate(&mut rand::rng()), IdentityKeyPair::generate(&mut rand::rng()));
            pin(&i, &ana, &key)?;
            let forged = listed(&other, &ana, json!({}));
            assert_eq!(i.store_public_story(&forged, false).await?, (false, None));
            assert!(i.stories_feed()?.authors.is_empty());

            assert_eq!(i.store_public_story(&listed(&key, &ana, json!({})), false).await?, (true, None));
            assert_eq!(i.store_public_story(&listed(&key, &ana, json!({})), false).await?, (false, None), "once");
            let f = i.stories_feed()?;
            let (a, s) = (&f.authors[0], &f.authors[0].stories[0]);
            assert_eq!((a.name.as_str(), a.public, a.has_new), ("Ana", true, true));
            assert_eq!((s.public, s.can_like, s.expires_at - s.created_at), (true, false, 172_800_000));
            assert_eq!(i.story_like(&uuid(9), true).unwrap_err().code, ErrorCode::InvalidInput);

            // Seen: reported once, and only with read receipts on.
            i.story_mark_seen(&uuid(9))?;
            i.story_mark_seen(&uuid(9))?;
            i.store_public_story(&listed(&key, &ana, json!({ "id": uuid(10) })), false).await?;
            let mut p = i.privacy()?;
            p.read_receipts = false;
            i.db.borrow().kv_set_json("privacy", &p)?;
            i.story_mark_seen(&uuid(10))?;
            let jobs: Vec<String> = {
                let db = i.db.borrow();
                let mut st = db.conn.prepare("SELECT job FROM outbox")?;
                let v = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                v
            };
            assert_eq!(jobs, [format!("{{\"k\":\"story_public_viewed\",\"story_id\":\"{}\"}}", uuid(9))]);

            // A blocked author is not shown.
            i.set_blocked(&ana, true)?;
            assert!(i.stories_feed()?.authors.is_empty());
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// The id of a story is its author's: another author's story with the same one takes neither
    /// its place nor its views, and does not keep it out.
    #[tokio::test]
    async fn an_id_used_by_two_authors() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            let (ana, eve) = (uuid(1), uuid(2));
            let (ana_key, eve_key) = (IdentityKeyPair::generate(&mut rand::rng()), IdentityKeyPair::generate(&mut rand::rng()));
            pin(&i, &ana, &ana_key)?;
            pin(&i, &eve, &eve_key)?;
            crate::engine::backup::test_support::add_chat(&i, &uuid(3), "c")?;
            let now = now_ms();
            let contacts = StoryPost { id: uuid(9), kind: "text".into(), text: Some("to my contacts".into()), created_at: now, ..Default::default() };
            i.on_story_message(&uuid(3), crate::content::StoryMessage::Post(contacts), now, now)?;
            assert_eq!(i.store_public_story(&listed(&ana_key, &ana, json!({})), false).await?, (true, None));
            assert_eq!(i.store_public_story(&listed(&eve_key, &eve, json!({ "text": "mine now" })), false).await?, (true, None));
            assert_eq!(i.store_public_story(&listed(&eve_key, &eve, json!({ "text": "mine now" })), false).await?, (false, None));
            let texts = |i: &Inner| -> Vec<Option<String>> {
                [&uuid(3), &ana, &eve].iter().map(|a| i.story_by(a, &uuid(9)).unwrap().and_then(|r| r.text)).collect()
            };
            assert_eq!(texts(&i), [Some("to my contacts".into()), Some("to everyone".into()), Some("mine now".into())]);
            let ids: HashSet<String> = i.stories_feed()?.authors.into_iter().flat_map(|a| a.stories).map(|s| s.id).collect();
            assert_eq!(ids.len(), 3, "each has its own name here");
            // What the server is told of a view is the author's id.
            let of_eve = i.story_by(&eve, &uuid(9))?.unwrap().id;
            assert_ne!(of_eve, uuid(9));
            i.story_mark_seen(&of_eve)?;
            let job: String = i.db.borrow().conn.query_row("SELECT job FROM outbox", [], |r| r.get(0))?;
            assert_eq!(job, format!("{{\"k\":\"story_public_viewed\",\"story_id\":\"{}\"}}", uuid(9)));
            assert!(!i.story_by(&ana, &uuid(9))?.unwrap().seen);
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// The version of the list is said only while all of it is here, and an answer that it did not
    /// change leaves everything as it is. A server that knows no versions is asked as before.
    #[tokio::test]
    async fn the_list_is_not_sent_again_while_it_is_the_same() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ana, key) = (uuid(1), IdentityKeyPair::generate(&mut rand::rng()));
        let l = listed(&key, &ana, json!({}));
        let story = json!({ "id": l.id, "account_id": l.account_id, "body": l.body, "signature": l.signature });
        let full = |version: Option<&str>| {
            let mut v = json!({ "stories": [story], "can_post": true, "max_ttl_seconds": 86_400 });
            if let Some(x) = version {
                v["version"] = x.into();
            }
            v
        };
        let steps = [
            ("/v1/stories/public ", full(Some("a+1"))),
            ("/v1/stories/public?version=a%2B1 ", json!({ "unchanged": true, "version": "a+1" })),
            // Blocked and forgotten meanwhile: the whole list again, each time.
            ("/v1/stories/public ", full(Some("a+1"))),
            ("/v1/stories/public ", full(Some("a+1"))),
            // Here again, from a server without versions.
            ("/v1/stories/public ", full(None)),
            ("/v1/stories/public ", full(None)),
        ];
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            for (path, answer) in steps {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let asked = String::from_utf8_lossy(&buf[..n]).to_string();
                let answer = if asked.starts_with(&format!("GET {path}")) { answer.to_string() } else { format!("asked {asked}") };
                sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len()).as_bytes()).await.unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(move |i| async move {
            sign_in(&i)?;
            let s = i.session()?;
            *i.session.borrow_mut() = Some(Rc::new(crate::engine::Session {
                account: s.account.clone(),
                api: crate::api::ApiClient::new(&base, Some("t".into())),
                keys: crate::engine::AccountKeys::derive(&crate::engine::AccountSecret([1; 32]))?,
                registration_id: 1,
            }));
            pin(&i, &ana, &key)?;
            let here = |i: &Inner| i.stories_feed().unwrap().authors.len();
            i.refresh_public_stories().await?;
            assert_eq!((here(&i), i.public_story_rights()), (1, (true, 86_400)));
            i.refresh_public_stories().await?;
            assert_eq!((here(&i), i.public_story_rights()), (1, (true, 86_400)));
            i.set_blocked(&ana, true)?;
            for _ in 0..2 {
                i.refresh_public_stories().await?;
                assert_eq!(here(&i), 0);
            }
            i.set_blocked(&ana, false)?;
            for _ in 0..2 {
                i.refresh_public_stories().await?;
                assert_eq!(here(&i), 1);
            }
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    #[tokio::test]
    async fn posting_to_everyone_needs_the_right() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            i.note_stories_supported(true)?;
            let req = |audience: &str, duration: Option<i64>| -> StoryPostRequest {
                serde_json::from_value(json!({ "kind": "text", "text": "hi", "audience": audience, "duration_seconds": duration })).unwrap()
            };
            let f = i.stories_feed()?;
            assert!(!f.can_post_public && f.public_durations.is_empty());
            assert_eq!(i.story_post(req("everyone", None)).await.unwrap_err().code, ErrorCode::Forbidden);
            i.db.borrow().kv_set_json("public_story_rights", &(true, 3 * 86_400))?;
            let f = i.stories_feed()?;
            assert_eq!((f.can_post_public, f.public_durations), (true, vec![86_400, 172_800, 259_200]));
            for bad in [req("everyone", Some(60)), req("everyone", Some(4 * 86_400)), req("friends", None), req("contacts", Some(172_800))] {
                assert_eq!(i.story_post(bad).await.unwrap_err().code, ErrorCode::InvalidInput);
            }
            let s = i.story_post(req("everyone", Some(172_800))).await?;
            assert_eq!((s.public, s.is_me, s.expires_at - s.created_at, s.views, s.likes), (true, true, 172_800_000, Some(0), Some(0)));
            let day = i.story_post(req("everyone", None)).await?;
            assert_eq!(day.expires_at - day.created_at, 86_400_000);
            let private = i.story_post(req("contacts", None)).await?;
            assert!(!private.public);

            // Taken back: from the server, not from contacts one by one.
            i.story_delete(&s.id)?;
            let last: String = i.db.borrow().conn.query_row("SELECT job FROM outbox ORDER BY id DESC LIMIT 1", [], |r| r.get(0))?;
            assert_eq!(last, format!("{{\"k\":\"story_public_delete\",\"story_id\":\"{}\"}}", s.id));
            // A list from before that does not bring it back.
            let key = i.session()?.keys.identity;
            let l = listed(&key, ME, json!({ "id": s.id }));
            assert_eq!(i.store_public_story(&l, true).await?, (false, None));
            // One posted on another of our devices, with its count.
            let mut l = listed(&key, ME, json!({ "id": uuid(20) }));
            l.views = Some(4);
            assert_eq!(i.store_public_story(&l, true).await?, (true, None));
            l.views = Some(5);
            assert_eq!(i.store_public_story(&l, true).await?, (true, None));
            let mine = i.stories_feed()?.mine;
            let s = mine.iter().find(|s| s.id == uuid(20)).unwrap();
            assert_eq!((s.views, s.state.as_deref(), s.public), (Some(5), Some("sent"), true));
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }
}
