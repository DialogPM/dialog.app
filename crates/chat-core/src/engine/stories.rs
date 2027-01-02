//! Stories: a photo, a short video or a text, each with an optional link, that the author's
//! contacts see for 24 hours.
//!
//! * A story is a pairwise encrypted message like any other (`Content::Story`), one per person,
//!   sealed when a message to them would be; the photo is one encrypted attachment whose key is
//!   in those messages. The server has no notion of a story: it sees envelopes and an attachment
//!   it is asked to keep for a day at most (`ttl_seconds`).
//! * Who gets it ("contacts" here): the people we have a direct chat with that both sides
//!   accepted, i.e. a chat we accepted (`trusts_account`) with someone who gave us their profile
//!   key, which an account does only once it accepts us. Not blocked accounts, not bots, not the
//!   members of a group as such. `story_audience` decides, at the moment the story goes out.
//!   Because each copy is addressed to one person, a narrower choice later changes only that
//!   function: nothing in the messages says who else got it.
//! * What comes in is kept apart from the chats (tables `stories`, `story_viewers`), and only
//!   from someone we trust; a blocked account's messages are dropped before they are read.
//! * It ends 24 hours after `created_at` on every device, whatever the connection was: the row
//!   and the photo are erased by `expire_stories`, run at start and by the expiry loop.
//! * The author may take it back sooner (`Delete`). Our other devices know whom it went to.
//! * Seeing one is told to its author only with read receipts on, as for messages; it works both
//!   ways, so an author with receipts off does not see who saw theirs. A like is always told.
//! * A reply is an ordinary private message that names the story (`DataMessage.story`).
//! * Nothing here wakes a phone: the server is asked for no push.
//! * The server is told that the account posted a story, and of what kind, when it asks for that
//!   (`enqueue_story_report`): not what it says nor whom it went to, and some time after it went.
//! * No two copies carry the same time outside the encryption (`story_send_time`). The server still
//!   sees them leave one after the other.
//! * An id is its author's: a story is found by both (`story_by`), and what the apps are given
//!   (`Story::id`) is this device's own name for it.
//! * A video travels where a photo does (`StoryPost::photo`) and is kept in the same columns; the
//!   kind of the story, which an app from before videos does not know and drops, tells them apart.
//!   It is a file of at most `MAX_STORY_VIDEO_MS` by its own header, looked at before it is posted
//!   and again when it was downloaded: nothing the sender says of it counts.
//! * Stories for everyone, which the server holds, are in engine/public_stories.rs; they are kept
//!   in the same table (`public`).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rusqlite::{params, OptionalExtension};

use super::send::Job;
use super::Inner;
use crate::content::{AttachmentPointer, Content, StoryMessage, StoryPost, StoryQuote};
use crate::crypto::{self, unb64};
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::*;
use crate::{media_scrub, sanitize};
use crate::util::{is_id, new_id, now_ms};

/// How long a story lasts.
pub const STORY_LIFETIME_MS: i64 = 24 * 3600 * 1000;
/// Stories of one author at a time.
pub const MAX_ACTIVE_STORIES: usize = 30;
/// Characters of the text, or of the caption of a photo or video.
pub const MAX_STORY_TEXT: usize = 500;
/// Characters of the link.
pub const MAX_STORY_LINK: usize = 2048;
/// Bytes of the photo as it is sent (already resized).
pub const MAX_STORY_PHOTO: i64 = 32 * 1024 * 1024;
/// Bytes of the video as it is sent (already compressed): half a minute at 720p takes about 17 MB.
pub const MAX_STORY_VIDEO: i64 = 24 * 1024 * 1024;
/// The longest video.
pub const MAX_STORY_VIDEO_MS: i64 = 30_000;
/// How much longer one may be after all: an encoder closes the last picture and the last piece of
/// sound after the cut. Of others a little more is taken than is posted here.
const VIDEO_POST_SLACK_MS: i64 = 500;
const VIDEO_TAKE_SLACK_MS: i64 = 1000;
/// Pixels of a side of a video, as its author says; only for its place on the screen.
const MAX_VIDEO_SIDE: i64 = 16_384;
/// Characters of the story a reply carries.
pub const MAX_STORY_QUOTE: usize = 300;
/// People listed for our other devices (`StoryPost::audience`). For a larger audience the
/// device that takes the story back works it out again.
const MAX_LISTED_AUDIENCE: usize = 500;
/// Deletions remembered per author.
const MAX_DELETED: i64 = 200;

/// How far back the time on the envelope of a story may be from when it was sent.
const SEND_TIME_SPREAD_MS: i64 = 10 * 60_000;

const HOUR_S: i64 = 3600;

/// How long the server keeps an envelope: for a story what is left of it, in whole hours, so
/// that the moment it was made does not show; a day for the rest about stories.
pub(super) fn ttl_seconds(content: &Content, now: i64) -> Option<i64> {
    match content {
        Content::Story(StoryMessage::Post(p)) => {
            let left = (p.created_at + STORY_LIFETIME_MS - now).clamp(1, STORY_LIFETIME_MS) / 1000;
            Some((left / HOUR_S + 1).min(24) * HOUR_S)
        }
        Content::Story(_) => Some(24 * HOUR_S),
        _ => None,
    }
}

/// Text as a story shows it: lines stay, control and invisible characters go.
fn clean_text(s: &str, max: usize) -> Option<String> {
    let t: String = s.chars().filter(|c| *c == '\n' || (!c.is_control() && !sanitize::is_invisible_format_char(*c))).take(max).collect();
    let t = t.trim().to_string();
    (!t.is_empty()).then_some(t)
}

/// "#rrggbb", in lower case.
fn clean_background(s: &str) -> Option<String> {
    let hex = s.trim().strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| format!("#{}", hex.to_ascii_lowercase()))
}

/// An http or https address with a host and without a user name, which would hide the host. As
/// the parser writes it (a host in another script comes out in its ASCII form).
fn clean_link(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() || s.len() > MAX_STORY_LINK || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let u = url::Url::parse(s).ok()?;
    let ok = matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()) && u.username().is_empty() && u.password().is_none();
    Some(u.to_string()).filter(|u| ok && u.len() <= MAX_STORY_LINK)
}

/// The story of a received reply as it may be stored. False: drop it, the message stays.
pub(super) fn sanitize_story_quote(q: &mut StoryQuote) -> bool {
    if !is_id(&q.id) || !matches!(q.kind.as_str(), "photo" | "text" | "video") {
        return false;
    }
    q.text = q.text.as_deref().and_then(|t| clean_text(t, MAX_STORY_QUOTE));
    true
}

/// A received story as it may be stored, with the time it is counted from: never later than the
/// server received it, so a clock ahead does not make it last longer. None: not a story, or over.
fn check_received(p: StoryPost, server_ts: i64, now: i64) -> Option<StoryPost> {
    check_post(p, server_ts, now, STORY_LIFETIME_MS)
}

/// The same for a story that lasts `lifetime` (ms).
pub(super) fn check_post(mut p: StoryPost, server_ts: i64, now: i64, lifetime: i64) -> Option<StoryPost> {
    if !is_id(&p.id) {
        return None;
    }
    p.created_at = p.created_at.min(server_ts).min(now);
    if p.created_at <= now - lifetime {
        return None;
    }
    p.text = p.text.as_deref().and_then(|t| clean_text(t, MAX_STORY_TEXT));
    p.link = p.link.as_deref().and_then(clean_link);
    match p.kind.as_str() {
        "text" => {
            p.background = p.background.as_deref().and_then(clean_background);
            p.photo = None;
            (p.text.is_some() || p.link.is_some()).then_some(p)
        }
        "photo" | "video" => {
            p.background = None;
            let a = p.photo.as_mut()?;
            let max = max_media(&p.kind);
            if p.kind == "video" {
                a.duration_ms.filter(|d| (1..=MAX_STORY_VIDEO_MS + VIDEO_TAKE_SLACK_MS).contains(d))?;
                if !(a.width.is_some_and(is_side) && a.height.is_some_and(is_side)) {
                    (a.width, a.height) = (None, None);
                }
            }
            let ok = a.kind == media_kind(&p.kind)
                && (1..=max).contains(&a.size)
                && !a.cdn_id.is_empty()
                && a.cdn_id.len() <= 128
                && a.cdn_id.bytes().all(|b| b.is_ascii_alphanumeric());
            ok.then_some(p)
        }
        _ => None,
    }
}

/// The attachment kind of what a story of this kind shows.
pub(super) fn media_kind(story: &str) -> &'static str {
    if story == "video" { "video" } else { "image" }
}

fn max_media(story: &str) -> i64 {
    if story == "video" { MAX_STORY_VIDEO } else { MAX_STORY_PHOTO }
}

fn is_side(px: i64) -> bool {
    (1..=MAX_VIDEO_SIDE).contains(&px)
}

/// The length of a video (ms) when it is one a story may have, give or take `slack`.
fn story_video_length(data: &[u8], slack: i64) -> Result<i64> {
    let ms = media_scrub::video_length_ms(data).ok_or_else(|| CoreError::invalid("not a video that can be posted"))?;
    if ms > MAX_STORY_VIDEO_MS + slack {
        return Err(CoreError::invalid(format!("the video is longer than {} seconds", MAX_STORY_VIDEO_MS / 1000)));
    }
    Ok(ms)
}

pub(super) struct StoryRow {
    /// On this device.
    pub(super) id: String,
    /// The author's, in the messages about it.
    pub(super) wire_id: String,
    pub(super) author: String,
    pub(super) outgoing: bool,
    pub(super) kind: String,
    pub(super) text: Option<String>,
    pub(super) background: Option<String>,
    pub(super) link: Option<String>,
    /// The photo, or the video.
    pub(super) photo: Option<StoredAttachment>,
    /// The name of its file in the media folder.
    pub(super) photo_file: Option<String>,
    pub(super) photo_state: Option<String>,
    pub(super) created_at: i64,
    pub(super) expires_at: i64,
    pub(super) seen: bool,
    pub(super) liked: bool,
    pub(super) state: Option<String>,
    pub(super) audience: Option<Vec<String>>,
    pub(super) public: bool,
    /// Ours and public: the server's count.
    pub(super) public_views: i64,
}

const COLUMNS: &str = "id, author, outgoing, kind, text, background, link, photo_json, photo_file, photo_state, created_at, expires_at, seen_at, liked, state, audience_json, public, public_views, wire_id";

fn row_from(r: &rusqlite::Row) -> rusqlite::Result<StoryRow> {
    Ok(StoryRow {
        id: r.get(0)?,
        author: r.get(1)?,
        outgoing: r.get(2)?,
        kind: r.get(3)?,
        text: r.get(4)?,
        background: r.get(5)?,
        link: r.get(6)?,
        photo: r.get::<_, Option<String>>(7)?.and_then(|j| serde_json::from_str(&j).ok()),
        photo_file: r.get(8)?,
        photo_state: r.get(9)?,
        created_at: r.get(10)?,
        expires_at: r.get(11)?,
        seen: r.get::<_, Option<i64>>(12)?.is_some(),
        liked: r.get(13)?,
        state: r.get(14)?,
        audience: r.get::<_, Option<String>>(15)?.and_then(|j| serde_json::from_str(&j).ok()),
        public: r.get(16)?,
        public_views: r.get(17)?,
        wire_id: r.get(18)?,
    })
}

impl StoryRow {
    fn over(&self, now: i64) -> bool {
        self.expires_at <= now
    }

    /// What a reply to it carries.
    fn quote(&self) -> StoryQuote {
        StoryQuote {
            id: self.wire_id.clone(),
            kind: self.kind.clone(),
            text: self.text.as_deref().or(self.link.as_deref()).and_then(|t| clean_text(t, MAX_STORY_QUOTE)),
        }
    }
}

