//! Local encrypted database (SQLCipher).

use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;

const MIGRATIONS: &[&str] = &[r#"
CREATE TABLE kv (
    key   TEXT PRIMARY KEY,
    value BLOB NOT NULL
);

-- Signal protocol state ------------------------------------------------------
CREATE TABLE identities (
    account_id   TEXT PRIMARY KEY,
    identity_key BLOB NOT NULL,
    first_seen   INTEGER NOT NULL
);
CREATE TABLE sessions (
    account_id TEXT NOT NULL,
    device_id  INTEGER NOT NULL,
    record     BLOB NOT NULL,
    PRIMARY KEY (account_id, device_id)
);
CREATE TABLE prekeys (
    id     INTEGER PRIMARY KEY,
    record BLOB NOT NULL
);
CREATE TABLE signed_prekeys (
    id         INTEGER PRIMARY KEY,
    record     BLOB NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE kyber_prekeys (
    id          INTEGER PRIMARY KEY,
    record      BLOB NOT NULL,
    last_resort INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL
);
CREATE TABLE kyber_used (
    kyber_id  INTEGER NOT NULL,
    signed_id INTEGER NOT NULL,
    base_key  BLOB NOT NULL,
    PRIMARY KEY (kyber_id, signed_id, base_key)
);
CREATE TABLE sender_keys (
    account_id      TEXT NOT NULL,
    device_id       INTEGER NOT NULL,
    distribution_id TEXT NOT NULL,
    record          BLOB NOT NULL,
    PRIMARY KEY (account_id, device_id, distribution_id)
);
-- Devices that already received our sender key for a distribution id.
CREATE TABLE sender_key_shared (
    distribution_id TEXT NOT NULL,
    account_id      TEXT NOT NULL,
    device_id       INTEGER NOT NULL,
    PRIMARY KEY (distribution_id, account_id, device_id)
);

-- Application data --------------------------------------------------------------
CREATE TABLE contacts (
    account_id       TEXT PRIMARY KEY,
    number           TEXT NOT NULL DEFAULT '',
    profile_key      BLOB,
    profile_name     TEXT,
    about            TEXT,
    avatar_id        TEXT,
    avatar_key       BLOB,
    avatar_digest    BLOB,
    avatar_path      TEXT,
    local_name       TEXT,
    phone            TEXT,
    blocked          INTEGER NOT NULL DEFAULT 0,
    verified         INTEGER NOT NULL DEFAULT 0,
    is_contact       INTEGER NOT NULL DEFAULT 0,
    profile_fetched_at INTEGER NOT NULL DEFAULT 0,
    updated_at       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX contacts_number ON contacts(number);

CREATE TABLE conversations (
    id                   TEXT PRIMARY KEY,
    kind                 TEXT NOT NULL,
    peer_account_id      TEXT UNIQUE,
    group_id             TEXT UNIQUE,
    muted_until          INTEGER,
    archived             INTEGER NOT NULL DEFAULT 0,
    pinned               INTEGER NOT NULL DEFAULT 0,
    disappearing_seconds INTEGER NOT NULL DEFAULT 0,
    draft                TEXT,
    unread_count         INTEGER NOT NULL DEFAULT 0,
    last_message_id      TEXT,
    hidden               INTEGER NOT NULL DEFAULT 0,
    created_at           INTEGER NOT NULL,
    updated_at           INTEGER NOT NULL
);

CREATE TABLE groups (
    group_id        TEXT PRIMARY KEY,
    group_key       BLOB,
    revision        INTEGER NOT NULL DEFAULT 0,
    name            TEXT NOT NULL DEFAULT '',
    description     TEXT NOT NULL DEFAULT '',
    avatar_id       TEXT,
    avatar_key      BLOB,
    avatar_digest   BLOB,
    avatar_path     TEXT,
    only_admins_send INTEGER NOT NULL DEFAULT 0,
    only_admins_edit INTEGER NOT NULL DEFAULT 0,
    members_json    TEXT NOT NULL DEFAULT '[]',
    left_group      INTEGER NOT NULL DEFAULT 0,
    created_by      TEXT,
    created_at      INTEGER NOT NULL DEFAULT 0,
    distribution_id TEXT NOT NULL
);

CREATE TABLE messages (
    id                TEXT PRIMARY KEY,
    conversation_id   TEXT NOT NULL,
    sender_account_id TEXT NOT NULL,
    sender_device     INTEGER NOT NULL DEFAULT 0,
    outgoing          INTEGER NOT NULL,
    kind              TEXT NOT NULL,
    body              TEXT,
    attachments_json  TEXT NOT NULL DEFAULT '[]',
    location_json     TEXT,
    reply_to_id       TEXT,
    forwarded         INTEGER NOT NULL DEFAULT 0,
    status            TEXT NOT NULL,
    sent_at           INTEGER NOT NULL,
    received_at       INTEGER NOT NULL,
    edited_at         INTEGER,
    deleted           INTEGER NOT NULL DEFAULT 0,
    expires_in        INTEGER NOT NULL DEFAULT 0,
    expires_at        INTEGER,
    system_json       TEXT,
    read_local        INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX messages_conv_sent ON messages(conversation_id, sent_at);
CREATE INDEX messages_expires ON messages(expires_at) WHERE expires_at IS NOT NULL;

CREATE TABLE reactions (
    message_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    emoji      TEXT NOT NULL,
    ts         INTEGER NOT NULL,
    PRIMARY KEY (message_id, account_id)
);

CREATE TABLE receipts (
    message_id   TEXT NOT NULL,
    account_id   TEXT NOT NULL,
    delivered_at INTEGER,
    read_at      INTEGER,
    PRIMARY KEY (message_id, account_id)
);

-- Logical ids of vault records that must be (re)uploaded.
CREATE TABLE vault_dirty (
    logical_id TEXT PRIMARY KEY
);

CREATE TABLE outbox (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    job             TEXT NOT NULL,
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL
);
"#, r#"
-- Shared contact cards (JSON array of SharedContact).
ALTER TABLE messages ADD COLUMN contacts_json TEXT;
"#, r#"
-- Group rules (see GroupSettings).
ALTER TABLE groups ADD COLUMN disappearing_seconds INTEGER NOT NULL DEFAULT 0;
ALTER TABLE groups ADD COLUMN hide_members INTEGER NOT NULL DEFAULT 0;
ALTER TABLE groups ADD COLUMN member_names TEXT NOT NULL DEFAULT 'number';
"#, r#"
-- @mentions (JSON array of Mention).
ALTER TABLE messages ADD COLUMN mentions_json TEXT;
"#, r#"
-- Groups we are still in were hidden by "delete chat" in older versions: bring them back.
UPDATE conversations SET hidden = 0
 WHERE group_id IN (SELECT group_id FROM groups WHERE left_group = 0);
"#, r#"
-- Pinned and starred messages (this device only; see engine/marks.rs).
CREATE TABLE message_marks (
    message_id      TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    pinned_at       INTEGER,
    pinned_until    INTEGER,
    starred_until   INTEGER
);
CREATE INDEX message_marks_conv ON message_marks(conversation_id);
"#, r#"
-- Group invite links (see engine/invites.rs).
ALTER TABLE groups ADD COLUMN invite_secret TEXT;
ALTER TABLE groups ADD COLUMN invite_on INTEGER NOT NULL DEFAULT 0;
ALTER TABLE groups ADD COLUMN invite_approval INTEGER NOT NULL DEFAULT 0;
ALTER TABLE groups ADD COLUMN join_requests INTEGER NOT NULL DEFAULT 0;
"#, r#"
-- 8: message requests (see engine/requests.rs). Existing conversations count as accepted;
-- new ones are inserted with an explicit value.
ALTER TABLE conversations ADD COLUMN accepted INTEGER NOT NULL DEFAULT 1;
"#, r#"
-- 9: edit history (see engine/edits.rs): earlier versions of an edited message, as a JSON
-- array of EditVersion. A column, not a table: it goes wherever the message goes (deletion,
-- delete-for-everyone, expiry, temporary mode's in-memory tables).
ALTER TABLE messages ADD COLUMN edit_history_json TEXT;
"#, r#"
-- 10: view-once media (see engine/view_once.rs): 0 = normal message, 1 = view-once not opened
-- yet, 2 = opened (received: by us; sent: by the recipient), 3 = expired unopened.
ALTER TABLE messages ADD COLUMN view_once INTEGER NOT NULL DEFAULT 0;
"#, r#"
-- 11: why an outgoing message is still pending or failed (engine/send.rs): "no_devices" (the
-- recipient has no device right now; it is retried) or "account_gone" (deleted account).
ALTER TABLE messages ADD COLUMN status_reason TEXT;
"#, r#"
-- 12: a direct chat we accepted (or that counted as accepted) stays accepted for that person
-- after the conversation is deleted (engine/requests.rs): writing again is not a new request.
ALTER TABLE contacts ADD COLUMN chat_accepted INTEGER NOT NULL DEFAULT 0;
"#, r#"
-- 13: the disappearing timer of a deleted direct chat, applied again when a chat with that person
-- starts (engine/conversations.rs): it stays until the user changes it. NULL: none kept.
ALTER TABLE contacts ADD COLUMN chat_timer INTEGER;
"#, r#"
-- 14: messages are listed in arrival order (received_at, engine/messages.rs get_messages).
CREATE INDEX messages_conv_received ON messages(conversation_id, received_at);
"#, r#"
-- 15: call history entries in chats with disappearing messages disappear like the messages
-- (engine/calls.rs record_call_message). Entries recorded before that never got a deadline:
-- they get the chat's timer from when the call happened, so old ones go at the next expiry run.
UPDATE messages
   SET expires_in = (SELECT c.disappearing_seconds FROM conversations c WHERE c.id = messages.conversation_id),
       expires_at = sent_at + 1000 * (SELECT c.disappearing_seconds FROM conversations c WHERE c.id = messages.conversation_id)
 WHERE kind = 'system' AND expires_at IS NULL
   AND json_extract(system_json, '$.type') = 'call'
   AND (SELECT c.disappearing_seconds FROM conversations c WHERE c.id = messages.conversation_id) > 0;
"#, r#"
-- 16: the newest version of every vault record this device wrote or applied (engine/vault.rs).
-- The server stores the vault and could hand out an older copy of a record: a copy below the
-- version kept here is refused. `applied = 0`: a version another device vouched for when it
-- linked this one, not received yet. `lid`: the logical id, to upload the record again.
CREATE TABLE vault_versions (
    record_id TEXT PRIMARY KEY,
    n         INTEGER NOT NULL,
    d         INTEGER NOT NULL,
    lid       TEXT,
    applied   INTEGER NOT NULL DEFAULT 1
);
"#, r#"
-- 17: statements signed by the operator (engine/operator.rs). `official`: the label of the
-- contact's official badge, verified on this device (derived: never in the vault). `notices`:
-- the operator's notices, by the server's id, for this device only.
ALTER TABLE contacts ADD COLUMN official TEXT;
CREATE TABLE notices (
    id          INTEGER PRIMARY KEY,
    title       TEXT NOT NULL,
    body        TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    received_at INTEGER NOT NULL,
    read        INTEGER NOT NULL DEFAULT 0
);
"#, r#"
-- 18: bots (engine/bots.rs). A bot is the peer of a direct conversation; this row marks it
-- as one and keeps what the server says about it. state: 'none' | 'active' | 'stopped'
-- (whether the bot may write to us; the server enforces it). Derived from the server: never
-- in the vault.
CREATE TABLE bots (
    account_id    TEXT PRIMARY KEY,
    username      TEXT NOT NULL,
    name          TEXT NOT NULL,
    about         TEXT NOT NULL DEFAULT '',
    commands_json TEXT NOT NULL DEFAULT '[]',
    state         TEXT NOT NULL DEFAULT 'none',
    mine          INTEGER NOT NULL DEFAULT 0,
    deleted       INTEGER NOT NULL DEFAULT 0,
    fetched_at    INTEGER NOT NULL DEFAULT 0
);
"#, r#"
-- 19: the buttons under a bot's message (engine/bots.rs), as rows of {text, data | url}.
CREATE TABLE bot_buttons (
    message_id TEXT PRIMARY KEY,
    json       TEXT NOT NULL
);
"#, r#"
-- 20: scheduled conferences (engine/conferences.rs): the conference of a group (a JSON
-- ConferenceMeta from the group's encrypted metadata), or NULL for an ordinary group.
ALTER TABLE groups ADD COLUMN conference_json TEXT;
"#, r#"
-- 21: the alias of ours through which this person found us (engine/aliases.rs), as their
-- first messages said; NULL when they reached us some other way.
ALTER TABLE contacts ADD COLUMN via_alias TEXT;
"#, r#"
-- 22: the other direction: the alias of theirs through which we found this person, and the
-- display name they gave that alias (engine/aliases.rs). It names them here until we give
-- them a name of our own; NULL when we reached them some other way.
ALTER TABLE contacts ADD COLUMN found_alias TEXT;
ALTER TABLE contacts ADD COLUMN found_alias_name TEXT;
"#, r#"
-- 23: the virtual assistant (engine/assistant). `assistant`: "reply" | "notice" when the
-- message was written by an assistant (ours: outgoing; the peer's: incoming), as the
-- encrypted message says. `wants_human`: the sender asked for a person. `assistant_meta`:
-- local only, on our assistant's replies (JSON AssistantMeta). `assistant_json`: our
-- assistant's state in the conversation (JSON ConvState); goes wherever the row goes.
ALTER TABLE messages ADD COLUMN assistant TEXT;
ALTER TABLE messages ADD COLUMN wants_human INTEGER NOT NULL DEFAULT 0;
ALTER TABLE messages ADD COLUMN assistant_meta TEXT;
ALTER TABLE conversations ADD COLUMN assistant_json TEXT;
"#, r#"
-- 24: structured requests (engine/prompts.rs): the request of a message (a JSON Prompt), its
-- state ("open" | "answered" | "cancelled"; "expired" is worked out from the request's
-- deadline) and the answer given (a JSON PromptAnswerView).
CREATE TABLE prompts (
    message_id  TEXT PRIMARY KEY,
    json        TEXT NOT NULL,
    state       TEXT NOT NULL DEFAULT 'open',
    answer_json TEXT,
    closed_at   INTEGER
);
CREATE TRIGGER prompts_message_gone AFTER DELETE ON messages
BEGIN
    DELETE FROM prompts WHERE message_id = OLD.id;
END;
"#, r#"
-- 25: sessions in direct conversations (engine/sessions.rs). `messages.session_id`: the
-- session a message belongs to (NULL: none; with sessions on, such messages belong to the
-- legacy session). `chat_sessions`: our own sessions of a conversation. `peer_sessions`:
-- sessions the peer keeps in our conversation (we only see their ids and titles).
ALTER TABLE messages ADD COLUMN session_id TEXT;
CREATE INDEX messages_session ON messages (conversation_id, session_id, received_at);
ALTER TABLE conversations ADD COLUMN sessions_enabled INTEGER NOT NULL DEFAULT 0;
ALTER TABLE conversations ADD COLUMN session_current TEXT;
-- When sessions were last turned off here (ms); NULL: never.
ALTER TABLE conversations ADD COLUMN sessions_off_at INTEGER;
-- Last change of `sessions_enabled` / `session_current` (ms), for syncing our devices.
ALTER TABLE conversations ADD COLUMN sessions_changed_at INTEGER NOT NULL DEFAULT 0;
CREATE TABLE chat_sessions (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    title           TEXT NOT NULL DEFAULT '',
    title_source    TEXT NOT NULL DEFAULT 'auto',
    pinned          INTEGER NOT NULL DEFAULT 0,
    legacy          INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    changed_at      INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX chat_sessions_conversation ON chat_sessions (conversation_id);
CREATE TABLE peer_sessions (
    conversation_id  TEXT NOT NULL,
    session_id       TEXT NOT NULL,
    title            TEXT NOT NULL DEFAULT '',
    first_message_id TEXT,
    PRIMARY KEY (conversation_id, session_id)
);
CREATE TRIGGER sessions_conversation_gone AFTER DELETE ON conversations
BEGIN
    DELETE FROM chat_sessions WHERE conversation_id = OLD.id;
    DELETE FROM peer_sessions WHERE conversation_id = OLD.id;
END;
"#, r#"
-- 26: the "/" commands an agent (the peer of a direct conversation) offers there, as a JSON
-- list of {command, description} (engine/agent_control.rs); NULL: none.
ALTER TABLE conversations ADD COLUMN agent_commands_json TEXT;
"#, r#"
-- 27: deleted sessions (engine/sessions.rs `session_delete`). A deleted session keeps its row
-- as a tombstone (`deleted` = 1) so that no older state from another device brings it back;
-- the legacy session is never deleted, its messages are (`cleared_at`: up to when, ms).
ALTER TABLE chat_sessions ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0;
ALTER TABLE chat_sessions ADD COLUMN cleared_at INTEGER NOT NULL DEFAULT 0;
"#, r#"
-- 28: how a contact's key came to be trusted (engine/trust.rs): a JSON TrustOrigin
-- ({"kind": "scanned" | "compared" | "introduced" | "server", "by", "at"}); NULL: never said.
ALTER TABLE contacts ADD COLUMN trust_origin TEXT;
"#, r#"
-- 29: polls (engine/polls.rs). `polls`: the poll of a message (a JSON Poll), or, with `json`
-- NULL, a placeholder for votes that arrived before their poll (kept a week at most).
-- `poll_votes`: every vote and close received, one row per message (`vote_id` = its message
-- id, "close:<id>" for a close; `voted_at`: the sender's clock, ms; `options_json`: the
-- chosen option ids, [] = vote withdrawn). The current votes and whether the poll is closed
-- are worked out from these rows alone (engine/polls.rs `tally`), whatever order they came in.
CREATE TABLE polls (
    message_id      TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    json            TEXT,
    created_at      INTEGER NOT NULL
);
CREATE TABLE poll_votes (
    poll_id      TEXT NOT NULL,
    account_id   TEXT NOT NULL,
    vote_id      TEXT NOT NULL,
    voted_at     INTEGER NOT NULL,
    options_json TEXT NOT NULL,
    PRIMARY KEY (poll_id, account_id, vote_id)
);
CREATE TRIGGER polls_message_gone AFTER DELETE ON messages
BEGIN
    DELETE FROM polls WHERE message_id = OLD.id;
    DELETE FROM poll_votes WHERE poll_id = OLD.id;
END;
-- Deleted for everyone by a group admin (engine/receive.rs): the admin's account id.
ALTER TABLE messages ADD COLUMN deleted_by TEXT;
"#, r#"
-- 30: view-once texts (engine/view_once.rs) keep their text in `body` until opened and closed.
-- `visible_for`: seconds a view-once message stays visible once opened (0: until it is closed).
ALTER TABLE messages ADD COLUMN visible_for INTEGER NOT NULL DEFAULT 0;
-- Screenshot notices (engine/screen_capture.rs): whether a screenshot of disappearing
-- messages in this chat is announced to its members (view-once messages: always).
ALTER TABLE conversations ADD COLUMN screenshot_notices INTEGER NOT NULL DEFAULT 1;
"#, r#"
-- 31: live locations (engine/live_location.rs). One row per live location message; its latest
-- position is the message's own `location_json` (older positions are never kept). `until`: when
-- it ends by itself (the sender's clock); `last_at`/`last_id`: the sender's timestamp and the
-- message id of the latest position applied (updates are ordered by them); `ended_at`: when it
-- ended (stopped, or `until` passed); `keep_last`: the sender left the last position in the
-- chat. `pending`: a stop that arrived before its live location (`until` 0), dropped after a
-- day. `sent_*`: on the sharer's device, the last position sent (throttling).
CREATE TABLE live_locations (
    message_id      TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL,
    sender          TEXT NOT NULL,
    sender_device   INTEGER NOT NULL DEFAULT 0,
    until           INTEGER NOT NULL,
    last_at         INTEGER NOT NULL DEFAULT 0,
    last_id         TEXT NOT NULL DEFAULT '',
    accuracy        REAL,
    ended_at        INTEGER,
    keep_last       INTEGER NOT NULL DEFAULT 0,
    pending         INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL,
    sent_lat        REAL,
    sent_lng        REAL,
    sent_local_at   INTEGER
);
CREATE TRIGGER live_locations_message_gone AFTER DELETE ON messages
BEGIN
    DELETE FROM live_locations WHERE message_id = OLD.id;
END;
"#, r#"
-- 32: public groups (engine/invites.rs): the name (@name) under which the group's admins
-- published its invite link, as the server reports it; NULL for a private group.
ALTER TABLE groups ADD COLUMN public_name TEXT;
"#, r#"
-- 33: scheduled messages (engine/scheduled.rs), kept on the device that scheduled them until
-- they are sent. `payload_json`: the request without its attachments; `attachments_json`: the
-- attachments already stored (StoredAttachment list) under the id the message will have.
-- `error`: why it could not go when due (it then waits for the user).
CREATE TABLE scheduled_messages (
    id               TEXT PRIMARY KEY,
    conversation_id  TEXT NOT NULL,
    send_at          INTEGER NOT NULL,
    payload_json     TEXT NOT NULL,
    attachments_json TEXT NOT NULL DEFAULT '[]',
    error            TEXT,
    created_at       INTEGER NOT NULL
);
CREATE INDEX scheduled_messages_conversation ON scheduled_messages (conversation_id, send_at);
"#, r#"
-- 34: the call log (engine/call_log.rs) is read from the call entries of every chat, newest
-- first; the expression is the one of its query.
CREATE INDEX messages_calls ON messages(sent_at)
 WHERE kind = 'system' AND json_extract(system_json, '$.type') IN ('call', 'group_call');
"#, r#"
-- 35: group admin tools (engine/group_admin.rs). Member labels: one row per member that has
-- (or had) one; an empty label is a removal kept for ordering (`set_at`, the setter's clock).
-- `labels_admins_only`: only admins set labels (else every member sets their own), as of
-- `labels_rule_at`. `ended_by` / `ended_at`: an admin ended the group for good.
CREATE TABLE group_labels (
    group_id   TEXT NOT NULL,
    account_id TEXT NOT NULL,
    label      TEXT NOT NULL,
    set_by     TEXT NOT NULL,
    set_at     INTEGER NOT NULL,
    PRIMARY KEY (group_id, account_id)
);
ALTER TABLE groups ADD COLUMN labels_admins_only INTEGER NOT NULL DEFAULT 0;
ALTER TABLE groups ADD COLUMN labels_rule_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE groups ADD COLUMN ended_by TEXT;
ALTER TABLE groups ADD COLUMN ended_at INTEGER;
"#, r#"
-- 36: private replies (engine/private_replies.rs): the group of the message a direct message
-- quotes, and the quoted text it carried (shown when that message is not here).
CREATE TABLE private_quotes (
    message_id TEXT PRIMARY KEY,
    group_id   TEXT NOT NULL,
    quote_text TEXT
);
CREATE TRIGGER private_quotes_message_gone AFTER DELETE ON messages BEGIN
    DELETE FROM private_quotes WHERE message_id = OLD.id;
END;
"#, r#"
-- 37: the video of an operator notice (engine/operator.rs), verified like its text: what the
-- operator signed about the file. All NULL without one. Where the file is follows from the id.
ALTER TABLE notices ADD COLUMN media_sha256 TEXT;
ALTER TABLE notices ADD COLUMN media_size INTEGER;
ALTER TABLE notices ADD COLUMN media_mime TEXT;
"#, r#"
-- 38: whether the server was told that a notice was read here (engine/operator.rs). Notices read
-- before this version are reported once.
ALTER TABLE notices ADD COLUMN read_reported INTEGER NOT NULL DEFAULT 0;
"#, r#"
-- 39: chats marked as unread by hand (engine/mark_unread.rs) and when that last changed (0:
-- never), so that the latest change of any of our devices wins.
ALTER TABLE conversations ADD COLUMN marked_unread INTEGER NOT NULL DEFAULT 0;
ALTER TABLE conversations ADD COLUMN marked_unread_at INTEGER NOT NULL DEFAULT 0;
"#, r#"
-- 40: messages sent without sound (content.rs `DataMessage::silent`).
ALTER TABLE messages ADD COLUMN silent INTEGER NOT NULL DEFAULT 0;
"#, r#"
-- 41: messages straight between phones (engine/nearby.rs). `messages.nearby`: it came or went
-- that way. `outbox.nearby`: 0 not yet, 1 the recipient's device has it, 2 left to the server.
-- `nearby_seen`: what came over a link, to drop the server's copy; `change` and `target` say
-- what an edit, a reaction... changed. The rows outlive the messages (deleted, disappeared):
-- `id` and `target` are hashes of the messages' ids.
ALTER TABLE messages ADD COLUMN nearby INTEGER NOT NULL DEFAULT 0;
ALTER TABLE outbox ADD COLUMN nearby INTEGER NOT NULL DEFAULT 0;
CREATE TABLE nearby_seen (
    sender TEXT NOT NULL,
    id BLOB NOT NULL,
    change TEXT,
    target BLOB,
    sent_at INTEGER NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (sender, id)
);
"#, r#"
-- 42: mentions of everyone in a group (engine/everyone.rs). `everyone_json`: the words of the
-- text (a JSON EveryoneMention), only from a sender who was an admin; `everyone_alert`: it
-- gets through a muted chat (not when another one came shortly before).
ALTER TABLE messages ADD COLUMN everyone_json TEXT;
ALTER TABLE messages ADD COLUMN everyone_alert INTEGER NOT NULL DEFAULT 0;
-- The replies to a message, shown again when it arrives or goes (engine/messages.rs).
CREATE INDEX messages_reply_to ON messages (reply_to_id) WHERE reply_to_id IS NOT NULL;
"#, r#"
-- 43: stories (engine/stories.rs), ours and our contacts', kept until `expires_at`. `photo_json`
-- describes the photo (its key included), `photo_file` is its name in the media folder.
-- `audience_json`: the accounts a story of ours went to.
CREATE TABLE stories (
    id            TEXT PRIMARY KEY,
    author        TEXT NOT NULL,
    outgoing      INTEGER NOT NULL,
    kind          TEXT NOT NULL,
    text          TEXT,
    background    TEXT,
    link          TEXT,
    photo_json    TEXT,
    photo_file    TEXT,
    photo_state   TEXT,
    created_at    INTEGER NOT NULL,
    expires_at    INTEGER NOT NULL,
    seen_at       INTEGER,
    liked         INTEGER NOT NULL DEFAULT 0,
    state         TEXT,
    audience_json TEXT
);
CREATE INDEX stories_expiry ON stories (expires_at);
-- Who saw or liked a story of ours.
CREATE TABLE story_viewers (
    story_id   TEXT NOT NULL,
    account_id TEXT NOT NULL,
    viewed_at  INTEGER,
    liked_at   INTEGER,
    PRIMARY KEY (story_id, account_id)
);
CREATE TRIGGER story_viewers_story_gone AFTER DELETE ON stories BEGIN
    DELETE FROM story_viewers WHERE story_id = OLD.id;
END;
-- Stories taken back by their author, kept until the story would have ended anyway: a copy
-- that comes after its deletion is dropped.
CREATE TABLE stories_deleted (
    author     TEXT NOT NULL,
    id         TEXT NOT NULL,
    until      INTEGER NOT NULL,
    PRIMARY KEY (author, id)
);
-- The story a direct message answers. `checked`: the story was here, written by the person of
-- that chat or by us as the message says.
CREATE TABLE story_quotes (
    message_id TEXT PRIMARY KEY,
    story_id   TEXT NOT NULL,
    kind       TEXT NOT NULL,
    quote_text TEXT,
    checked    INTEGER NOT NULL
);
CREATE TRIGGER story_quotes_message_gone AFTER DELETE ON messages BEGIN
    DELETE FROM story_quotes WHERE message_id = OLD.id;
END;
"#, r#"
-- 44: public stories (engine/public_stories.rs). `public_views`: how many accounts saw one of
-- ours, as the server counts them.
ALTER TABLE stories ADD COLUMN public INTEGER NOT NULL DEFAULT 0;
ALTER TABLE stories ADD COLUMN public_views INTEGER NOT NULL DEFAULT 0;
"#, r#"
-- 45: `stories.id` names a story on this device only; `wire_id` is the id its author gave it, and
-- belongs to that author: another author's story may have the same one.
ALTER TABLE stories ADD COLUMN wire_id TEXT;
UPDATE stories SET wire_id = id;
CREATE UNIQUE INDEX stories_author ON stories (author, wire_id);
-- The author of the story, when it was here; `story_id` is its `wire_id`.
ALTER TABLE story_quotes ADD COLUMN author TEXT;
-- The time on the envelope of our story to each account: another one for each, so that they do
-- not show that they belong together. A request to send it again names it.
CREATE TABLE story_sends (
    story_id   TEXT NOT NULL,
    account_id TEXT NOT NULL,
    sent_at    INTEGER NOT NULL,
    PRIMARY KEY (story_id, account_id)
);
CREATE TRIGGER story_sends_story_gone AFTER DELETE ON stories BEGIN
    DELETE FROM story_sends WHERE story_id = OLD.id;
END;
"#];

pub struct Db {
    pub conn: Connection,
}

impl Db {
    /// Opens (or creates) the encrypted database with a 32-byte key.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open(path: &Path, key: &[u8; 32]) -> Result<Self> {
        Self::owner_only(path);
        let conn = Connection::open(path)?;
        // Wipe SQLCipher's buffers on free and keep key material out of swap.
        conn.execute_batch("PRAGMA cipher_memory_security = ON;")?;
        conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", hex::encode(key)))?;
        Self::init(conn)
    }

    /// The database file belongs to its owner only: created so when it is not there (SQLite
    /// gives the WAL and its index the modes of the database), tightened when an older version
    /// left it readable by others. An existing file is never opened here: closing a descriptor
    /// on it would drop the locks of a connection this process already has.
    #[cfg(not(target_arch = "wasm32"))]
    fn owner_only(path: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let _ = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path);
        }
        for suffix in ["", "-wal", "-shm"] {
            let mut p = path.as_os_str().to_os_string();
            p.push(suffix);
            crate::platform::restrict_to_owner(Path::new(&p));
        }
    }

    /// Tests of upgrades: a database as an older version of the app left it, with only the
    /// first `version` migrations applied (version 32 is the app 0.2.23).
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn create_at_version(path: &Path, key: &[u8; 32], version: usize) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", hex::encode(key)))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; CREATE TABLE schema_version (v INTEGER NOT NULL);")?;
        for m in &MIGRATIONS[..version] {
            conn.execute_batch(m)?;
        }
        conn.execute("INSERT INTO schema_version (v) VALUES (?1)", params![version as i64])?;
        Ok(Self { conn })
    }

    /// The schema version this build migrates to.
    #[cfg(test)]
    pub(crate) fn latest_version() -> usize {
        MIGRATIONS.len()
    }

    /// Whether this database lives only in memory (nothing on disk).
    pub fn is_memory(&self) -> bool {
        self.conn.path().is_none_or(|p| p.is_empty() || p == ":memory:")
    }

    /// Writes this (in-memory) database to `path`, encrypted with `key` from the first byte:
    /// nothing is ever stored unencrypted or under another key.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn export_to(&self, path: &Path, key: &[u8; 32]) -> Result<()> {
        Self::owner_only(path);
        let p = path.to_string_lossy().replace('\'', "''");
        self.conn.execute_batch(&format!(
            "ATTACH DATABASE '{p}' AS enc KEY \"x'{}'\"; SELECT sqlcipher_export('enc'); DETACH DATABASE enc;",
            hex::encode(key)
        ))?;
        Ok(())
    }

    /// Re-encrypts the whole database file with a new key (SQLCipher rekey).
    pub fn rekey(&self, key: &[u8; 32]) -> Result<()> {
        // Rekeying rewrites every page; fold the WAL in first so no page is left behind
        // under the old key.
        self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        self.conn.execute_batch(&format!("PRAGMA rekey = \"x'{}'\";", hex::encode(key)))?;
        self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    /// Re-encrypts the open database with `new`, for a caller that keeps both keys on disk
    /// until this returns Ok (engine/local_lock.rs). The rewrite is one SQLite transaction: a
    /// crash leaves the file entirely under `old` or, once committed, entirely under `new`.
    ///
    /// Ok: every page is under `new` in the database file itself, flushed, and `new` was tried.
    /// Err(true): under `new` too, but part of it may still sit in the WAL (both keys must be
    /// kept). Err(false): nothing changed, still under `old`; this connection must not be used
    /// any more (SQLCipher may keep the new key for writing after a failed rekey).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn rekey_checked(&self, path: &Path, new: &[u8; 32]) -> std::result::Result<(), bool> {
        // A commit must be on the disk before the old key can be dropped.
        let _ = self.conn.execute_batch("PRAGMA synchronous = FULL;");
        // The pragma does not report a failed rewrite: what counts is what opens the file.
        let _ = self.rekey(new);
        if Self::open(path, new).is_err() {
            return Err(false);
        }
        let busy = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0));
        let _ = self.conn.execute_batch("PRAGMA synchronous = NORMAL;");
        if matches!(busy, Ok(0)) {
            Ok(())
        } else {
            Err(true)
        }
    }

    /// In-memory database: before the local data is locked with the password (nothing is
    /// written to disk until then), while locked, and in tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    /// Browser: the file on OPFS through SQLite3MultipleCiphers (platform/web), in the
    /// SQLCipher 4 format with the same raw 32-byte key as on the desktop.
    #[cfg(target_arch = "wasm32")]
    fn open_keyed(path: &Path, key: &[u8; 32]) -> Result<Connection> {
        use rusqlite::OpenFlags;
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags_and_vfs(path, flags, crate::platform::web::ENCRYPTED_VFS)?;
        conn.execute_batch(&format!("PRAGMA cipher = 'sqlcipher'; PRAGMA legacy = 4; PRAGMA key = \"x'{}'\";", hex::encode(key)))?;
        // A wrong key shows only when the first page is read.
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))?;
        Ok(conn)
    }

    #[cfg(target_arch = "wasm32")]
    pub fn open(path: &Path, key: &[u8; 32]) -> Result<Self> {
        Self::init(Self::open_keyed(path, key)?)
    }

    /// Browser version of the export (SQLite3MultipleCiphers has no `sqlcipher_export`): the
    /// schema and every row are copied into a new database encrypted with `key` from its first
    /// page; triggers last, so that copying fires none.
    #[cfg(target_arch = "wasm32")]
    pub fn export_to(&self, path: &Path, key: &[u8; 32]) -> Result<()> {
        use rusqlite::types::Value;
        let dest = Self::open_keyed(path, key)?;
        let items: Vec<(String, String, String)> = {
            let mut st = self.conn.prepare(
                "SELECT type, name, sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'
                 ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'index' THEN 1 ELSE 2 END, rowid",
            )?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let tx = dest.unchecked_transaction()?;
        let copy = |table: &str| -> Result<()> {
            let quoted = format!("\"{}\"", table.replace('"', "\"\""));
            let mut src = self.conn.prepare(&format!("SELECT * FROM {quoted}"))?;
            let n = src.column_count();
            if n == 0 {
                return Ok(());
            }
            let marks = vec!["?"; n].join(", ");
            let mut ins = tx.prepare(&format!("INSERT INTO {quoted} VALUES ({marks})"))?;
            let mut rows = src.query([])?;
            while let Some(row) = rows.next()? {
                let vals: Vec<Value> = (0..n).map(|i| row.get::<_, Value>(i)).collect::<std::result::Result<_, _>>()?;
                ins.execute(rusqlite::params_from_iter(vals))?;
            }
            Ok(())
        };
        for (kind, name, sql) in &items {
            if kind == "table" {
                tx.execute_batch(sql)?;
                copy(name)?;
            }
        }
        let has_seq: bool = self.conn.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'sqlite_sequence'", [], |r| r.get::<_, i64>(0))? > 0;
        if has_seq {
            tx.execute_batch("DELETE FROM sqlite_sequence;")?;
            copy("sqlite_sequence")?;
        }
        for (kind, _, sql) in &items {
            if kind != "table" {
                tx.execute_batch(sql)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn init(conn: Connection) -> Result<Self> {
        // The OPFS VFS has no shared memory for a WAL: a rollback journal (platform/web).
        #[cfg(target_arch = "wasm32")]
        conn.execute_batch("PRAGMA journal_mode = TRUNCATE;")?;
        #[cfg(not(target_arch = "wasm32"))]
        conn.execute_batch("PRAGMA journal_mode = WAL;")?;
        conn.execute_batch(
            " PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON; \
             PRAGMA temp_store = MEMORY;",
        )?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS schema_version (v INTEGER NOT NULL);")?;
        let v: i64 = conn
            .query_row("SELECT v FROM schema_version", [], |r| r.get(0))
            .optional()?
            .unwrap_or(0);
        for (i, m) in MIGRATIONS.iter().enumerate().skip(v as usize) {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(m)?;
            tx.execute("DELETE FROM schema_version", [])?;
            tx.execute("INSERT INTO schema_version (v) VALUES (?1)", params![(i + 1) as i64])?;
            tx.commit()?;
        }
        conn.execute_batch(crate::engine::transcripts::TRIGGERS)?;
        conn.execute_batch(crate::engine::translations::TRIGGERS)?;
        Ok(Self { conn })
    }

    pub fn kv_get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn kv_set(&self, key: &str, value: &[u8]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn kv_delete(&self, key: &str) -> Result<()> {
        self.conn.execute("DELETE FROM kv WHERE key = ?1", [key])?;
        Ok(())
    }

    pub fn kv_get_json<T: serde::de::DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        match self.kv_get(key)? {
            Some(v) => Ok(Some(serde_json::from_slice(&v)?)),
            None => Ok(None),
        }
    }

    pub fn kv_set_json<T: serde::Serialize>(&self, key: &str, value: &T) -> Result<()> {
        self.kv_set(key, &serde_json::to_vec(value)?)
    }

    pub fn kv_get_i64(&self, key: &str) -> Result<Option<i64>> {
        self.kv_get_json(key)
    }

    /// Returns the next value of a persistent counter (starting at `start`).
    pub fn next_counter(&self, key: &str, start: i64) -> Result<i64> {
        let v = self.kv_get_i64(key)?.unwrap_or(start - 1) + 1;
        self.kv_set_json(key, &v)?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rekey_switches_the_file_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let (k1, k2) = ([1u8; 32], [2u8; 32]);
        {
            let db = Db::open(&path, &k1).unwrap();
            db.kv_set("a", b"secret value").unwrap();
            db.rekey(&k2).unwrap();
            db.kv_set("b", b"after").unwrap();
        }
        assert!(Db::open(&path, &k1).is_err(), "old key must no longer open the file");
        let db = Db::open(&path, &k2).unwrap();
        assert_eq!(db.kv_get("a").unwrap().unwrap(), b"secret value");
        assert_eq!(db.kv_get("b").unwrap().unwrap(), b"after");
    }

    /// Migration 15: call entries already in a chat with a timer get its deadline (from when
    /// the call happened); other notices, other chats and entries with a deadline are kept.
    #[test]
    fn old_call_entries_get_the_chat_timer() {
        let db = Db::open_in_memory().unwrap();
        let c = &db.conn;
        c.execute_batch(
            "INSERT INTO conversations (id, kind, created_at, updated_at, disappearing_seconds) VALUES
                ('timed', 'direct', 0, 0, 3600), ('plain', 'direct', 0, 0, 0);",
        )
        .unwrap();
        let call = r#"{"type":"call","actor":"a","targets":[],"value":"{\"status\":\"missed\"}"}"#;
        let other = r#"{"type":"disappearing_changed","actor":"a","targets":[],"value":"3600"}"#;
        for (id, conv, sys, expires) in
            [("c1", "timed", call, None), ("c2", "plain", call, None), ("n1", "timed", other, None), ("c3", "timed", call, Some(99i64))]
        {
            c.execute(
                "INSERT INTO messages (id, conversation_id, sender_account_id, sender_device, outgoing, kind, status, sent_at,
                    received_at, expires_in, expires_at, system_json, read_local)
                 VALUES (?1, ?2, 'a', 0, 0, 'system', 'read', 1000, 1000, 0, ?4, ?3, 1)",
                params![id, conv, sys, expires],
            )
            .unwrap();
        }
        c.execute_batch(MIGRATIONS[14]).unwrap();
        let get = |id: &str| -> (i64, Option<i64>) {
            c.query_row("SELECT expires_in, expires_at FROM messages WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
        };
        assert_eq!(get("c1"), (3600, Some(1000 + 3_600_000)), "call in a timed chat");
        assert_eq!(get("c2"), (0, None), "chat without a timer");
        assert_eq!(get("n1"), (0, None), "other notices are not touched");
        assert_eq!(get("c3"), (0, Some(99)), "a deadline already set stays");
    }
}