/// The photo or video as a story carries it; None: not uploaded yet.
pub(super) fn photo_pointer(a: &StoredAttachment) -> Option<AttachmentPointer> {
    Some(AttachmentPointer {
        cdn_id: a.cdn_id.clone()?,
        key: a.key.clone()?,
        digest: a.digest.clone()?,
        size: a.size,
        mime: a.mime.clone(),
        file_name: a.file_name.clone(),
        kind: a.kind.clone(),
        width: a.width,
        height: a.height,
        duration_ms: a.duration_ms,
        waveform: None,
        thumbnail: a.thumbnail.clone(),
        note: false,
        spoiler: false,
    })
}

/// What is posted, before its source is filled in.
fn outgoing(file_name: &str, mime: &str, kind: &str) -> OutgoingAttachment {
    OutgoingAttachment {
        path: None,
        data_base64: None,
        file_name: file_name.into(),
        mime: mime.into(),
        kind: kind.into(),
        duration_ms: None,
        waveform: None,
        width: None,
        height: None,
        hd: None,
        thumbnail: None,
        note: false,
        spoiler: false,
    }
}

fn not_found() -> CoreError {
    CoreError::not_found("this story is no longer here")
}

impl Inner {
    // --- what the server can do -------------------------------------------------------------

    /// Whether the server offers stories (its operator's switch): what it last said, asked again
    /// on connecting and while connected (engine/net.rs); false until it said so. While false
    /// nothing is posted and the apps show none; what is here stays until it ends.
    pub fn stories_supported(&self) -> bool {
        self.db.borrow().kv_get_json::<bool>("stories_enabled").ok().flatten().unwrap_or(false)
    }

    fn require_stories(&self) -> Result<()> {
        if self.stories_supported() {
            return Ok(());
        }
        Err(CoreError::new(ErrorCode::Forbidden, "the server does not carry stories"))
    }

    pub(super) fn note_stories_supported(&self, on: bool) -> Result<()> {
        if on != self.stories_supported() {
            self.db.borrow().kv_set_json("stories_enabled", &on)?;
            self.stories_changed();
        }
        Ok(())
    }

    // --- rows -------------------------------------------------------------------------------

    pub(super) fn stories_changed(&self) {
        self.emit("stories_changed", &serde_json::Value::Null);
    }

    pub(super) fn story_row(&self, id: &str) -> Result<Option<StoryRow>> {
        let db = self.db.borrow();
        Ok(db.conn.query_row(&format!("SELECT {COLUMNS} FROM stories WHERE id = ?1"), [id], row_from).optional()?)
    }

    /// The story its author gave this id.
    pub(super) fn story_by(&self, author: &str, wire_id: &str) -> Result<Option<StoryRow>> {
        let db = self.db.borrow();
        Ok(db.conn.query_row(&format!("SELECT {COLUMNS} FROM stories WHERE author = ?1 AND wire_id = ?2"), [author, wire_id], row_from).optional()?)
    }

    /// The story of ours, not a public one, that a contact's message is about.
    fn our_story(&self, wire_id: &str) -> Result<Option<StoryRow>> {
        Ok(self.story_by(&self.me()?, wire_id)?.filter(|r| r.outgoing && !r.public))
    }

    /// The story, while it lasts.
    fn live_story(&self, id: &str) -> Result<StoryRow> {
        self.story_row(id)?.filter(|r| !r.over(now_ms())).ok_or_else(not_found)
    }

    /// Stores a story and returns its id here: `r.id`, or another one when a different story has
    /// that. None: this story of its author is here already.
    pub(super) fn insert_story(&self, r: &StoryRow) -> Result<Option<String>> {
        let id = if self.story_row(&r.id)?.is_some() { new_id() } else { r.id.clone() };
        let n = self.db.borrow().conn.execute(
            &format!("INSERT OR IGNORE INTO stories ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)"),
            params![
                id,
                r.author,
                r.outgoing,
                r.kind,
                r.text,
                r.background,
                r.link,
                r.photo.as_ref().map(serde_json::to_string).transpose()?,
                r.photo_file,
                r.photo_state,
                r.created_at,
                r.expires_at,
                r.seen.then_some(r.created_at),
                r.liked,
                r.state,
                r.audience.as_ref().map(serde_json::to_string).transpose()?,
                r.public,
                r.public_views,
                r.wire_id,
            ],
        )?;
        Ok((n > 0).then_some(id))
    }

    /// Of its public ones, or of the others.
    pub(super) fn active_stories(&self, author: &str, public: bool) -> Result<usize> {
        let db = self.db.borrow();
        let n: i64 = db.conn.query_row("SELECT COUNT(*) FROM stories WHERE author = ?1 AND expires_at > ?2 AND public = ?3", params![author, now_ms(), public], |r| r.get(0))?;
        Ok(n as usize)
    }

    fn story_photo_path(&self, file: &str) -> PathBuf {
        self.attachment_dir().join(file)
    }

    /// Erases a story with its photo.
    pub(super) fn remove_story(&self, id: &str) -> Result<bool> {
        let Some(row) = self.story_row(id)? else { return Ok(false) };
        if let Some(f) = &row.photo_file {
            super::view_once::secure_remove(&self.story_photo_path(f));
        }
        self.db.borrow().conn.execute("DELETE FROM stories WHERE id = ?1", [id])?;
        Ok(true)
    }

    pub(super) fn set_story_state(&self, id: &str, state: &str) -> Result<()> {
        self.db.borrow().conn.execute("UPDATE stories SET state = ?2 WHERE id = ?1 AND outgoing = 1", params![id, state])?;
        self.stories_changed();
        Ok(())
    }

    /// Photos of the stories kept here (the media checks leave them alone).
    pub(super) fn referenced_story_media(&self) -> Result<HashSet<PathBuf>> {
        let db = self.db.borrow();
        let mut st = db.conn.prepare("SELECT photo_file FROM stories WHERE photo_file IS NOT NULL")?;
        let files = st.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(files.iter().map(|f| self.story_photo_path(f)).collect())
    }

    /// Erases the stories that are over at `now` and returns when the next one ends.
    pub(super) fn expire_stories(&self, now: i64) -> Option<i64> {
        let run = || -> Result<Option<i64>> {
            let over: Vec<String> = {
                let db = self.db.borrow();
                db.conn.execute("DELETE FROM stories_deleted WHERE until <= ?1", [now])?;
                let mut st = db.conn.prepare("SELECT id FROM stories WHERE expires_at <= ?1")?;
                let ids = st.query_map([now], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                ids
            };
            for id in &over {
                self.remove_story(id)?;
            }
            let db = self.db.borrow();
            if !over.is_empty() {
                // As for disappearing messages: no copy of them stays in the write-ahead log.
                if let Err(e) = db.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);") {
                    log::warn!("wal checkpoint after stories ended: {e}");
                }
                self.stories_changed();
            }
            Ok(db.conn.query_row("SELECT MIN(expires_at) FROM stories", [], |r| r.get(0))?)
        };
        run().unwrap_or_else(|e| {
            log::warn!("stories: {e}");
            None
        })
    }

    /// Erases every story here, ours too, with their photos (the emergency password,
    /// engine/sensitive.rs). Nobody is told.
    pub(super) fn purge_stories(&self) {
        self.expire_stories(i64::MAX);
    }

    /// Everything an account we just blocked posted.
    pub(super) fn forget_stories_of(&self, account_id: &str) -> Result<()> {
        let ids: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT id FROM stories WHERE author = ?1 AND outgoing = 0")?;
            let ids = st.query_map([account_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            ids
        };
        for id in &ids {
            self.remove_story(id)?;
        }
        if !ids.is_empty() {
            self.stories_changed();
        }
        Ok(())
    }

    /// Takes our stories back from an account we just blocked. `got_them`: whether it was one that
    /// gets them, for a story whose audience is not known here.
    pub(super) fn take_stories_back_from(&self, account_id: &str, got_them: bool) -> Result<()> {
        let rows: Vec<StoryRow> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(&format!("SELECT {COLUMNS} FROM stories WHERE outgoing = 1 AND public = 0 AND state = 'sent' AND expires_at > ?1"))?;
            let rows = st.query_map([now_ms()], row_from)?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        for r in rows {
            let to = match r.audience {
                Some(mut a) => {
                    let n = a.len();
                    a.retain(|x| x != account_id);
                    if a.len() < n {
                        self.db.borrow().conn.execute("UPDATE stories SET audience_json = ?2 WHERE id = ?1", params![r.id, serde_json::to_string(&a)?])?;
                    }
                    a.len() < n
                }
                None => got_them,
            };
            if to {
                self.db.borrow().conn.execute("DELETE FROM story_sends WHERE story_id = ?1 AND account_id = ?2", params![r.id, account_id])?;
                self.enqueue(&Job::StoryNote { account_id: account_id.to_string(), content: Content::Story(StoryMessage::Delete { id: r.wire_id }) })?;
            }
        }
        Ok(())
    }

    // --- what the UI sees -------------------------------------------------------------------

    fn story_model(&self, r: &StoryRow) -> Result<Story> {
        let (views, likes) = if r.outgoing && r.public {
            (Some(r.public_views), Some(0))
        } else if r.outgoing {
            let db = self.db.borrow();
            let n: (i64, i64) =
                db.conn.query_row("SELECT COUNT(viewed_at), COUNT(liked_at) FROM story_viewers WHERE story_id = ?1", [&r.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            drop(db);
            (Some(if self.privacy()?.read_receipts { n.0 } else { 0 }), Some(n.1))
        } else {
            (None, None)
        };
        Ok(Story {
            id: r.id.clone(),
            author_id: r.author.clone(),
            is_me: r.outgoing,
            kind: r.kind.clone(),
            text: r.text.clone(),
            background: r.background.clone(),
            link: r.link.clone(),
            photo: r.photo.as_ref().map(|a| StoryPhoto {
                width: a.width,
                height: a.height,
                size: a.size,
                duration_ms: a.duration_ms,
                thumbnail: a.thumbnail.clone(),
                local_path: r.photo_file.as_deref().map(|f| self.story_photo_path(f).to_string_lossy().to_string()),
                download_state: r.photo_state.clone().unwrap_or_else(|| "pending".into()),
            }),
            created_at: r.created_at,
            expires_at: r.expires_at,
            seen: r.outgoing || r.seen,
            liked: r.liked,
            state: r.state.clone().filter(|_| r.outgoing),
            views,
            likes,
            public: r.public,
            can_like: !r.outgoing && !r.public,
        })
    }

    pub fn stories_feed(&self) -> Result<StoryFeed> {
        let rows: Vec<StoryRow> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(&format!("SELECT {COLUMNS} FROM stories WHERE expires_at > ?1 ORDER BY created_at, id"))?;
            let rows = st.query_map([now_ms()], row_from)?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        let mut mine = Vec::new();
        let mut by_author: BTreeMap<String, Vec<Story>> = BTreeMap::new();
        for r in &rows {
            let s = self.story_model(r)?;
            if r.outgoing {
                mine.push(s);
            } else {
                by_author.entry(r.author.clone()).or_default().push(s);
            }
        }
        let mut authors = Vec::new();
        for (account_id, stories) in by_author {
            // Blocked on another of our devices.
            if self.is_blocked(&account_id) {
                continue;
            }
            let c = self.contact_model(&account_id)?;
            authors.push(StoryAuthor {
                name: c.display_name,
                avatar_path: c.avatar_path,
                official: c.official,
                public: stories.iter().any(|s| s.public),
                has_new: stories.iter().any(|s| !s.seen),
                account_id,
                stories,
            });
        }
        authors.sort_by_key(|a| (!a.public, !a.has_new, std::cmp::Reverse(a.stories.last().map(|s| s.created_at))));
        let supported = self.stories_supported();
        let public_durations = if supported { self.public_story_durations() } else { vec![] };
        Ok(StoryFeed { supported, can_post_public: !public_durations.is_empty(), public_durations, mine, authors })
    }

    /// Who saw a story of ours. Of a public one only how many, as the server counts them now, or
    /// as it last said when it cannot be asked.
    pub async fn story_viewers(&self, id: &str) -> Result<StoryViewers> {
        let row = self.live_story(id)?;
        if !row.outgoing {
            return Err(not_found());
        }
        if row.public {
            if let Err(e) = self.refresh_public_stories().await {
                log::info!("views of a public story: {e}");
            }
            let views = self.live_story(id)?.public_views;
            return Ok(StoryViewers { views, likes: 0, receipts: true, count_only: true, viewers: vec![] });
        }
        let receipts = self.privacy()?.read_receipts;
        let rows: Vec<(String, Option<i64>, bool)> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(
                "SELECT account_id, viewed_at, liked_at IS NOT NULL FROM story_viewers WHERE story_id = ?1
                 ORDER BY COALESCE(viewed_at, liked_at) DESC, account_id",
            )?;
            let rows = st.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        let mut viewers = Vec::new();
        for (account_id, viewed_at, liked) in rows {
            let viewed_at = viewed_at.filter(|_| receipts);
            if viewed_at.is_none() && !liked {
                continue;
            }
            let c = self.contact_model(&account_id)?;
            viewers.push(StoryViewer { account_id, name: c.display_name, avatar_path: c.avatar_path, viewed_at, liked });
        }
        Ok(StoryViewers {
            views: viewers.iter().filter(|v| v.viewed_at.is_some()).count() as i64,
            likes: viewers.iter().filter(|v| v.liked).count() as i64,
            receipts,
            count_only: false,
            viewers,
        })
    }

    // --- posting ----------------------------------------------------------------------------

    /// Whether this account gets our stories (see the module docs).
    pub(super) fn story_reaches(&self, account_id: &str) -> bool {
        self.me().is_ok_and(|me| me != account_id)
            && self.trusts_account(account_id)
            && !self.is_blocked(account_id)
            && !self.is_bot(account_id)
            && self.peer_access_key(account_id).is_some()
    }

    /// Everyone who gets a story posted now.
    fn story_audience(&self) -> Result<Vec<String>> {
        let peers: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT peer_account_id FROM conversations WHERE peer_account_id IS NOT NULL ORDER BY peer_account_id")?;
            let peers = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            peers
        };
        Ok(peers.into_iter().filter(|p| self.story_reaches(p)).collect())
    }

    /// Posts a story to our contacts, or for everyone. It is here (`state` "sending") when this returns, and goes
    /// out from the outbox, after any message waiting there.
    pub async fn story_post(&self, req: StoryPostRequest) -> Result<Story> {
        let me = self.me()?;
        self.require_stories()?;
        if req.text.as_deref().is_some_and(|t| t.trim().chars().count() > MAX_STORY_TEXT) {
            return Err(CoreError::invalid(format!("the text is longer than {MAX_STORY_TEXT} characters")));
        }
        let text = req.text.as_deref().and_then(|t| clean_text(t, MAX_STORY_TEXT));
        let link = match req.link.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
            Some(l) => Some(clean_link(l).ok_or_else(|| CoreError::invalid("not an http or https address"))?),
            None => None,
        };
        let public = match req.audience.as_deref() {
            None | Some("contacts") => false,
            Some("everyone") => true,
            Some(_) => return Err(CoreError::invalid("a story is for contacts or for everyone")),
        };
        let lifetime = if public {
            self.public_story_lifetime(req.duration_seconds)?
        } else if req.duration_seconds.is_none_or(|s| s == STORY_LIFETIME_MS / 1000) {
            STORY_LIFETIME_MS
        } else {
            return Err(CoreError::invalid("a story for contacts lasts a day"));
        };
        if self.active_stories(&me, public)? >= MAX_ACTIVE_STORIES {
            return Err(CoreError::invalid(format!("at most {MAX_ACTIVE_STORIES} stories at a time")));
        }
        if public && req.kind == "video" {
            // The server takes only texts and photos for everyone.
            return Err(CoreError::invalid("a video story is for contacts"));
        }
        let id = new_id();
        let (background, photo) = match req.kind.as_str() {
            "text" => {
                if text.is_none() && link.is_none() {
                    return Err(CoreError::invalid("the story is empty"));
                }
                let background = match req.background.as_deref() {
                    Some(b) => Some(clean_background(b).ok_or_else(|| CoreError::invalid("the background is not #rrggbb"))?),
                    None => None,
                };
                (background, None)
            }
            "photo" => {
                let p = req.photo.ok_or_else(|| CoreError::invalid("the story has no photo"))?;
                (None, Some(self.prepare_story_photo(&id, p).await?))
            }
            "video" => {
                let v = req.video.ok_or_else(|| CoreError::invalid("the story has no video"))?;
                (None, Some(self.prepare_story_video(&id, v).await?))
            }
            _ => return Err(CoreError::invalid("a story is a photo, a video or a text")),
        };
        let now = now_ms();
        let photo_file = photo.as_ref().map(|(_, f)| f.clone());
        self.insert_story(&StoryRow {
            id: id.clone(),
            wire_id: id.clone(),
            author: me,
            outgoing: true,
            kind: req.kind,
            text,
            background,
            link,
            photo_state: photo.as_ref().map(|_| "done".into()),
            photo: photo.map(|(a, _)| a),
            photo_file,
            created_at: now,
            expires_at: now + lifetime,
            seen: true,
            liked: false,
            state: Some("sending".into()),
            audience: None,
            public,
            public_views: 0,
        })?;
        self.enqueue(&Job::StoryPost { story_id: id.clone() })?;
        self.stories_changed();
        self.story_model(&self.live_story(&id)?)
    }

    async fn prepare_story_photo(&self, id: &str, p: StoryPhotoSource) -> Result<(StoredAttachment, String)> {
        // Not the name on this device.
        let source = OutgoingAttachment { path: p.path, data_base64: p.data_base64, ..outgoing("story.jpg", "image/jpeg", "image") };
        self.prepare_story_media(id, source, async |a, _| {
            if a.kind != "image" {
                return Err(CoreError::invalid("this kind of picture cannot be posted"));
            }
            if a.size > MAX_STORY_PHOTO {
                return Err(CoreError::new(ErrorCode::PayloadTooLarge, "the photo is too large"));
            }
            Ok(())
        })
        .await
    }

    /// The same for a video. The app has cut and compressed it already; what is over the limits
    /// all the same is refused.
    async fn prepare_story_video(&self, id: &str, v: StoryVideoSource) -> Result<(StoredAttachment, String)> {
        let (width, height) = (v.width.filter(|s| is_side(*s)), v.height.filter(|s| is_side(*s)));
        let source = OutgoingAttachment {
            path: v.path,
            data_base64: v.data_base64,
            width: width.filter(|_| height.is_some()),
            height: height.filter(|_| width.is_some()),
            thumbnail: v.thumbnail,
            ..outgoing("story.mp4", "video/mp4", "video")
        };
        self.prepare_story_media(id, source, async |a, path| {
            if a.size > MAX_STORY_VIDEO {
                return Err(CoreError::new(ErrorCode::PayloadTooLarge, "the video is too large"));
            }
            a.duration_ms = Some(story_video_length(&self.read_media_file(path).await?, VIDEO_POST_SLACK_MS)?);
            Ok(())
        })
        .await
    }

    /// Cleans a photo or video of its metadata and stores it, as for a message. Returns its
    /// description and the name of the file; what `check` refuses is erased again.
    async fn prepare_story_media(
        &self,
        id: &str,
        source: OutgoingAttachment,
        check: impl AsyncFnOnce(&mut StoredAttachment, &Path) -> Result<()>,
    ) -> Result<(StoredAttachment, String)> {
        let mut a = self.prepare_outgoing_attachment(&format!("story-{id}"), 0, source).await?;
        let path = a.local_path.take().unwrap_or_default();
        let refused = check(&mut a, Path::new(&path)).await.err();
        let file = Path::new(&path).file_name().map(|n| n.to_string_lossy().to_string());
        match (refused, file) {
            (None, Some(f)) => Ok((a, f)),
            (e, _) => {
                super::view_once::secure_remove(Path::new(&path));
                Err(e.unwrap_or_else(|| CoreError::internal("the file was not stored")))
            }
        }
    }

    /// Tries again to send a story that failed.
    pub fn story_retry(&self, id: &str) -> Result<Story> {
        let row = self.live_story(id)?;
        if !row.outgoing || row.state.as_deref() != Some("failed") {
            return Err(CoreError::invalid("the story did not fail"));
        }
        self.require_stories()?;
        self.enqueue(&Job::StoryPost { story_id: id.to_string() })?;
        self.set_story_state(id, "sending")?;
        self.story_model(&self.live_story(id)?)
    }

    /// `Job::StoryPost`: uploads the photo and queues a copy for each person and for our other
    /// devices. The story is "sent" from here on; the copies are retried one by one.
    pub(super) async fn publish_story(&self, id: &str) -> Result<()> {
        // Taken back or over meanwhile: nothing to do.
        let Some(mut row) = self.story_row(id)?.filter(|r| r.outgoing && !r.over(now_ms())) else { return Ok(()) };
        // Turned off since it was posted: it fails, and can be tried again if they come back.
        self.require_stories()?;
        if let (Some(photo), Some(file)) = (row.photo.as_mut().filter(|p| p.cdn_id.is_none()), &row.photo_file) {
            let path = self.story_photo_path(file);
            let ttl = (row.expires_at - row.created_at) / 1000;
            let Some(up) = self.upload_media_for(&path, None, None, Some(ttl)).await? else { return Ok(()) };
            photo.cdn_id = Some(up.cdn_id);
            photo.key = Some(up.key);
            photo.digest = Some(up.digest);
            // A second try does not upload it again.
            self.db.borrow().conn.execute("UPDATE stories SET photo_json = ?2 WHERE id = ?1", params![id, serde_json::to_string(photo)?])?;
        }
        if row.public {
            return self.publish_public_story(row).await;
        }
        let audience = self.story_audience()?;
        {
            let db = self.db.borrow();
            let tx = db.conn.unchecked_transaction()?;
            let still_here = tx.execute(
                "UPDATE stories SET audience_json = ?2, state = 'sent' WHERE id = ?1",
                params![id, serde_json::to_string(&audience)?],
            )?;
            if still_here == 0 {
                return Ok(());
            }
            for account_id in std::iter::once(self.me()?).chain(audience) {
                self.enqueue(&Job::StoryTo { story_id: id.to_string(), account_id })?;
            }
            tx.commit()?;
        }
        self.enqueue_story_report(match (row.kind.as_str(), &row.text) {
            // The server counts no videos of their own, and would refuse the word.
            ("photo" | "video", _) => "photo",
            (_, None) => "link",
            _ => "text",
        })?;
        self.stories_changed();
        Ok(())
    }

    /// The time on the envelope of our story to `account_id`: near now and unlike that of any other
    /// copy, which would tell the server that they are one story. The same when it goes again: they
    /// know it by that (engine/integrity.rs).
    fn story_send_time(&self, id: &str, account_id: &str) -> Result<i64> {
        let at = now_ms() - rand::Rng::random_range(&mut rand::rng(), 0..SEND_TIME_SPREAD_MS);
        let db = self.db.borrow();
        db.conn.execute("INSERT OR IGNORE INTO story_sends (story_id, account_id, sent_at) VALUES (?1, ?2, ?3)", params![id, account_id, at])?;
        Ok(db.conn.query_row("SELECT sent_at FROM story_sends WHERE story_id = ?1 AND account_id = ?2", [id, account_id], |r| r.get(0))?)
    }

    /// `Job::StoryTo`.
    pub(super) async fn deliver_story(&self, id: &str, account_id: &str) -> Result<()> {
        let Some(row) = self.story_row(id)?.filter(|r| r.outgoing && !r.over(now_ms())) else { return Ok(()) };
        let own = self.me()? == account_id;
        // Blocked since it was posted.
        if !own && !self.story_reaches(account_id) {
            return Ok(());
        }
        let sent_at = self.story_send_time(id, account_id)?;
        let post = StoryPost {
            id: row.wire_id,
            kind: row.kind,
            text: row.text,
            background: row.background,
            link: row.link,
            photo: row.photo.as_ref().and_then(photo_pointer),
            created_at: row.created_at,
            audience: row.audience.filter(|a| own && a.len() <= MAX_LISTED_AUDIENCE),
        };
        self.send_to_account_as(account_id, &Content::Story(StoryMessage::Post(post)), sent_at, false, false).await
    }

    /// Takes back a story of ours, here and from everyone who has it.
    pub fn story_delete(&self, id: &str) -> Result<()> {
        let row = self.live_story(id)?;
        if !row.outgoing {
            return Err(CoreError::new(ErrorCode::Forbidden, "only the author deletes a story"));
        }
        // Not sent to anyone yet: the job that would finds nothing to send. Of a public one the
        // server may have the copy although its answer never came.
        let told = if row.public {
            vec![]
        } else if row.state.as_deref() == Some("sent") {
            let mut to = match row.audience {
                Some(a) => a,
                None => self.story_audience()?,
            };
            to.push(self.me()?);
            to
        } else {
            vec![]
        };
        self.remember_deleted(&row.author, &row.wire_id, row.expires_at)?;
        self.remove_story(id)?;
        if row.public {
            self.enqueue_public_delete(&row.wire_id)?;
        }
        for account_id in told {
            self.enqueue(&Job::StoryNote { account_id, content: Content::Story(StoryMessage::Delete { id: row.wire_id.clone() }) })?;
        }
        self.stories_changed();
        Ok(())
    }

    fn remember_deleted(&self, author: &str, id: &str, until: i64) -> Result<()> {
        self.db.borrow().conn.execute(
            "INSERT OR REPLACE INTO stories_deleted (author, id, until)
             SELECT ?1, ?2, ?3 WHERE (SELECT COUNT(*) FROM stories_deleted WHERE author = ?1) < ?4",
            params![author, id, until, MAX_DELETED],
        )?;
        Ok(())
    }

    pub(super) fn story_deleted_before(&self, author: &str, id: &str) -> Result<bool> {
        let db = self.db.borrow();
        Ok(db.conn.query_row("SELECT EXISTS (SELECT 1 FROM stories_deleted WHERE author = ?1 AND id = ?2)", params![author, id], |r| r.get(0))?)
    }

    /// `requester` could not read what we sent at `sent_at`: when that was a story of ours that
    /// went to them, it goes again over a new session. False: it was no story.
    pub(super) fn resend_story(&self, requester: &str, device: u32, sent_at: i64) -> Result<bool> {
        let row = {
            let db = self.db.borrow();
            let sent = db
                .conn
                .query_row(
                    &format!("SELECT {COLUMNS} FROM stories WHERE outgoing = 1 AND public = 0 AND id = (SELECT story_id FROM story_sends WHERE account_id = ?1 AND sent_at = ?2)"),
                    params![requester, sent_at],
                    row_from,
                )
                .optional()?;
            match sent {
                Some(r) => Some(r),
                // Sent before `story_sends`: all its copies carried the time it was made.
                None => db
                    .conn
                    .query_row(&format!("SELECT {COLUMNS} FROM stories WHERE outgoing = 1 AND public = 0 AND created_at = ?1"), [sent_at], row_from)
                    .optional()?
                    .filter(|r| r.audience.as_ref().is_some_and(|a| a.iter().any(|x| x == requester)) || r.author == requester),
            }
        };
        let Some(row) = row.filter(|r| r.state.as_deref() == Some("sent") && !r.over(now_ms())) else { return Ok(false) };
        if self.allow_resend(&row.id, sent_at)? {
            self.db.borrow().conn.execute("INSERT OR IGNORE INTO story_sends (story_id, account_id, sent_at) VALUES (?1, ?2, ?3)", params![row.id, requester, sent_at])?;
            self.delete_session(requester, device)?;
            self.enqueue(&Job::StoryTo { story_id: row.id, account_id: requester.to_string() })?;
        }
        Ok(true)
    }

    // --- receiving --------------------------------------------------------------------------

    pub(super) fn on_story_message(self: &Rc<Self>, from: &str, msg: StoryMessage, sent_at: i64, server_ts: i64) -> Result<()> {
        let from_me = self.me()? == from;
        if !from_me && (!self.trusts_account(from) || self.is_blocked(from) || self.is_bot(from)) {
            log::info!("ignoring a story message from {from}: not a contact");
            return Ok(());
        }
        match msg {
            StoryMessage::Post(p) => {
                self.clear_undecryptable(from, sent_at)?;
                self.store_received_story(from, from_me, p, server_ts)
            }
            StoryMessage::Delete { id } => {
                if !is_id(&id) {
                    return Ok(());
                }
                self.remember_deleted(from, &id, now_ms() + STORY_LIFETIME_MS)?;
                if let Some(r) = self.story_by(from, &id)? {
                    self.remove_story(&r.id)?;
                    self.stories_changed();
                }
                Ok(())
            }
            StoryMessage::Viewed { id } => {
                if let Some(r) = self.our_story(&id)?.filter(|_| !from_me) {
                    self.db.borrow().conn.execute(
                        "INSERT INTO story_viewers (story_id, account_id, viewed_at) VALUES (?1, ?2, ?3)
                         ON CONFLICT (story_id, account_id) DO UPDATE SET viewed_at = COALESCE(viewed_at, excluded.viewed_at)",
                        params![r.id, from, server_ts.min(now_ms())],
                    )?;
                    self.stories_changed();
                }
                Ok(())
            }
            StoryMessage::Like { id, liked } => {
                let Some(StoryRow { id, .. }) = self.our_story(&id)?.filter(|_| !from_me) else { return Ok(()) };
                let at = liked.then(|| server_ts.min(now_ms()));
                let (before, _) = {
                    let db = self.db.borrow();
                    let before: Option<i64> = db
                        .conn
                        .query_row("SELECT liked_at FROM story_viewers WHERE story_id = ?1 AND account_id = ?2", params![id, from], |r| r.get(0))
                        .optional()?
                        .flatten();
                    let n = db.conn.execute(
                        "INSERT INTO story_viewers (story_id, account_id, liked_at) VALUES (?1, ?2, ?3)
                         ON CONFLICT (story_id, account_id) DO UPDATE SET liked_at = excluded.liked_at",
                        params![id, from, at],
                    )?;
                    (before, n)
                };
                if liked && before.is_none() {
                    self.emit("story_liked", &serde_json::json!({ "story_id": id, "account_id": from, "name": self.display_name(from) }));
                }
                self.stories_changed();
                Ok(())
            }
            StoryMessage::Unknown => Ok(()),
        }
    }

    fn store_received_story(self: &Rc<Self>, author: &str, own: bool, p: StoryPost, server_ts: i64) -> Result<()> {
        let now = now_ms();
        let Some(p) = check_received(p, server_ts, now) else {
            log::info!("ignoring a story from {author}: over or malformed");
            return Ok(());
        };
        if self.story_deleted_before(author, &p.id)? || self.active_stories(author, false)? >= MAX_ACTIVE_STORIES {
            return Ok(());
        }
        let photo = p.photo.as_ref().map(|a| self.stored_from_pointer(&format!("story-{}", p.id), 0, a));
        if photo.as_ref().is_some_and(|a| a.kind != media_kind(&p.kind)) {
            return Ok(());
        }
        let fetch = photo.as_ref().is_some_and(|a| self.auto_download_allowed(&a.kind, a.size));
        let id = self.insert_story(&StoryRow {
            id: p.id.clone(),
            wire_id: p.id,
            author: author.to_string(),
            outgoing: own,
            kind: p.kind,
            text: p.text,
            background: p.background,
            link: p.link,
            photo_state: photo.as_ref().map(|_| "pending".into()),
            photo,
            photo_file: None,
            created_at: p.created_at,
            expires_at: p.created_at + STORY_LIFETIME_MS,
            seen: own,
            liked: false,
            state: own.then(|| "sent".into()),
            audience: p.audience.filter(|_| own).map(|a| a.into_iter().filter(|x| is_id(x)).take(MAX_LISTED_AUDIENCE).collect()),
            public: false,
            public_views: 0,
        })?;
        let Some(id) = id else { return Ok(()) };
        self.stories_changed();
        if fetch {
            self.spawn_story_photo(&id);
        }
        Ok(())
    }

    /// Downloads the photo or video in the background.
    pub(super) fn spawn_story_photo(self: &Rc<Self>, id: &str) {
        let (me, id) = (self.clone(), id.to_string());
        crate::platform::rt::spawn_local(async move {
            if let Err(e) = me.story_download(&id).await {
                log::warn!("media of story {id}: {e}");
            }
        });
    }

    // --- the photo or video -----------------------------------------------------------------

    /// Downloads interrupted by the end of the app can be asked for again.
    pub(super) fn reset_story_downloads(&self) -> Result<()> {
        self.db.borrow().conn.execute("UPDATE stories SET photo_state = 'pending' WHERE photo_state = 'downloading'", [])?;
        Ok(())
    }

    fn set_photo_state(&self, id: &str, state: &str) -> Result<()> {
        self.db.borrow().conn.execute("UPDATE stories SET photo_state = ?2 WHERE id = ?1", params![id, state])?;
        self.stories_changed();
        Ok(())
    }

    /// Brings the photo or video of a story to this device. Nothing to do when it is here or on its way.
    pub async fn story_download(&self, id: &str) -> Result<Story> {
        let row = self.live_story(id)?;
        if let (Some(photo), Some("pending" | "failed")) = (&row.photo, row.photo_state.as_deref()) {
            self.set_photo_state(id, "downloading")?;
            match self.fetch_story_photo(id, photo).await {
                Ok((file, duration_ms)) => {
                    // The real length takes the place of the declared one.
                    let photo = StoredAttachment { duration_ms, ..photo.clone() };
                    let kept = self.db.borrow().conn.execute(
                        "UPDATE stories SET photo_file = ?2, photo_state = 'done', photo_json = ?3 WHERE id = ?1",
                        params![id, file, serde_json::to_string(&photo)?],
                    )?;
                    if kept == 0 {
                        // Over or taken back while it was downloaded.
                        super::view_once::secure_remove(&self.story_photo_path(&file));
                        return Err(not_found());
                    }
                    self.stories_changed();
                }
                Err(e) => {
                    self.set_photo_state(id, "failed")?;
                    return Err(e);
                }
            }
        }
        self.story_model(&self.live_story(id)?)
    }

    /// The name of the file, and the length of a video.
    async fn fetch_story_photo(&self, id: &str, a: &StoredAttachment) -> Result<(String, Option<i64>)> {
        let (Some(cdn_id), Some(key), Some(digest)) = (&a.cdn_id, &a.key, &a.digest) else { return Err(CoreError::internal("the story's file has no address")) };
        let size = a.size.clamp(0, max_media(&a.kind)) as usize;
        // The padded content, with room for what the encryption adds.
        let max = crypto::padded_attachment_size(size, usize::MAX) + 128;
        let api = self.session()?.api.clone();
        let data = api.download_attachment(cdn_id, max).await?;
        let mut plain = crypto::decrypt_attachment(&unb64(key)?, &unb64(digest)?, &data)?;
        plain.truncate(size);
        // By its bytes, whatever the sender called it.
        let (ext, length) = if a.kind == "video" {
            ("mp4", Some(story_video_length(&plain, VIDEO_TAKE_SLACK_MS)?))
        } else {
            let (mime, _, _) = sanitize::inspect_image(&plain, sanitize::MAX_INCOMING_SIDE, sanitize::MAX_INCOMING_PIXELS)
                .ok_or_else(|| CoreError::invalid("the photo is not an image"))?;
            let ext = match mime {
                "image/png" => "png",
                "image/gif" => "gif",
                "image/webp" => "webp",
                _ => "jpg",
            };
            (ext, None)
        };
        // Its own prefix: the id is the author's choice and must not name the file of a message.
        let file = format!("story-{id}.{ext}");
        self.write_media_file(&self.story_photo_path(&file), plain).await?;
        Ok((file, length))
    }

    // --- seeing, liking, answering ----------------------------------------------------------

    /// A story of someone else's; ours is refused.
    fn others_story(&self, id: &str) -> Result<StoryRow> {
        let row = self.live_story(id)?;
        if row.outgoing || self.is_blocked(&row.author) {
            return Err(CoreError::invalid("not a story of a contact"));
        }
        Ok(row)
    }

    /// The user saw a story. Its author is told only with read receipts on, and not from a chat
    /// read without them (engine/chat_alerts.rs). Nothing happens for our own.
    pub fn story_mark_seen(&self, id: &str) -> Result<()> {
        let row = self.live_story(id)?;
        if row.outgoing || row.seen {
            return Ok(());
        }
        self.db.borrow().conn.execute("UPDATE stories SET seen_at = ?2 WHERE id = ?1", params![id, now_ms()])?;
        if row.public {
            if self.privacy()?.read_receipts && !self.is_blocked(&row.author) {
                self.enqueue(&Job::StoryPublicViewed { story_id: row.wire_id })?;
            }
            self.stories_changed();
            return Ok(());
        }
        let incognito = self.conversation_id_for_peer(&row.author)?.is_some_and(|c| self.read_incognito(&c));
        if self.privacy()?.read_receipts && !incognito && self.trusts_account(&row.author) && !self.is_blocked(&row.author) {
            self.enqueue(&Job::StoryNote { account_id: row.author, content: Content::Story(StoryMessage::Viewed { id: row.wire_id }) })?;
        }
        self.stories_changed();
        Ok(())
    }

    /// Likes a story, or takes the like back. The author is told; nothing appears in the chat.
    pub fn story_like(&self, id: &str, liked: bool) -> Result<Story> {
        let row = self.others_story(id)?;
        if row.public {
            return Err(CoreError::invalid("public stories have no likes"));
        }
        if row.liked != liked {
            self.db.borrow().conn.execute("UPDATE stories SET liked = ?2 WHERE id = ?1", params![id, liked])?;
            self.enqueue(&Job::StoryNote { account_id: row.author, content: Content::Story(StoryMessage::Like { id: row.wire_id, liked }) })?;
            self.stories_changed();
        }
        self.story_model(&self.live_story(id)?)
    }

    /// Answers a story in the direct chat with its author.
    pub async fn story_reply(self: &Rc<Self>, id: &str, text: &str) -> Result<Message> {
        let row = self.others_story(id)?;
        if text.trim().is_empty() {
            return Err(CoreError::invalid("the message is empty"));
        }
        let conversation_id = self.ensure_direct_conversation(&row.author, true).await?;
        let req: SendMessageRequest = serde_json::from_value(serde_json::json!({ "conversation_id": conversation_id, "text": text }))?;
        // Before the message: it is shown and sent with it.
        let message_id = new_id();
        self.store_story_quote(&message_id, &row.quote(), Some(&row.author), true)?;
        let sent = self.send_message_as(req, message_id.clone(), None).await;
        if sent.is_err() {
            self.db.borrow().conn.execute("DELETE FROM story_quotes WHERE message_id = ?1", [&message_id])?;
        }
        sent
    }

    /// `author`: of the story, when it is here.
    fn store_story_quote(&self, message_id: &str, q: &StoryQuote, author: Option<&str>, checked: bool) -> Result<()> {
        self.db.borrow().conn.execute(
            "INSERT OR REPLACE INTO story_quotes (message_id, story_id, kind, quote_text, checked, author) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![message_id, q.id, q.kind, q.text, checked, author],
        )?;
        Ok(())
    }

    /// The story a message that came names. While that story is here, what is kept is what it
    /// really said; later there is only the sender's word for it (`checked` false).
    pub(super) fn store_received_story_quote(&self, message_id: &str, conv_id: &str, q: &StoryQuote, outgoing: bool) -> Result<()> {
        // Ours answers a story of the peer's, theirs a story of ours.
        let author = if outgoing { self.conversation_row(conv_id)?.peer_account_id } else { Some(self.me()?) };
        let story = match &author {
            Some(a) => self.story_by(a, &q.id)?,
            None => None,
        };
        match story {
            Some(s) => self.store_story_quote(message_id, &s.quote(), author.as_deref(), true),
            // Ours was written on another of our devices, which had the story.
            None => self.store_story_quote(message_id, q, author.as_deref().filter(|_| outgoing), outgoing),
        }
    }

    pub(super) fn story_quote_of(&self, message_id: &str) -> Option<(StoryQuote, bool)> {
        self.db
            .borrow()
            .conn
            .query_row("SELECT story_id, kind, quote_text, checked FROM story_quotes WHERE message_id = ?1", [message_id], |r| {
                Ok((StoryQuote { id: r.get(0)?, kind: r.get(1)?, text: r.get(2)? }, r.get(3)?))
            })
            .optional()
            .ok()
            .flatten()
    }

    pub(super) fn quoted_story(&self, message_id: &str) -> Option<QuotedStory> {
        let (q, checked) = self.story_quote_of(message_id)?;
        let author: Option<String> =
            self.db.borrow().conn.query_row("SELECT author FROM story_quotes WHERE message_id = ?1", [message_id], |r| r.get(0)).ok().flatten();
        let story = match &author {
            Some(a) => self.story_by(a, &q.id),
            // Stored before the author was: the id is the one here too.
            None => self.story_row(&q.id),
        };
        let story = story.ok().flatten().filter(|r| checked && !r.over(now_ms()));
        let available = story.is_some();
        Some(QuotedStory { story_id: story.map_or(q.id, |r| r.id), kind: q.kind, text: q.text, checked, available })
    }
}

#[cfg(feature = "insecure-test-hooks")]
impl Inner {
    /// TEST ONLY: every story here was made `by` ms earlier; the ones over by now are erased,
    /// as the expiry loop does.
    pub fn insecure_age_stories(&self, by: i64) -> Result<()> {
        self.db.borrow().conn.execute("UPDATE stories SET created_at = created_at - ?1, expires_at = expires_at - ?1", [by])?;
        self.expire_stories(now_ms());
        Ok(())
    }

    /// TEST ONLY: sends a story message to anyone, as a modified app would.
    pub async fn insecure_send_story(&self, account_id: &str, msg: StoryMessage) -> Result<()> {
        self.send_to_account(account_id, &Content::Story(msg), false).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::DataMessage;
    use crate::engine::backup::test_support::{add_chat, core, sign_in, uuid, ME};
    use serde_json::json;

    fn text(id: &str, created_at: i64) -> StoryPost {
        StoryPost { id: id.into(), kind: "text".into(), text: Some("on the way".into()), created_at, ..Default::default() }
    }

    fn pointer(size: i64) -> AttachmentPointer {
        serde_json::from_value(json!({ "cdn_id": "abc123", "key": "a2V5", "digest": "ZA==", "size": size, "mime": "image/jpeg", "file_name": "story.jpg", "kind": "image" })).unwrap()
    }

    fn png() -> StoryPhotoSource {
        let img = image::RgbImage::from_fn(40, 30, |x, y| image::Rgb([x as u8, y as u8, 9]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        StoryPhotoSource { path: None, data_base64: Some(crypto::b64(out.into_inner())) }
    }

    fn post(kind: &str, text: Option<&str>, link: Option<&str>, photo: Option<StoryPhotoSource>) -> StoryPostRequest {
        StoryPostRequest { kind: kind.into(), text: text.map(Into::into), background: None, link: link.map(Into::into), photo, video: None, audience: None, duration_seconds: None }
    }

    /// A video story of a file that says it lasts `ms`.
    fn video(ms: u32, source: StoryVideoSource) -> StoryPostRequest {
        let data = crypto::b64(media_scrub::tests::video_lasting(ms));
        StoryPostRequest { video: Some(StoryVideoSource { data_base64: Some(data), ..source }), ..post("video", None, None, None) }
    }

    fn video_pointer(size: i64, ms: i64) -> AttachmentPointer {
        AttachmentPointer { kind: "video".into(), mime: "video/mp4".into(), duration_ms: Some(ms), width: Some(720), height: Some(1280), ..pointer(size) }
    }

    fn jobs(i: &Inner) -> Vec<Job> {
        let db = i.db.borrow();
        let mut st = db.conn.prepare("SELECT job FROM outbox ORDER BY id").unwrap();
        let v = st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|j| serde_json::from_str(&j.unwrap()).unwrap()).collect();
        v
    }

    /// An app from before stories: it does not know the kind and drops the message; a reply to
    /// a story is an ordinary message to it. An action added after this version is ignored here.
    #[test]
    fn older_apps_ignore_stories() {
        #[derive(Debug, serde::Deserialize)]
        #[serde(tag = "t", rename_all = "snake_case")]
        #[allow(dead_code)]
        enum Older {
            Data(OlderData),
            Receipt { kind: String, ids: Vec<String> },
            ProfileUpdated { profile_key: String },
        }
        #[derive(Debug, serde::Deserialize)]
        struct OlderData {
            id: String,
            body: Option<String>,
        }
        for m in [
            StoryMessage::Post(StoryPost { photo: Some(pointer(5)), ..text(&uuid(1), 7) }),
            StoryMessage::Delete { id: uuid(1) },
            StoryMessage::Viewed { id: uuid(1) },
            StoryMessage::Like { id: uuid(1), liked: true },
        ] {
            let bytes = serde_json::to_string(&Content::Story(m)).unwrap();
            assert!(bytes.starts_with("{\"t\":\"story\""), "{bytes}");
            let e = serde_json::from_str::<Older>(&bytes).unwrap_err().to_string();
            assert!(e.contains("unknown variant `story`"), "{e}");
        }
        let quote = StoryQuote { id: uuid(1), kind: "photo".into(), text: None };
        let reply = Content::Data(DataMessage { id: uuid(2), body: Some("nice".into()), story: Some(quote), ..Default::default() });
        match serde_json::from_str(&serde_json::to_string(&reply).unwrap()).unwrap() {
            Older::Data(d) => assert_eq!((d.id, d.body.as_deref()), (uuid(2), Some("nice"))),
            o => panic!("{o:?}"),
        }
        assert!(!serde_json::to_string(&Content::Data(DataMessage::default())).unwrap().contains("story"));

        let later = json!({ "t": "story", "a": "something_new", "id": uuid(1) }).to_string();
        assert!(matches!(serde_json::from_str(&later).unwrap(), Content::Story(StoryMessage::Unknown)));
        let more = json!({ "t": "story", "a": "post", "id": uuid(1), "kind": "text", "text": "x", "created_at": 3, "circle": "close" }).to_string();
        assert!(matches!(serde_json::from_str(&more).unwrap(), Content::Story(StoryMessage::Post(p)) if p.created_at == 3));
    }

    #[test]
    fn what_comes_in_is_checked() {
        let now = 1_000 * STORY_LIFETIME_MS;
        let ok = |p| check_received(p, now, now);
        assert_eq!(ok(text(&uuid(1), now - 5)).unwrap().created_at, now - 5);
        // A clock ahead, or a made-up time, gives no more than a day from when it arrived.
        assert_eq!(check_received(text(&uuid(1), i64::MAX), now - 9, now).unwrap().created_at, now - 9);
        assert!(ok(text(&uuid(1), now - STORY_LIFETIME_MS)).is_none() && ok(text(&uuid(1), i64::MIN)).is_none());
        assert!(ok(text("../../x", now)).is_none());
        assert!(ok(StoryPost { kind: "hologram".into(), ..text(&uuid(1), now) }).is_none());
        assert!(ok(StoryPost { text: Some("\u{202E} \n".into()), ..text(&uuid(1), now) }).is_none(), "empty");
        let p = ok(StoryPost {
            text: Some(format!("a\u{202E}b\nc{}", "x".repeat(2 * MAX_STORY_TEXT))),
            background: Some("#0B6B52".into()),
            link: Some("https://example.org/a?b=1".into()),
            photo: Some(pointer(5)),
            ..text(&uuid(1), now)
        })
        .unwrap();
        assert!(p.text.as_deref().unwrap().starts_with("ab\nc") && p.text.unwrap().chars().count() == MAX_STORY_TEXT);
        assert_eq!((p.background.as_deref(), p.link.as_deref(), p.photo.is_none()), (Some("#0b6b52"), Some("https://example.org/a?b=1"), true));
        // Photos: an image of a size we take, at an address that is an id.
        let photo = |a: Option<AttachmentPointer>| ok(StoryPost { kind: "photo".into(), text: None, photo: a, ..text(&uuid(1), now) }).is_some();
        assert!(photo(Some(pointer(5))));
        assert!(!photo(None) && !photo(Some(pointer(0))) && !photo(Some(pointer(MAX_STORY_PHOTO + 1))));
        assert!(!photo(Some(AttachmentPointer { cdn_id: "../x".into(), ..pointer(5) })));
        assert!(!photo(Some(AttachmentPointer { kind: "video".into(), ..pointer(5) })));
        // Videos: the same, no larger and no longer than one may be.
        let video = |a: Option<AttachmentPointer>| ok(StoryPost { kind: "video".into(), text: None, photo: a, ..text(&uuid(1), now) });
        let most = MAX_STORY_VIDEO_MS + VIDEO_TAKE_SLACK_MS;
        assert!(video(Some(video_pointer(5, 1))).is_some() && video(Some(video_pointer(MAX_STORY_VIDEO, most))).is_some());
        assert!(video(None).is_none() && video(Some(pointer(5))).is_none(), "nothing, or a photo");
        for (size, ms) in [(0, 9), (MAX_STORY_VIDEO + 1, 9), (5, 0), (5, -3), (5, most + 1)] {
            assert!(video(Some(video_pointer(size, ms))).is_none(), "{size} {ms}");
        }
        assert!(video(Some(AttachmentPointer { duration_ms: None, ..video_pointer(5, 9) })).is_none());
        assert!(video(Some(AttachmentPointer { cdn_id: "../x".into(), ..video_pointer(5, 9) })).is_none());
        // An impossible size on the screen is none.
        let odd = video(Some(AttachmentPointer { width: Some(-4), ..video_pointer(5, 9) })).unwrap().photo.unwrap();
        assert_eq!((odd.width, odd.height), (None, None));
    }

    /// An app from before videos reads the message as the story it is, of a kind it does not know,
    /// and drops it: `"video"` is in the place its check looks at first.
    #[test]
    fn a_video_is_a_kind_of_its_own_on_the_wire() {
        let p = StoryPost { kind: "video".into(), photo: Some(video_pointer(5, 9000)), ..text(&uuid(1), 7) };
        let v = serde_json::to_value(Content::Story(StoryMessage::Post(p))).unwrap();
        assert_eq!((&v["kind"], &v["photo"]["kind"], &v["photo"]["duration_ms"]), (&json!("video"), &json!("video"), &json!(9000)));
        // Nothing that app would not have known beside the kind.
        let known = ["t", "a", "id", "kind", "text", "background", "link", "photo", "created_at", "audience"];
        assert!(v.as_object().unwrap().keys().all(|k| known.contains(&k.as_str())), "{v}");
        let mut q = StoryQuote { id: uuid(1), kind: "video".into(), text: None };
        assert!(sanitize_story_quote(&mut q));
    }

    #[tokio::test]
    async fn our_own_video() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            i.note_stories_supported(true)?;
            i.note_story_features(true, true)?;
            i.db.borrow().kv_set_json("public_story_rights", &(true, 86_400))?;
            let most = (MAX_STORY_VIDEO_MS + VIDEO_POST_SLACK_MS) as u32;
            let none = StoryVideoSource::default;
            // A text that is called a video, one that is too long, none, and one for everyone.
            let text = StoryVideoSource { data_base64: Some("aGVsbG8gd29ybGQ=".into()), ..none() };
            assert!(i.story_post(StoryPostRequest { video: Some(text), ..post("video", None, None, None) }).await.is_err());
            for bad in [video(most + 1, none()), post("video", None, None, None), StoryPostRequest { audience: Some("everyone".into()), ..video(9000, none()) }] {
                assert_eq!(i.story_post(bad).await.unwrap_err().code, ErrorCode::InvalidInput);
            }
            // One that is too large (zeros after the last box: cleaning takes them).
            let mut large = media_scrub::tests::video_lasting(9000);
            large.resize(MAX_STORY_VIDEO as usize + 1, 0);
            let large = StoryVideoSource { data_base64: Some(crypto::b64(large)), ..none() };
            let e = i.story_post(StoryPostRequest { video: Some(large), ..post("video", None, None, None) }).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::PayloadTooLarge);
            assert!(i.stories_feed()?.mine.is_empty());
            let left = std::fs::read_dir(i.attachment_dir()).map_or(0, |d| d.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("story-")).count());
            assert_eq!(left, 0, "what is refused is not kept");

            let Some(StoryPhotoSource { data_base64: Some(frame), .. }) = Some(png()) else { unreachable!() };
            let source = StoryVideoSource { width: Some(720), height: Some(1280), thumbnail: Some(format!("data:image/png;base64,{frame}")), ..none() };
            let s = i.story_post(StoryPostRequest { text: Some("the sea".into()), link: Some("https://example.org".into()), ..video(most, source) }).await?;
            assert_eq!((s.kind.as_str(), s.text.as_deref(), s.link.as_deref()), ("video", Some("the sea"), Some("https://example.org/")));
            let v = s.photo.unwrap();
            assert_eq!((v.duration_ms, v.width, v.height, v.download_state.as_str()), (Some(most as i64), Some(720), Some(1280), "done"));
            assert!(v.thumbnail.unwrap().starts_with("data:image/jpeg;base64,"));
            // Where it was filmed is not in what goes out.
            let file = PathBuf::from(v.local_path.unwrap());
            assert_eq!(file.extension().unwrap(), "mp4");
            let sent = i.read_media_file(&file).await?;
            assert!(!String::from_utf8_lossy(&sent).contains("SECRET"));

            // As if uploaded: it goes out with all a viewer needs, and is counted as a photo.
            let mut a = i.story_row(&s.id)?.unwrap().photo.unwrap();
            (a.cdn_id, a.key, a.digest) = (Some("abc".into()), Some("a2V5".into()), Some("ZA==".into()));
            let wire = photo_pointer(&a).unwrap();
            assert_eq!((wire.kind.as_str(), wire.duration_ms, wire.width, wire.thumbnail.is_some()), ("video", Some(most as i64), Some(720), true));
            i.db.borrow().conn.execute("UPDATE stories SET photo_json = ?2 WHERE id = ?1", params![s.id, serde_json::to_string(&a)?])?;
            i.publish_story(&s.id).await?;
            assert!(jobs(&i).iter().any(|j| matches!(j, Job::StoryReport { kind } if kind == "photo")));
            i.story_delete(&s.id)?;
            assert!(!file.exists());
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// A received video is looked at once it is here: what its author said of it is not believed.
    #[tokio::test]
    async fn a_received_video_is_what_its_bytes_say() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let clip = media_scrub::tests::video_lasting(12_000);
        // A real one, one that is longer than said, and no video at all.
        let files = [clip.clone(), media_scrub::tests::video_lasting(3_600_000), b"<html>not a video, whatever it is called</html>".to_vec()];
        let sealed: Vec<_> = files.iter().map(|f| crypto::encrypt_attachment(f)).collect();
        let pointers: Vec<AttachmentPointer> = files
            .iter()
            .zip(&sealed)
            .map(|(f, e)| AttachmentPointer { key: crypto::b64(e.key), digest: crypto::b64(e.digest), file_name: "../run.html".into(), ..video_pointer(f.len() as i64, 5000) })
            .collect();
        tokio::spawn(async move {
            for e in sealed {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                assert!(buf[..n].starts_with(b"GET /v1/attachments/abc123 "));
                sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", e.ciphertext.len()).as_bytes()).await.unwrap();
                sock.write_all(&e.ciphertext).await.unwrap();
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
            let ana = uuid(1);
            add_chat(&i, &ana, "a")?;
            let now = now_ms();
            for (n, p) in pointers.into_iter().enumerate() {
                let p = StoryPost { kind: "video".into(), photo: Some(p), ..text(&uuid(10 + n as u32), now) };
                i.on_story_message(&ana, StoryMessage::Post(p), now, now)?;
            }
            // Videos wait to be asked for, as in a chat.
            let f = i.stories_feed()?;
            assert!(f.authors[0].stories.iter().all(|s| s.kind == "video" && s.photo.as_ref().unwrap().download_state == "pending"));
            let v = i.story_download(&uuid(10)).await?.photo.unwrap();
            assert_eq!((v.duration_ms, v.download_state.as_str()), (Some(12_000), "done"));
            let path = PathBuf::from(v.local_path.unwrap());
            assert_eq!(path.file_name().unwrap().to_string_lossy(), format!("story-{}.mp4", uuid(10)));
            assert_eq!(i.read_media_file(&path).await?, clip);
            for n in [11, 12] {
                assert_eq!(i.story_download(&uuid(n)).await.unwrap_err().code, ErrorCode::InvalidInput);
                let p = i.story_row(&uuid(n))?.unwrap();
                assert_eq!((p.photo_state.as_deref(), p.photo_file), (Some("failed"), None));
            }
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    #[test]
    fn links_and_backgrounds() {
        for bad in ["", "example.org", "javascript:alert(1)", "file:///etc/passwd", "https://", "https://bank.example@evil.example/", "https://a b.org", "ftp://x.org"] {
            assert_eq!(clean_link(bad), None, "{bad}");
        }
        assert!(clean_link(&format!("https://x.org/{}", "a".repeat(MAX_STORY_LINK))).is_none());
        // Look-alike letters show as what they are.
        assert_eq!(clean_link("https://\u{0430}pple.com/").unwrap(), "https://xn--pple-43d.com/");
        assert_eq!(clean_background("#FFaa00").as_deref(), Some("#ffaa00"));
        assert!(["ffaa00", "#fff", "#gggggg", "#ffaa00;"].iter().all(|b| clean_background(b).is_none()));
    }

    #[test]
    fn the_server_keeps_it_no_longer_than_it_lasts() {
        let h = 3600 * 1000;
        let at = |age| ttl_seconds(&Content::Story(StoryMessage::Post(text(&uuid(1), 100 * h))), 100 * h + age).unwrap();
        // Whole hours, never more than a day, never less than an hour.
        assert_eq!((at(0), at(1), at(h + 1), at(24 * h), at(40 * h)), (86400, 86400, 23 * 3600, 3600, 3600));
        assert_eq!(ttl_seconds(&Content::Story(StoryMessage::Viewed { id: uuid(1) }), 0), Some(86400));
        assert_eq!(ttl_seconds(&Content::Data(DataMessage::default()), 0), None);
        // The outbox tells these jobs from the others by how they begin.
        let begins = |j: &Job| serde_json::to_string(j).unwrap().starts_with("{\"k\":\"story");
        assert!(begins(&Job::StoryPost { story_id: uuid(1) }));
        assert!(begins(&Job::StoryTo { story_id: uuid(1), account_id: uuid(2) }));
        assert!(begins(&Job::StoryReport { kind: "text".into() }));
        assert!(begins(&Job::StoryNote { account_id: uuid(2), content: Content::Story(StoryMessage::Unknown) }));
        assert!(!begins(&Job::Message { message_id: uuid(1) }) && !begins(&Job::RotateProfileKey));
    }

    #[tokio::test]
    async fn stories_of_contacts_only_and_until_they_end() {
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            let (ana, bob, stranger) = (uuid(1), uuid(2), uuid(3));
            add_chat(&i, &ana, "a")?;
            add_chat(&i, &bob, "b")?;
            i.set_blocked(&bob, true)?;
            let now = now_ms();
            let post = |from: &str, p: StoryPost| i.on_story_message(from, StoryMessage::Post(p), now, now);
            post(&ana, text(&uuid(10), now - 2000))?;
            post(&ana, text(&uuid(11), now - 1000))?;
            post(&ana, text(&uuid(11), now))?;
            post(&bob, text(&uuid(12), now))?;
            post(&stranger, text(&uuid(13), now))?;
            let f = i.stories_feed()?;
            assert_eq!((f.authors.len(), f.mine.len(), f.supported), (1, 0, false));
            assert_eq!(f.authors[0].stories.iter().map(|s| s.id.clone()).collect::<Vec<_>>(), [uuid(10), uuid(11)]);
            assert!(f.authors[0].has_new);

            // Nobody else's word takes a story away, and one that comes after its deletion stays out.
            i.on_story_message(&stranger, StoryMessage::Delete { id: uuid(10) }, now, now)?;
            add_chat(&i, &uuid(4), "d")?;
            i.on_story_message(&uuid(4), StoryMessage::Delete { id: uuid(10) }, now, now)?;
            assert_eq!(i.stories_feed()?.authors[0].stories.len(), 2);
            i.on_story_message(&ana, StoryMessage::Delete { id: uuid(10) }, now, now)?;
            i.on_story_message(&ana, StoryMessage::Delete { id: uuid(14) }, now, now)?;
            post(&ana, text(&uuid(14), now))?;
            post(&ana, text(&uuid(10), now))?;
            assert_eq!(i.stories_feed()?.authors[0].stories.len(), 1);

            // Seen: told to the author once, and only with read receipts on.
            i.story_mark_seen(&uuid(11))?;
            i.story_mark_seen(&uuid(11))?;
            let viewed = |i: &Inner| jobs(i).iter().filter(|j| matches!(j, Job::StoryNote { account_id, content: Content::Story(StoryMessage::Viewed { .. }) } if *account_id == uuid(1))).count();
            assert_eq!(viewed(&i), 1);
            assert!(!i.stories_feed()?.authors[0].has_new);
            let mut p = i.privacy()?;
            p.read_receipts = false;
            i.db.borrow().kv_set_json("privacy", &p)?;
            post(&ana, text(&uuid(15), now))?;
            i.story_mark_seen(&uuid(15))?;
            assert_eq!(viewed(&i), 1);
            assert!(i.story_like(&uuid(15), true)?.liked);
            assert!(i.story_viewers(&uuid(15)).await.is_err(), "not ours");

            // Not more than so many of one author.
            for n in 100..200 {
                post(&ana, text(&uuid(n), now))?;
            }
            assert_eq!(i.stories_feed()?.authors[0].stories.len(), MAX_ACTIVE_STORIES);

            // The end, with the photo; its file is not taken for a leftover before that.
            let file = i.story_photo_path("story-x.jpg");
            i.write_media_file(&file, vec![1, 2, 3]).await?;
            i.db.borrow().conn.execute("UPDATE stories SET photo_file = 'story-x.jpg' WHERE id = ?1", [uuid(11)])?;
            assert!(i.referenced_story_media()?.contains(&file));
            assert_eq!(i.expire_stories(now), Some(now - 1000 + STORY_LIFETIME_MS));
            assert!(file.exists());
            i.expire_stories(now - 1000 + STORY_LIFETIME_MS);
            assert!(!file.exists() && i.story_row(&uuid(11))?.is_none() && i.story_row(&uuid(15))?.is_some());
            // The emergency password takes them all at once.
            i.purge_ephemeral_messages()?;
            let left: i64 = i.db.borrow().conn.query_row("SELECT (SELECT COUNT(*) FROM stories) + (SELECT COUNT(*) FROM stories_deleted)", [], |r| r.get(0))?;
            assert_eq!(left, 0);
            Ok(())
        })
        .await
        .unwrap();
        assert!(!events.named("stories_changed").is_empty());
        core.shutdown().await;
    }

    #[tokio::test]
    async fn our_own_stories() {
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            let (ana, waiting, cara) = (uuid(1), uuid(2), uuid(3));
            for (n, a) in [&ana, &waiting, &cara].iter().enumerate() {
                add_chat(&i, a, &format!("c{n}"))?;
            }
            // `waiting` has not accepted us: we do not hold their profile key.
            i.db.borrow().conn.execute("UPDATE contacts SET profile_key = ?1 WHERE account_id IN (?2, ?3)", params![vec![7u8; 32], ana, cara])?;
            assert!(!i.stories_supported());
            assert_eq!(i.story_post(post("text", Some("hi"), None, None)).await.unwrap_err().code, ErrorCode::Forbidden);
            i.note_stories_supported(true)?;
            for bad in [
                post("text", Some("  "), None, None),
                post("text", Some(&"x".repeat(MAX_STORY_TEXT + 1)), None, None),
                post("text", Some("hi"), Some("javascript:1"), None),
                post("photo", Some("hi"), None, None),
                post("video", Some("hi"), None, Some(png())),
                StoryPostRequest { background: Some("red".into()), ..post("text", Some("hi"), None, None) },
            ] {
                assert_eq!(i.story_post(bad).await.unwrap_err().code, ErrorCode::InvalidInput);
            }
            assert!(i.story_post(post("photo", None, None, Some(StoryPhotoSource { path: None, data_base64: Some("aGVsbG8=".into()) }))).await.is_err());

            let s = i.story_post(post("text", Some("hello"), Some("https://example.org"), None)).await?;
            assert_eq!((s.state.as_deref(), s.link.as_deref(), s.views, s.is_me), (Some("sending"), Some("https://example.org/"), Some(0), true));
            assert_eq!(s.expires_at - s.created_at, STORY_LIFETIME_MS);
            assert_eq!(i.story_audience()?, [ana.clone(), cara.clone()]);
            i.publish_story(&s.id).await?;
            assert_eq!(i.stories_feed()?.mine[0].state.as_deref(), Some("sent"));
            let to: Vec<String> = jobs(&i).into_iter().filter_map(|j| if let Job::StoryTo { account_id, .. } = j { Some(account_id) } else { None }).collect();
            assert_eq!(to, [ME.to_string(), ana.clone(), cara.clone()]);
            // Blocked before its copy went: it does not go (nothing is sent in this test).
            i.set_blocked(&cara, true)?;
            i.deliver_story(&s.id, &cara).await?;

            // Who saw it. Anyone's word counts for themselves, about our own stories only.
            let now = now_ms();
            i.on_story_message(&ana, StoryMessage::Viewed { id: s.id.clone() }, now, now)?;
            i.on_story_message(&ana, StoryMessage::Like { id: s.id.clone(), liked: true }, now, now)?;
            i.on_story_message(&ana, StoryMessage::Like { id: s.id.clone(), liked: true }, now, now)?;
            i.on_story_message(&waiting, StoryMessage::Viewed { id: s.id.clone() }, now, now)?;
            i.on_story_message(&uuid(9), StoryMessage::Viewed { id: s.id.clone() }, now, now)?;
            i.on_story_message(&ana, StoryMessage::Viewed { id: uuid(77) }, now, now)?;
            let v = i.story_viewers(&s.id).await?;
            assert_eq!((v.views, v.likes, v.receipts, v.viewers.len()), (2, 1, true, 2));
            let mut p = i.privacy()?;
            p.read_receipts = false;
            i.db.borrow().kv_set_json("privacy", &p)?;
            let v = i.story_viewers(&s.id).await?;
            assert_eq!((v.views, v.likes, v.receipts, v.viewers.len()), (0, 1, false, 1));
            assert!(v.viewers[0].viewed_at.is_none() && v.viewers[0].account_id == ana);
            assert_eq!((i.stories_feed()?.mine[0].views, i.stories_feed()?.mine[0].likes), (Some(0), Some(1)));

            // A reply names it: what is kept is the story itself, not what the reply says of it.
            let claim = StoryQuote { id: s.id.clone(), kind: "photo".into(), text: Some("made up".into()) };
            i.store_received_story_quote(&uuid(50), "c0", &claim, false)?;
            let q = i.quoted_story(&uuid(50)).unwrap();
            assert_eq!((q.kind.as_str(), q.text.as_deref(), q.checked, q.available), ("text", Some("hello"), true, true));
            let gone = StoryQuote { id: uuid(78), ..claim };
            i.store_received_story_quote(&uuid(51), "c0", &gone, false)?;
            let q = i.quoted_story(&uuid(51)).unwrap();
            assert_eq!((q.text.as_deref(), q.checked, q.available), (Some("made up"), false, false));

            // Taken back: from everyone who still has it.
            let id = s.id.clone();
            i.story_delete(&s.id)?;
            let told: Vec<String> = jobs(&i)
                .into_iter()
                .filter_map(|j| match j {
                    Job::StoryNote { account_id, content: Content::Story(StoryMessage::Delete { id: d }) } if d == id => Some(account_id),
                    _ => None,
                })
                .collect();
            assert_eq!(told, [cara.clone(), ana.clone(), ME.to_string()], "cara when they were blocked");
            assert!(i.stories_feed()?.mine.is_empty() && i.story_delete(&s.id).is_err());
            assert!(!i.quoted_story(&uuid(50)).unwrap().available, "the reply still says what it answers");

            // A photo: cleaned, stored under its own name, erased with the story.
            let s = i.story_post(post("photo", Some("the lake"), None, Some(png()))).await?;
            let ph = s.photo.unwrap();
            assert_eq!((ph.width, ph.height, ph.download_state.as_str()), (Some(40), Some(30), "done"));
            let file = PathBuf::from(ph.local_path.unwrap());
            assert!(file.exists() && file.file_name().unwrap().to_string_lossy().starts_with("story-"));
            i.set_story_state(&s.id, "failed")?;
            assert_eq!(i.story_retry(&s.id)?.state.as_deref(), Some("sending"));
            assert!(i.story_retry(&s.id).is_err());
            i.story_delete(&s.id)?;
            assert!(!file.exists());

            for _ in 0..MAX_ACTIVE_STORIES {
                i.story_post(post("text", Some("again"), None, None)).await?;
            }
            assert!(i.story_post(post("text", Some("one more"), None, None)).await.is_err());
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(events.named("story_liked").len(), 1);
        core.shutdown().await;
    }

    /// Another author who uses the id of a story, before it comes or after, keeps it from nobody
    /// and changes nothing of it; ours least of all.
    #[tokio::test]
    async fn an_id_belongs_to_its_author() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            let (ana, eve) = (uuid(1), uuid(2));
            add_chat(&i, &ana, "a")?;
            add_chat(&i, &eve, "e")?;
            let now = now_ms();
            let say = |from: &str, m: StoryMessage| i.on_story_message(from, m, now, now);
            let said = |t: &str, id: &str| StoryMessage::Post(StoryPost { text: Some(t.into()), ..text(id, now) });
            // Eve first, then Ana; and the other way round.
            say(&eve, said("eve", &uuid(10)))?;
            say(&ana, said("ana", &uuid(10)))?;
            say(&ana, said("ana", &uuid(11)))?;
            say(&eve, said("eve", &uuid(11)))?;
            for id in [uuid(10), uuid(11)] {
                for (who, words) in [(&ana, "ana"), (&eve, "eve")] {
                    assert_eq!(i.story_by(who, &id)?.unwrap().text.as_deref(), Some(words));
                }
            }
            // What we tell Ana of hers has the id she gave it.
            let hers = i.story_by(&ana, &uuid(10))?.unwrap().id;
            assert_ne!(hers, uuid(10));
            assert!(i.story_like(&hers, true)?.liked);
            assert!(!i.story_by(&eve, &uuid(10))?.unwrap().liked);
            assert!(jobs(&i).iter().any(|j| matches!(j, Job::StoryNote { account_id, content: Content::Story(StoryMessage::Like { id, .. }) } if *account_id == ana && *id == uuid(10))));
            i.store_received_story_quote(&uuid(50), "a", &StoryQuote { id: uuid(10), kind: "text".into(), text: None }, true)?;
            let q = i.quoted_story(&uuid(50)).unwrap();
            assert_eq!((q.story_id.as_str(), q.text.as_deref(), q.available), (hers.as_str(), Some("ana"), true));
            assert_eq!(i.story_quote_of(&uuid(50)).unwrap().0.id, uuid(10));
            // Each takes back their own.
            say(&eve, StoryMessage::Delete { id: uuid(10) })?;
            assert!(i.story_by(&eve, &uuid(10))?.is_none() && i.story_by(&ana, &uuid(10))?.is_some());

            // Ours, posted on another of our devices: Eve, who got it, was faster.
            say(&eve, said("eve", &uuid(12)))?;
            say(ME, said("ours", &uuid(12)))?;
            say(ME, said("ours", &uuid(13)))?;
            say(&eve, said("eve", &uuid(13)))?;
            say(&eve, StoryMessage::Delete { id: uuid(13) })?;
            for id in [uuid(12), uuid(13)] {
                assert_eq!(i.story_by(ME, &id)?.map(|r| (r.outgoing, r.text)), Some((true, Some("ours".into()))));
                say(&ana, StoryMessage::Viewed { id: id.clone() })?;
                let ours = i.story_by(ME, &id)?.unwrap().id;
                assert_eq!(i.story_viewers(&ours).await?.views, 1);
            }
            i.story_delete(&i.story_by(ME, &uuid(12))?.unwrap().id)?;
            assert!(matches!(jobs(&i).last(), Some(Job::StoryNote { content: Content::Story(StoryMessage::Delete { id }), .. }) if *id == uuid(12)));
            assert!(i.story_by(&eve, &uuid(12))?.is_some());
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// Each copy has a time of its own on the envelope, the same when it goes again, and a request
    /// for one that could not be read is answered by it.
    #[tokio::test]
    async fn copies_of_a_story_have_nothing_in_common_outside() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            let (ana, bob) = (uuid(1), uuid(2));
            for a in [&ana, &bob] {
                add_chat(&i, a, a)?;
            }
            i.db.borrow().conn.execute("UPDATE contacts SET profile_key = ?1", [vec![7u8; 32]])?;
            i.note_stories_supported(true)?;
            i.note_story_features(false, true)?;
            let before = now_ms();
            let s = i.story_post(post("text", Some("hello"), None, None)).await?;
            i.publish_story(&s.id).await?;
            // The report waits, in the outbox.
            let (job, at): (String, i64) = i.db.borrow().conn.query_row("SELECT job, next_attempt_at FROM outbox ORDER BY id DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
            assert_eq!(job, "{\"k\":\"story_report\",\"kind\":\"text\"}");
            assert!(at >= before + if cfg!(feature = "insecure-test-hooks") { 1000 } else { 5 * 60_000 });

            let accounts = [ana.clone(), bob.clone(), ME.to_string()];
            let times: Vec<i64> = accounts.iter().map(|a| i.story_send_time(&s.id, a).unwrap()).collect();
            assert_eq!(times.iter().collect::<HashSet<_>>().len(), 3);
            assert!(times.iter().all(|t| *t != s.created_at && *t <= now_ms() && *t > before - SEND_TIME_SPREAD_MS));
            assert_eq!(i.story_send_time(&s.id, &ana)?, times[0]);

            let again = |i: &Inner, who: &str| jobs(i).iter().filter(|j| matches!(j, Job::StoryTo { account_id, .. } if account_id == who)).count();
            assert!(i.resend_story(&ana, 1, times[0])? && i.resend_story(ME, 2, times[2])?);
            assert!(!i.resend_story(&bob, 1, times[0])?, "not the copy they got");
            assert_eq!((again(&i, &ana), again(&i, &bob), again(&i, ME)), (2, 1, 2));

            // One that went out before the copies had times of their own.
            i.db.borrow().conn.execute("DELETE FROM story_sends", [])?;
            assert!(!i.resend_story(&uuid(3), 1, s.created_at)?, "it did not go to them");
            assert!(i.resend_story(&bob, 1, s.created_at)?);
            assert_eq!(i.story_send_time(&s.id, &bob)?, s.created_at, "they wait for that one");
            i.story_delete(&s.id)?;
            let left: i64 = i.db.borrow().conn.query_row("SELECT COUNT(*) FROM story_sends", [], |r| r.get(0))?;
            assert_eq!(left, 0);
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// Blocking someone takes our stories back from them, and only from them.
    #[tokio::test]
    async fn blocking_takes_stories_back() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            let (ana, bob) = (uuid(1), uuid(2));
            for a in [&ana, &bob] {
                add_chat(&i, a, a)?;
            }
            i.db.borrow().conn.execute("UPDATE contacts SET profile_key = ?1 WHERE account_id = ?2", params![vec![7u8; 32], ana])?;
            let now = now_ms();
            // From another of our devices: to Ana, to Bob, and to more people than are listed.
            for (n, audience) in [(10, Some(vec![ana.clone(), bob.clone()])), (11, Some(vec![bob.clone()])), (12, None)] {
                i.on_story_message(ME, StoryMessage::Post(StoryPost { audience, ..text(&uuid(n), now) }), now, now)?;
            }
            i.set_blocked(&ana, true)?;
            i.set_blocked(&ana, true)?;
            let told: Vec<(String, String)> = jobs(&i)
                .into_iter()
                .filter_map(|j| match j {
                    Job::StoryNote { account_id, content: Content::Story(StoryMessage::Delete { id }) } => Some((account_id, id)),
                    _ => None,
                })
                .collect();
            assert_eq!(told, [(ana.clone(), uuid(10)), (ana.clone(), uuid(12))]);
            assert_eq!(i.stories_feed()?.mine.len(), 3);
            assert_eq!(i.story_row(&uuid(10))?.unwrap().audience, Some(vec![bob]));
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// Stories stored by the version before are found by their author's id.
    #[test]
    fn stories_of_the_version_before() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.db");
        let db = crate::db::Db::create_at_version(&path, &[5u8; 32], 44).unwrap();
        db.conn.execute("INSERT INTO stories (id, author, outgoing, kind, created_at, expires_at) VALUES ('s', 'a', 0, 'text', 1, 2)", []).unwrap();
        drop(db);
        let db = crate::db::Db::open(&path, &[5u8; 32]).unwrap();
        let r = db.conn.query_row(&format!("SELECT {COLUMNS} FROM stories"), [], row_from).unwrap();
        assert_eq!((r.id.as_str(), r.wire_id.as_str()), ("s", "s"));
    }

    /// The operator turns stories on and off while the app runs: each reading of the server's
    /// info is followed, both ways, and told once.
    #[tokio::test]
    async fn the_servers_switch_is_followed_both_ways() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        // None: a server from before stories.
        let answers = [Some(true), Some(true), Some(false), Some(true), None];
        tokio::spawn(async move {
            for on in answers {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                assert!(buf[..n].starts_with(b"GET /v1/info "));
                let mut v = json!({ "name": "s", "version": "1", "registration_enabled": true, "max_attachment_bytes": 77, "max_devices": 6 });
                if let Some(on) = on {
                    v["stories_enabled"] = on.into();
                }
                let v = v.to_string();
                sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{v}", v.len()).as_bytes()).await.unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = core(dir.path());
        let seen = events.clone();
        core.run(move |i| async move {
            sign_in(&i)?;
            let s = i.session()?;
            *i.session.borrow_mut() = Some(Rc::new(crate::engine::Session {
                account: s.account.clone(),
                api: crate::api::ApiClient::new(&base, Some("t".into())),
                keys: crate::engine::AccountKeys::derive(&crate::engine::AccountSecret([1; 32]))?,
                registration_id: 1,
            }));
            let changes = || seen.named("stories_changed").len();
            assert_eq!(i.server_info_at.get(), 0);
            i.read_server_info().await?;
            assert!(i.stories_feed()?.supported && i.server_info_at.get() > 0);
            assert_eq!((changes(), i.max_attachment_bytes()), (1, 77));
            i.read_server_info().await?;
            assert_eq!(changes(), 1, "nothing changed");
            let posted = i.story_post(post("text", Some("hello"), None, None)).await?;

            // Off: told, nothing goes out, and what is here stays until it ends.
            let before = changes();
            i.read_server_info().await?;
            assert_eq!(changes(), before + 1);
            let f = i.stories_feed()?;
            assert_eq!((f.supported, i.stories_supported(), f.mine.len()), (false, false, 1));
            let refused = |e: CoreError| assert_eq!(e.code, ErrorCode::Forbidden);
            refused(i.story_post(post("text", Some("again"), None, None)).await.unwrap_err());
            refused(i.publish_story(&posted.id).await.unwrap_err());
            i.set_story_state(&posted.id, "failed")?;
            refused(i.story_retry(&posted.id).unwrap_err());

            // On again: the one that failed can go.
            i.read_server_info().await?;
            assert!(i.stories_feed()?.supported);
            assert_eq!(i.story_retry(&posted.id)?.state.as_deref(), Some("sending"));
            i.read_server_info().await?;
            assert!(!i.stories_supported(), "a server that says nothing of them has none");
            // The author still takes back what went out.
            i.set_story_state(&posted.id, "sent")?;
            i.story_delete(&posted.id)?;
            assert!(i.stories_feed()?.mine.is_empty());
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// Our story as another of our devices gets it: ours, with the people it went to.
    #[tokio::test]
    async fn a_story_posted_on_another_device() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            sign_in(&i)?;
            let now = now_ms();
            let p = StoryPost { audience: Some(vec![uuid(1), "not an id".into()]), ..text(&uuid(10), now) };
            i.on_story_message(ME, StoryMessage::Post(p), now, now)?;
            let f = i.stories_feed()?;
            assert!(f.authors.is_empty() && f.mine[0].is_me && f.mine[0].seen && f.mine[0].state.as_deref() == Some("sent"));
            i.story_delete(&uuid(10))?;
            assert_eq!(jobs(&i).len(), 2, "the one contact and our other devices");
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }
}
