//! Types exposed to the UI. They mirror `app/src/lib/types.ts` field by field.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub url: String,
    pub name: String,
    pub version: String,
    pub registration_enabled: bool,
    pub phone_verification_enabled: bool,
    pub max_attachment_bytes: i64,
    pub max_devices: i64,
    /// The newest version of this app (for this platform) the server announces: the UI offers
    /// the update when its own version is older. Only ever a version number: where to get the
    /// update is built into the app, never taken from the server.
    pub client_latest: Option<String>,
    /// Versions older than this must update before the app can be used.
    pub client_min: Option<String>,
    /// The server carries stories (engine/stories.rs).
    #[serde(default)]
    pub stories_enabled: bool,
    /// Phone numbers can be confirmed by sending a code from them to `phone_confirm_number`
    /// (engine/phone_confirm.rs).
    #[serde(default)]
    pub phone_confirm_enabled: bool,
    #[serde(default)]
    pub phone_confirm_number: Option<String>,
}

/// Whether `v` is a plain "major.minor.patch" version (digits only, at most 4 per part).
pub fn is_plain_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.len() <= 4 && p.bytes().all(|c| c.is_ascii_digit()))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AccountInfo {
    pub account_id: String,
    pub number: String,
    pub device_id: u32,
    pub server_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppState {
    pub status: &'static str,
    pub account: Option<AccountInfo>,
    pub default_server_url: String,
    /// Recovery phrase of a just-created account that the user has not confirmed yet.
    pub pending_mnemonic: Option<Vec<String>>,
    /// That phrase replaces the old one: the account was just recovered, and the old phrase
    /// no longer works.
    pub mnemonic_replaced: bool,
    /// The account was created with a seed passphrase: recovering it takes the 24 words and
    /// the passphrase.
    pub seed_passphrase: bool,
    /// The local database is locked with the account password (always true once set up;
    /// false right after linking a device or for data from older versions).
    pub local_protected: bool,
    /// "Remember the password on this device" is on: the data opens at startup without it
    /// (engine/local_lock.rs, opt-in per profile).
    pub auto_unlock: bool,
    /// The key saved for it is still the file of an older version, in clear: no system secret
    /// store has taken it over yet (the UI says so; it moves there as soon as one answers).
    pub auto_unlock_plain: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RegisterResult {
    pub account: AccountInfo,
    pub mnemonic: Vec<String>,
    /// A seed passphrase was set: the words alone do not recover the account.
    pub seed_passphrase: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Profile {
    pub name: String,
    pub about: String,
    pub avatar_path: Option<String>,
    /// The label of our own official badge, verified against the pinned operator keys
    /// (engine/operator.rs); None: not an official account.
    #[serde(default)]
    pub official: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Contact {
    pub account_id: String,
    pub number: String,
    pub profile_name: Option<String>,
    pub local_name: Option<String>,
    pub display_name: String,
    pub about: Option<String>,
    pub avatar_path: Option<String>,
    pub phone: Option<String>,
    pub blocked: bool,
    pub verified: bool,
    /// The label of the account's official badge, verified against the pinned operator keys
    /// (engine/operator.rs); None: not an official account.
    pub official: Option<String>,
    /// The alias of ours through which this person found us (engine/aliases.rs); None when
    /// they reached us some other way.
    pub via_alias: Option<String>,
    /// The display name we gave that alias, if it has one.
    pub via_alias_name: Option<String>,
    /// The alias of theirs through which we found them, and the display name they gave it
    /// (which `display_name` prefers over their profile name). None when we reached them some
    /// other way.
    pub found_alias: Option<String>,
    pub found_alias_name: Option<String>,
    /// How their key came to be trusted (engine/trust.rs); None: only the server's directory.
    pub trust_origin: Option<TrustOriginView>,
}

/// How a contact's key came to be trusted, as shown in the contact's info.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TrustOriginView {
    /// "scanned": their code was scanned with the camera and the key matched (verified).
    /// "compared": verified by comparing safety numbers (also: verified before origins existed).
    /// "introduced": added from a contact card someone sent, whose key matched (not verified).
    pub kind: String,
    /// Who introduced them ("introduced" only), and that person's name here.
    pub by_account_id: Option<String>,
    pub by_name: Option<String>,
    /// When (ms); 0 when not known.
    pub at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MessagePreview {
    pub id: String,
    pub kind: String,
    pub text: Option<String>,
    pub sender_name: Option<String>,
    pub outgoing: bool,
    pub status: String,
    pub sent_at: i64,
    pub deleted: bool,
    /// For system messages: the event, so the chat list can describe it.
    pub system: Option<SystemEvent>,
    /// View-once photo/video (engine/view_once.rs): the chat list shows a placeholder.
    pub view_once: bool,
    /// The message's media was deleted by the 30-day retention (engine/retention.rs): the
    /// chat list shows a placeholder instead of "Photo" / "Voice message".
    pub media_expired: bool,
    /// Written by a virtual assistant: "reply" | "notice" (as `Message.assistant`).
    pub assistant: Option<String>,
    /// A structured request (engine/prompts.rs): its state ("open" | "answered" |
    /// "cancelled" | "expired"); `text` is then the question alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// A poll (engine/polls.rs): `text` is then its question alone.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub poll: bool,
    /// A video message (`Attachment::note` of its first attachment); `kind` is "video".
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub note: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Conversation {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub avatar_path: Option<String>,
    pub peer_account_id: Option<String>,
    pub peer_number: Option<String>,
    pub group_id: Option<String>,
    pub member_count: Option<i64>,
    pub is_admin: bool,
    /// We may pin messages here for everyone (engine/marks.rs): any direct chat; a group we
    /// are in, unless only admins edit its info and we are not one.
    pub can_pin: bool,
    pub left: bool,
    pub last_message: Option<MessagePreview>,
    pub unread_count: i64,
    /// Unread messages that mention us, or everyone (engine/everyone.rs: only those that get
    /// through a mute, and only while `notify_everyone` is on).
    pub unread_mentions: i64,
    pub muted_until: Option<i64>,
    pub archived: bool,
    pub pinned: bool,
    pub disappearing_seconds: i64,
    /// Screenshot notices are on (engine/screen_capture.rs): a screenshot of disappearing
    /// messages here is announced in the chat, where the device can tell. View-once messages
    /// are announced whatever this says.
    pub screenshot_notices: bool,
    pub blocked: bool,
    pub draft: Option<String>,
    pub updated_at: i64,
    /// False for a message request (a stranger wrote first) or a group invite from a stranger
    /// that the user has not accepted yet (see engine/requests.rs).
    pub accepted: bool,
    /// Direct chats: the peer is in our contacts. Calls with anyone else go through the TURN
    /// relay only, so they do not learn our IP address.
    pub peer_is_contact: bool,
    /// Direct chats: the peer's verified official badge label (engine/operator.rs). None for
    /// groups.
    pub official: Option<String>,
    /// Direct chats: the alias of ours through which the peer found us (engine/aliases.rs).
    pub via_alias: Option<String>,
    /// The display name we gave that alias, if it has one.
    pub via_alias_name: Option<String>,
    /// Direct chats: the alias of the peer through which we found them (shown as "@alias"
    /// under the name).
    pub found_alias: Option<String>,
    /// Direct chats whose peer is a bot (engine/bots.rs): not end-to-end encrypted, text only.
    pub bot: Option<BotInfo>,
    /// Our virtual assistant's state here (engine/assistant): "ai" | "escalated" | "human";
    /// null when it never engaged in this chat or is turned off.
    pub assistant_mode: Option<String>,
    /// Direct chats: the latest incoming message was written by the peer's assistant.
    pub peer_assistant: bool,
    /// Sessions are on in this conversation (engine/sessions.rs).
    pub sessions_enabled: bool,
    /// The current session while sessions are on, else null.
    pub session: Option<Session>,
    /// The "/" commands the peer (an agent) offers here (engine/agent_control.rs); empty when
    /// none. A Bot API bot's stay in `bot.commands`.
    pub commands: Vec<BotCommand>,
    /// Our conversation with ourselves ("Note to Self"): its messages go to our own other
    /// devices only, never to another account; no receipts, typing or calls.
    pub note_to_self: bool,
    /// Messages scheduled here from this device (engine/scheduled.rs).
    pub scheduled_count: i64,
    /// The group is a call link (engine/call_links.rs): the apps list it with the calls, not
    /// among the chats.
    pub call_link: bool,
    /// While muted, @mentions of us still notify (engine/chat_alerts.rs).
    pub notify_mentions: bool,
    /// While muted, replies to our messages still notify.
    pub notify_replies: bool,
    /// While muted, mentions of everyone still notify (engine/everyone.rs).
    pub notify_everyone: bool,
    /// Groups: we are an admin and may mention everyone.
    pub can_mention_everyone: bool,
    /// Everyone was mentioned here a short time ago: no other one until then (ms).
    pub everyone_wait_until: Option<i64>,
    /// While muted, calls ring (true) or not (false); null = as before (direct calls ring,
    /// group calls do not).
    pub ring_calls: Option<bool>,
    /// Reading without receipts is on here (this device only).
    pub read_incognito: bool,
    /// Marked as unread by hand (engine/mark_unread.rs): shown as unread whatever
    /// `unread_count` says, until the chat is opened or marked read.
    pub marked_unread: bool,
    /// The chat is locked (engine/chat_lock.rs): the apps ask for the password before they show
    /// it. `last_message` then carries no text and no names; the apps do not show the `draft` in
    /// the list either.
    pub locked: bool,
}

/// A message scheduled to be sent later from this device (engine/scheduled.rs).
#[derive(Debug, Clone, Serialize)]
pub struct ScheduledMessage {
    pub id: String,
    pub conversation_id: String,
    /// When it goes (ms).
    pub send_at: i64,
    pub text: Option<String>,
    pub mentions: Vec<Mention>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub everyone: Option<EveryoneMention>,
    pub reply_to: Option<String>,
    pub attachments: Vec<ScheduledAttachment>,
    pub has_location: bool,
    /// Shared contact cards.
    pub contacts: i64,
    pub view_once: bool,
    /// It will be sent without sound.
    pub silent: bool,
    /// Why it could not be sent when due; it waits for the user to act.
    pub error: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScheduledAttachment {
    pub kind: String,
    pub file_name: String,
    pub mime: String,
    pub size: i64,
}

/// A session of a direct conversation (engine/sessions.rs).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Session {
    pub id: String,
    pub conversation_id: String,
    /// "" while untitled (the UI shows its own word; for `legacy`, "Earlier conversation").
    pub title: String,
    /// "auto" | "agent" | "user"
    pub title_source: String,
    pub pinned: bool,
    /// Holds the messages from before sessions were turned on.
    pub legacy: bool,
    pub created_at: i64,
    /// Time of its latest message (ms); `created_at` while empty.
    pub updated_at: i64,
    pub message_count: i64,
    pub unread_count: i64,
    /// First line of the latest message; with a search query, the text around the match
    /// (null when the title matched).
    pub snippet: Option<String>,
    pub current: bool,
}

/// A command a bot offers after "/".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BotCommand {
    pub command: String,
    #[serde(default)]
    pub description: String,
}

/// A bot as seen by someone talking to it.
#[derive(Debug, Clone, Serialize)]
pub struct BotInfo {
    pub id: String,
    pub username: String,
    pub name: String,
    pub about: String,
    pub commands: Vec<BotCommand>,
    /// "none" (never started), "active" (it may write to us) or "stopped".
    pub state: String,
    /// One of our own bots.
    pub mine: bool,
    /// Its owner deleted it.
    pub deleted: bool,
}

/// One of the bots this account created.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnedBot {
    pub id: String,
    pub username: String,
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub commands: Vec<BotCommand>,
    #[serde(default)]
    pub created_at: i64,
    /// Disabled by the operator.
    #[serde(default)]
    pub disabled: bool,
    /// People who started it and have not stopped it.
    #[serde(default)]
    pub subscribers: i64,
    /// The bot's token, when this device created or reset it (the server keeps only a hash,
    /// so no other device can show it).
    #[serde(default)]
    pub token: Option<String>,
}

/// A chat one of our bots may write to. The owner knows it by chat id only, like the bot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotSubscriber {
    pub chat_id: String,
    /// When the chat was started (ms).
    pub since: i64,
    /// Our own chat with the bot.
    #[serde(default)]
    pub mine: bool,
}

/// A new bot with its token, which is shown once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotCreated {
    pub bot: OwnedBot,
    pub token: String,
}

/// Attachment as stored locally (superset of the UI type; keys are never sent to the UI).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StoredAttachment {
    pub id: String,
    pub mime: String,
    pub file_name: String,
    pub size: i64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    pub waveform: Option<Vec<f32>>,
    pub thumbnail: Option<String>,
    pub local_path: Option<String>,
    pub download_state: String,
    /// Server attachment id (None until uploaded).
    pub cdn_id: Option<String>,
    /// base64 64-byte key
    pub key: Option<String>,
    /// base64 sha256 digest of the ciphertext
    pub digest: Option<String>,
    #[serde(default)]
    pub kind: String,
    /// A video message (`AttachmentPointer::note`).
    #[serde(default)]
    pub note: bool,
    /// Behind a spoiler (`AttachmentPointer::spoiler`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spoiler: bool,
    /// The spoiler was uncovered on this device (engine/spoiler.rs); never leaves it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub revealed: bool,
    /// When the mandatory media retention (engine/retention.rs) erased this attachment: the
    /// file, key, server pointer and preview are gone, only the kind, type and size remain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Attachment {
    pub id: String,
    pub mime: String,
    pub file_name: String,
    pub size: i64,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    pub waveform: Option<Vec<f32>>,
    pub thumbnail: Option<String>,
    pub local_path: Option<String>,
    pub download_state: String,
    pub progress: Option<f32>,
    /// A video message: recorded in the chat, shown round. A message is one when its first
    /// attachment is.
    pub note: bool,
    /// Behind a spoiler: shown covered (no thumbnail, picture or frame of it) until `revealed`.
    pub spoiler: bool,
    /// The spoiler was uncovered on this device.
    pub revealed: bool,
    /// Set when the media was deleted by the 30-day retention (download_state "expired").
    pub expired_at: Option<i64>,
    /// Asked of our other devices (engine/attachment_backfill.rs): "requested" while waiting
    /// for them, "unavailable" when none had it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backfill: Option<String>,
}

impl From<&StoredAttachment> for Attachment {
    fn from(a: &StoredAttachment) -> Self {
        Self {
            id: a.id.clone(),
            mime: a.mime.clone(),
            file_name: a.file_name.clone(),
            size: a.size,
            width: a.width,
            height: a.height,
            duration_ms: a.duration_ms,
            waveform: a.waveform.clone(),
            thumbnail: a.thumbnail.clone(),
            local_path: a.local_path.clone(),
            download_state: a.download_state.clone(),
            progress: None,
            note: a.note,
            spoiler: a.spoiler,
            revealed: a.revealed,
            expired_at: a.expired_at,
            backfill: None,
        }
    }
}

/// A contact card shared in a message (like a vCard): enough to start a chat with them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SharedContact {
    pub account_id: String,
    /// 16-digit account number.
    pub number: String,
    pub name: String,
    /// Fingerprint of the identity key the sender has pinned for this person (engine/trust.rs),
    /// so that the receiver can tell when the server gives another key. Absent in cards from
    /// older versions, and when the sender has no key of theirs pinned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fp: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Location {
    pub lat: f64,
    pub lng: f64,
    pub name: Option<String>,
    pub address: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Reaction {
    pub emoji: String,
    pub account_id: String,
    pub sender_name: String,
    pub is_me: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuotedMessage {
    pub id: String,
    pub sender_name: String,
    pub kind: String,
    pub text: Option<String>,
    pub thumbnail: Option<String>,
    /// The quoted message is a video message (`Attachment::note` of its first attachment).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub note: bool,
    /// Its media is behind a spoiler not uncovered here yet: `thumbnail` is null.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub spoiler: bool,
    /// Reply privately (engine/private_replies.rs): the quoted message was written in this
    /// group; null for ordinary quotes.
    pub group_id: Option<String>,
    /// The name of that group, shown ("replying to ... in <group>") only while we are a member
    /// of it and have the message there.
    pub group_name: Option<String>,
    /// The quoted message was deleted for everyone: its author, without text or thumbnail.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// The quoted message is not on this device: it disappeared, was deleted here or never
    /// came. Only `id` is known; `sender_name` is empty and `kind` says nothing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub actor_name: Option<String>,
    pub target_names: Vec<String>,
    pub value: Option<String>,
}

/// System event as stored: account ids are resolved to names at read time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredSystemEvent {
    #[serde(rename = "type")]
    pub kind: String,
    pub actor: Option<String>,
    #[serde(default)]
    pub targets: Vec<String>,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub id: String,
    pub conversation_id: String,
    pub sender_account_id: String,
    pub sender_name: String,
    pub outgoing: bool,
    pub kind: String,
    pub text: Option<String>,
    pub attachments: Vec<Attachment>,
    pub location: Option<Location>,
    pub contacts: Vec<SharedContact>,
    pub reply_to: Option<QuotedMessage>,
    pub reactions: Vec<Reaction>,
    pub status: String,
    /// Outgoing only: why the message is still pending or failed. "no_devices": the recipient
    /// has no device right now, it is sent when one comes back (status "pending"; "failed"
    /// after a week). "account_gone": the recipient account was deleted (status "failed").
    pub status_reason: Option<String>,
    pub sent_at: i64,
    pub received_at: i64,
    pub edited_at: Option<i64>,
    pub deleted: bool,
    pub forwarded: bool,
    pub expires_at: Option<i64>,
    pub system: Option<SystemEvent>,
    pub mentions: Vec<Mention>,
    /// We are mentioned in this message.
    pub mentions_me: bool,
    /// A group admin mentions everyone, by these words of `text` (engine/everyone.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub everyone: Option<EveryoneMention>,
    /// That mention gets through a muted chat (unless its `notify_everyone` is off); false for
    /// one that came too soon after another, and for our own.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub everyone_alert: bool,
    /// An incoming reply to one of our messages.
    pub replies_to_me: bool,
    /// Pinned in its conversation (this device only) until this time (ms).
    pub pinned_until: Option<i64>,
    /// Starred (this device only, for a week).
    pub starred: bool,
    /// View-once message (engine/view_once.rs): "unopened", "opened" or "expired"; null for
    /// ordinary messages. The media of such a message is never in `attachments[].local_path`
    /// or `thumbnail`: it is shown only through `open_view_once`. A view-once text (no
    /// attachments) never has `text`: it is shown only through `open_view_once_text`.
    pub view_once: Option<String>,
    /// View-once only: once opened it is visible for at most this many seconds (the viewer
    /// counts down and closes); null: until the viewer is closed.
    pub visible_for: Option<i64>,
    /// Sent without sound: an incoming one is announced without sound or vibration.
    pub silent: bool,
    /// It came or went straight between the two phones (engine/nearby.rs).
    pub nearby: bool,
    /// A bot's message: the rows of buttons under it (engine/bots.rs).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<Vec<BotButton>>,
    /// Written by a virtual assistant (engine/assistant): "reply" | "notice". Outgoing: ours;
    /// incoming: the peer's. Null for messages a person wrote.
    pub assistant: Option<String>,
    /// The sender asked to talk to a person instead of the assistant.
    pub wants_human: bool,
    /// Our own assistant's replies only (never sent): what it used to answer.
    pub assistant_meta: Option<AssistantMeta>,
    /// A structured request (engine/prompts.rs): the message is shown as a card with the
    /// question and its options; `text` holds the same as plain text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<PromptView>,
    /// The session this message belongs to (engine/sessions.rs); null: none (with sessions
    /// on, it belongs to the legacy session).
    pub session_id: Option<String>,
    /// A poll (engine/polls.rs): shown as a card with the options and the votes; `text`
    /// holds the question and options as plain text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll: Option<PollView>,
    /// Deleted for everyone by a group admin rather than by its author: the admin's name
    /// ("You" when it was us). Null otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_by: Option<String>,
    /// A live location (engine/live_location.rs): `location` is its latest position, null once
    /// it ended without the sender leaving the last one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_location: Option<LiveLocationView>,
    /// Groups: the sender's member label ("🎤 Host"; engine/group_admin.rs), if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_label: Option<String>,
    /// The message answers a story (engine/stories.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub story: Option<QuotedStory>,
}

/// The story a message answers. It may have ended since: this is all that is left of it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct QuotedStory {
    pub story_id: String,
    /// "photo" | "text" | "video"
    pub kind: String,
    /// The beginning of its text, caption or link.
    pub text: Option<String>,
    /// The story was on this device when the message came, so `text` and `kind` are its own;
    /// false: only the sender of the message says so.
    pub checked: bool,
    /// The story is still here and can be opened.
    pub available: bool,
}

/// What `stories_feed` returns.
#[derive(Debug, Clone, Serialize)]
pub struct StoryFeed {
    /// Whether we can post (`stories_supported`).
    pub supported: bool,
    /// Whether this account may also post stories for everyone (`StoryPostRequest::audience`
    /// "everyone"): the operator marked it.
    pub can_post_public: bool,
    /// The durations to offer for those (seconds), shortest first; empty when it may not.
    pub public_durations: Vec<i64>,
    /// Our own stories, oldest first; the public ones (`Story::public`) among them.
    pub mine: Vec<Story>,
    /// Contacts with stories and the authors of public stories. First those with a public one;
    /// among both, those with one not seen yet first, then by their latest story, newest first.
    pub authors: Vec<StoryAuthor>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoryAuthor {
    pub account_id: String,
    pub name: String,
    pub avatar_path: Option<String>,
    /// The label of the account's official badge, verified; null: none.
    pub official: Option<String>,
    /// At least one of the stories is public; the author may be no contact of ours.
    pub public: bool,
    pub has_new: bool,
    /// Oldest first.
    pub stories: Vec<Story>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Story {
    pub id: String,
    pub author_id: String,
    pub is_me: bool,
    /// "photo" | "text" | "video"
    pub kind: String,
    /// The text, or the caption of a photo or video.
    pub text: Option<String>,
    /// Text stories: "#rrggbb".
    pub background: Option<String>,
    pub link: Option<String>,
    /// The photo, or the video of a video story.
    pub photo: Option<StoryPhoto>,
    pub created_at: i64,
    pub expires_at: i64,
    /// Always true for our own.
    pub seen: bool,
    pub liked: bool,
    /// Our own: "sending" | "sent" | "failed"; null for others.
    pub state: Option<String>,
    /// Our own: how many people saw it (0 with read receipts off) and like it; null for others.
    /// Of a public one the views are the server's count, whatever our read receipts, and the
    /// likes are 0.
    pub views: Option<i64>,
    pub likes: Option<i64>,
    /// For every user of the server, not only the author's contacts.
    pub public: bool,
    /// Whether `story_like` takes it: false for our own and for public stories.
    pub can_like: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoryPhoto {
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub size: i64,
    /// Of a video (ms): what its author says until it is here, then what the file itself says.
    pub duration_ms: Option<i64>,
    /// Tiny preview as a data: URL; of a video, a still frame.
    pub thumbnail: Option<String>,
    /// The file, encrypted like every media file; null until downloaded.
    pub local_path: Option<String>,
    /// "pending" | "downloading" | "done" | "failed"
    pub download_state: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StoryPostRequest {
    /// "photo" | "text" | "video"
    pub kind: String,
    /// The text (required for a text story), or the caption.
    #[serde(default)]
    pub text: Option<String>,
    /// Text stories: "#rrggbb".
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub link: Option<String>,
    /// Photo stories. Metadata is removed and the photo is resized as for messages.
    #[serde(default)]
    pub photo: Option<StoryPhotoSource>,
    /// Video stories, for contacts only: an MP4 or MOV of at most `MAX_STORY_VIDEO_MS`. Metadata is
    /// removed as for messages.
    #[serde(default)]
    pub video: Option<StoryVideoSource>,
    /// "contacts" (also when absent) | "everyone" (`StoryFeed::can_post_public`).
    #[serde(default)]
    pub audience: Option<String>,
    /// For "everyone": how long it lasts, one of `StoryFeed::public_durations`; absent = a day.
    /// A story for contacts always lasts a day.
    #[serde(default)]
    pub duration_seconds: Option<i64>,
}

/// The photo to post: a file, or its bytes in base64 (a data: URL too).
#[derive(Debug, Clone, Deserialize)]
pub struct StoryPhotoSource {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub data_base64: Option<String>,
}

/// The video to post: a file, or its bytes in base64. Its length is read from the file.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct StoryVideoSource {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub data_base64: Option<String>,
    /// As it is displayed.
    #[serde(default)]
    pub width: Option<i64>,
    #[serde(default)]
    pub height: Option<i64>,
    /// A frame of it as a data: URL, made smaller here; shown until the video is ready.
    #[serde(default)]
    pub thumbnail: Option<String>,
}

/// What `story_viewers` returns.
#[derive(Debug, Clone, Serialize)]
pub struct StoryViewers {
    pub views: i64,
    pub likes: i64,
    /// False: our read receipts are off, so only the people who like the story are listed.
    pub receipts: bool,
    /// A public story: `views` is all there is, and `viewers` is always empty.
    pub count_only: bool,
    /// Newest first.
    pub viewers: Vec<StoryViewer>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoryViewer {
    pub account_id: String,
    pub name: String,
    pub avatar_path: Option<String>,
    pub viewed_at: Option<i64>,
    pub liked: bool,
}

/// What `phone_confirm_available` returns.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PhoneConfirmInfo {
    pub enabled: bool,
    /// The number the code is sent to, "+...".
    pub our_number: Option<String>,
}

/// A code to send from the phone number being confirmed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PhoneConfirmCode {
    pub code: String,
    /// Milliseconds since the epoch.
    pub expires_at: i64,
    pub our_number: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PhoneConfirmStatus {
    /// A code is waiting to arrive.
    pub pending: bool,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
    /// Why the last message with the code did not count: "other_number" | "no_number".
    #[serde(default)]
    pub problem: Option<String>,
    /// The number confirmed on the account.
    #[serde(default)]
    pub verified_phone: Option<String>,
}

/// A live location as the UI sees it (engine/live_location.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveLocationView {
    /// When it ends by itself (ms).
    pub until: i64,
    /// When the position shown was taken (the sender's clock, ms).
    pub updated_at: i64,
    /// Accuracy of that position (metres), when known.
    pub accuracy: Option<f64>,
    /// Still being shared.
    pub active: bool,
    /// When it ended (stopped or expired); null while active.
    pub ended_at: Option<i64>,
    /// Ended with the last position left in the chat.
    pub kept: bool,
    /// Ours, and started on this device: only this device sends its positions.
    pub this_device: bool,
}

/// An active live location of ours (engine/live_location.rs `live_locations_active`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActiveLiveLocation {
    pub message_id: String,
    pub conversation_id: String,
    pub conversation_name: String,
    pub until: i64,
    /// Started on this device (it sends the positions); otherwise another device of ours does,
    /// and this one can only stop it.
    pub this_device: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LiveLocationStartRequest {
    pub conversation_id: String,
    pub lat: f64,
    pub lng: f64,
    #[serde(default)]
    pub accuracy: Option<f64>,
    /// One of `live_location::DURATION_CHOICES` (seconds).
    pub duration_secs: i64,
    /// Send without sound: the recipients are notified, but their devices make no sound.
    #[serde(default)]
    pub silent: bool,
}

/// A poll as the UI sees it (engine/polls.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PollView {
    pub question: String,
    pub multi: bool,
    pub options: Vec<PollOptionView>,
    /// Closed by its author: no more votes.
    pub closed: bool,
    pub closed_at: Option<i64>,
    /// People with a current vote.
    pub voters: usize,
    /// Ids of the options we chose (empty: we have not voted).
    pub my_choice: Vec<String>,
    /// We wrote the poll (only the author closes it).
    pub mine: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PollOptionView {
    pub id: String,
    pub label: String,
    pub votes: usize,
    /// Who chose it (names as shown in the conversation; "You" for us). Votes are not secret
    /// from the other members (see engine/polls.rs).
    pub voters: Vec<PollVoter>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PollVoter {
    pub account_id: String,
    pub name: String,
}

/// `poll_send`: a poll in a conversation (direct or group).
#[derive(Debug, Clone, Deserialize)]
pub struct PollSendRequest {
    pub conversation_id: String,
    pub question: String,
    /// The options' labels, in order (2-12).
    pub options: Vec<String>,
    #[serde(default)]
    pub multi: bool,
    #[serde(default)]
    pub reply_to: Option<String>,
    /// Send without sound: the recipients are notified, but their devices make no sound.
    #[serde(default)]
    pub silent: bool,
}

/// A structured request as the UI and the agent SDK see it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PromptView {
    /// "confirm" | "single" | "multi" | "text"
    pub kind: String,
    /// The question.
    pub text: String,
    pub options: Vec<crate::content::PromptOption>,
    pub allow_text: bool,
    pub expires_at: Option<i64>,
    /// "open" | "answered" | "cancelled" | "expired"
    pub state: String,
    pub answer: Option<PromptAnswerView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PromptAnswerView {
    /// Ids of the chosen options.
    pub options: Vec<String>,
    pub text: Option<String>,
    /// When it was given (the answerer's clock, ms).
    pub at: i64,
}

/// `prompt_send`: a structured request to the peer of a direct conversation.
#[derive(Debug, Clone, Deserialize)]
pub struct PromptSendRequest {
    pub conversation_id: String,
    /// The question.
    pub text: String,
    /// "confirm" (default) | "single" | "multi" | "text"
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub options: Vec<PromptOptionInput>,
    #[serde(default)]
    pub allow_text: bool,
    /// Seconds until the request expires; absent or 0: it never does.
    #[serde(default)]
    pub expires_in: Option<i64>,
    /// The session to send into (as `SendMessageRequest.session_id`).
    #[serde(default)]
    pub session_id: Option<String>,
    /// Send without sound: the recipients are notified, but their devices make no sound.
    #[serde(default)]
    pub silent: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PromptOptionInput {
    /// Absent: "1", "2"... in order.
    #[serde(default)]
    pub id: Option<String>,
    pub label: String,
}

/// What our assistant used for a reply (engine/assistant); local only.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AssistantMeta {
    /// Names of the tools it called.
    pub tools: Vec<String>,
    /// Names of the knowledge sources it was given.
    pub sources: Vec<String>,
}

/// A button under a bot's message: pressing it tells the bot (`data`, with `bot_press`) or
/// opens a link (`url`, always https).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BotButton {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// An @mention: `text[start..start+length]` (UTF-16 code units, as in JS and Dart strings)
/// is the name shown for `account_id`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Mention {
    pub account_id: String,
    pub start: u32,
    pub length: u32,
}

/// The words of a text that mention everyone in the group (UTF-16 code units, as in
/// [`Mention`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EveryoneMention {
    pub start: u32,
    pub length: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct MessageReceipt {
    pub account_id: String,
    pub display_name: String,
    pub avatar_path: Option<String>,
    pub status: String,
    pub delivered_at: Option<i64>,
    pub read_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MessageInfo {
    pub message: Message,
    pub receipts: Vec<MessageReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GroupSettings {
    pub only_admins_send: bool,
    pub only_admins_edit: bool,
    /// Disappearing-messages timer of the whole group (0 = off); only admins change it.
    #[serde(default)]
    pub disappearing_seconds: i64,
    /// Members (other than admins) see only how many members there are.
    #[serde(default)]
    pub hide_members: bool,
    /// "number": members are shown by account number / name as usual. "first_name": every
    /// member must have a profile name and only its first word is shown.
    #[serde(default = "default_member_names")]
    pub member_names: String,
    /// Only admins set member labels; otherwise every member sets their own (admins set
    /// anyone's). End to end: see engine/group_admin.rs.
    #[serde(default)]
    pub labels_admins_only: bool,
}

fn default_member_names() -> String {
    "number".into()
}

/// Changes to group settings; omitted fields keep their value.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GroupSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_admins_send: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_admins_edit: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disappearing_seconds: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide_members: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_names: Option<String>,
}

impl GroupSettingsPatch {
    pub fn validate(&self) -> crate::error::Result<()> {
        if let Some(d) = self.disappearing_seconds {
            if !(0..=365 * 86400).contains(&d) {
                return Err(crate::error::CoreError::invalid("invalid disappearing timer"));
            }
        }
        if let Some(n) = &self.member_names {
            if n != "number" && n != "first_name" {
                return Err(crate::error::CoreError::invalid("member_names must be \"number\" or \"first_name\""));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupMember {
    pub account_id: String,
    pub number: String,
    pub display_name: String,
    pub avatar_path: Option<String>,
    pub role: String,
    pub is_me: bool,
    /// Confirmed end to end by an admin (false: listed only by the server).
    pub verified: bool,
    /// The member's verified official badge label, as this device holds it for the contact
    /// (engine/operator.rs); for ourselves, our own badge.
    pub official: Option<String>,
    /// The member's label in this group ("🎤 Host"; engine/group_admin.rs), if any.
    pub label: Option<String>,
}

/// Who ended a group, and when (engine/group_admin.rs).
#[derive(Debug, Clone, Serialize)]
pub struct GroupEnd {
    pub by: String,
    /// The admin's name as the group shows it ("You" when it was us).
    pub by_name: String,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupInfo {
    pub conversation_id: String,
    pub group_id: String,
    pub name: String,
    pub description: String,
    pub avatar_path: Option<String>,
    /// All members for admins; only ourselves when the admins hid the member list.
    pub members: Vec<GroupMember>,
    pub member_count: usize,
    /// The member list is hidden from us (see GroupSettings::hide_members).
    pub members_hidden: bool,
    pub my_role: Option<String>,
    pub settings: GroupSettings,
    pub created_by: Option<String>,
    pub created_at: i64,
    /// The invite link (admins only; null when there is none).
    pub invite_link: Option<String>,
    /// Joining with the link needs an admin's approval.
    pub invite_approval: bool,
    /// The name under which the group is public: anyone finds it by `@name` and joins (or asks
    /// to, with approval). Null for a private group. Every member sees it.
    pub public_name: Option<String>,
    /// The web address of a public group (https://dialog.pm/@name), on the official server.
    pub public_link: Option<String>,
    /// Pending join requests (admins only).
    pub join_requests: i64,
    /// Set when the group is a scheduled conference (engine/conferences.rs).
    pub conference: Option<crate::engine::conferences::Conference>,
    /// Set once an admin ended the group: nobody sends to it anymore (engine/group_admin.rs).
    pub ended: Option<GroupEnd>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceInfo {
    pub device_id: u32,
    pub name: String,
    pub platform: String,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub current: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PrivacySettings {
    pub last_seen: String,
    pub read_receipts: bool,
    pub typing_indicators: bool,
    /// Messages from new people (engine/requests.rs): `requests` (default) makes a new direct
    /// chat started by someone we do not know a message request; `everyone` accepts it at once,
    /// exactly as tapping "Accept" would. Absent (older versions) = `requests`.
    #[serde(default = "default_messages_from")]
    pub messages_from: String,
}

fn default_messages_from() -> String {
    "requests".into()
}

impl Default for PrivacySettings {
    fn default() -> Self {
        Self { last_seen: "everyone".into(), read_receipts: true, typing_indicators: true, messages_from: default_messages_from() }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountDetails {
    pub account: AccountInfo,
    pub username: Option<String>,
    pub phone: Option<String>,
    pub phone_verified: bool,
    pub discoverable_by_phone: bool,
    pub privacy: PrivacySettings,
    pub backup_enabled: bool,
    /// Two-step verification (TOTP) is required at login.
    pub totp_enabled: bool,
    /// New password logins must be approved on one of the account's devices.
    pub login_approval: bool,
    /// The password changed on another device: the local data is still locked with the
    /// old one until the user enters the new password here.
    pub local_password_outdated: bool,
    /// The account password is below the current password rules: ask to change it.
    pub password_weak: bool,
    /// The server deletes the account after this many days without any connection from its
    /// devices (0 = never); the recovery phrase can then create it again. None: the server
    /// does not delete inactive accounts.
    pub inactive_delete_days: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SafetyNumber {
    pub digits: String,
    pub qr_payload: String,
    pub verified: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContactImportResult {
    pub total: usize,
    pub with_phone: usize,
    pub matched: usize,
    /// Phone numbers not checked: past the most one import checks
    /// (`contacts::IMPORT_MAX_NUMBERS`), or the server's daily limit was reached.
    pub unchecked: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Presence {
    pub account_id: String,
    pub online: bool,
    pub last_seen: Option<i64>,
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct OutgoingAttachment {
    pub path: Option<String>,
    pub data_base64: Option<String>,
    pub file_name: String,
    pub mime: String,
    pub kind: String,
    pub duration_ms: Option<i64>,
    pub waveform: Option<Vec<f32>>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// Photos: send in high quality (true) or standard (false) instead of the media setting
    /// (engine/media_settings.rs); the HD button of the send screen.
    #[serde(default)]
    pub hd: Option<bool>,
    /// Videos: a frame of the clip the UI extracted, as a data: URL. Never stored or sent as it
    /// is: the core decodes it and makes its own small JPEG (`sanitize::video_thumbnail`).
    /// Ignored for the other kinds.
    #[serde(default)]
    pub thumbnail: Option<String>,
    /// Videos: a video message, recorded in the chat and shown round. Ignored for the other
    /// kinds and on view-once media.
    #[serde(default)]
    pub note: bool,
    /// Photos and videos: behind a spoiler (engine/spoiler.rs). Ignored for the other kinds and
    /// on video messages.
    #[serde(default)]
    pub spoiler: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SendMessageRequest {
    pub conversation_id: String,
    pub text: Option<String>,
    /// @mentions inside `text`.
    #[serde(default)]
    pub mentions: Vec<Mention>,
    /// Groups, admins only: these words of `text` mention everyone (engine/everyone.rs).
    #[serde(default)]
    pub everyone: Option<EveryoneMention>,
    pub reply_to: Option<String>,
    #[serde(default)]
    pub attachments: Vec<OutgoingAttachment>,
    pub location: Option<Location>,
    /// Account ids of contacts to share as contact cards.
    #[serde(default)]
    pub contact_ids: Vec<String>,
    /// View-once: exactly one image, video or voice note and no text, or text alone (a
    /// view-once text) (engine/view_once.rs).
    #[serde(default)]
    pub view_once: bool,
    /// View-once only: seconds it stays visible once opened, one of
    /// `view_once::VISIBLE_FOR_CHOICES` (absent or 0: until it is closed).
    #[serde(default)]
    pub visible_for: Option<i64>,
    /// "I want to talk to a human": tells the peer's virtual assistant to hand over
    /// (engine/assistant). The assistant label itself can never be set from here.
    #[serde(default)]
    pub wants_human: bool,
    /// Sessions (engine/sessions.rs): the session to send into instead of the default (our
    /// current session with sessions on; else the peer's session we answer). One of ours, or
    /// one the peer used in this conversation.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Send without sound: the recipients are notified, but their devices make no sound.
    #[serde(default)]
    pub silent: bool,
}

/// `Option<Option<T>>` helper: distinguishes "absent" from "null".
fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::deserialize(d)?))
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConversationSettingsPatch {
    pub conversation_id: String,
    #[serde(default, deserialize_with = "double_option")]
    pub muted_until: Option<Option<i64>>,
    pub archived: Option<bool>,
    pub pinned: Option<bool>,
    pub disappearing_seconds: Option<i64>,
    /// Screenshot notices of the chat (engine/screen_capture.rs): direct chats, either side;
    /// groups, admins.
    #[serde(default)]
    pub screenshot_notices: Option<bool>,
    /// Exceptions while muted (engine/chat_alerts.rs).
    #[serde(default)]
    pub notify_mentions: Option<bool>,
    #[serde(default)]
    pub notify_replies: Option<bool>,
    #[serde(default)]
    pub notify_everyone: Option<bool>,
    /// Calls while muted; null = back to the default.
    #[serde(default, deserialize_with = "double_option")]
    pub ring_calls: Option<Option<bool>>,
    /// Lock the chat or remove its lock (engine/chat_lock.rs).
    #[serde(default)]
    pub locked: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateGroupRequest {
    pub name: String,
    pub description: Option<String>,
    pub member_account_ids: Vec<String>,
    pub avatar_path: Option<String>,
    /// Initial group rules (disappearing timer, member list visibility, member names).
    #[serde(default)]
    pub settings: Option<GroupSettingsPatch>,
}

/// The people of a call that becomes a group call (engine/groups.rs `group_for_call`).
#[derive(Debug, Clone, Deserialize)]
pub struct CallGroupRequest {
    /// Everyone but us.
    pub account_ids: Vec<String>,
    /// Name of the group if one has to be created.
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UpdateGroupRequest {
    pub conversation_id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub avatar_path: Option<String>,
    pub settings: Option<GroupSettingsPatch>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetProfileRequest {
    pub name: Option<String>,
    pub about: Option<String>,
    pub avatar_path: Option<String>,
    /// New avatar as image bytes (e.g. a camera snapshot); alternative to `avatar_path`.
    #[serde(default)]
    pub avatar_data_base64: Option<String>,
}

/// An account found in the directory (by account number or username).
#[derive(Debug, Clone, Serialize)]
pub struct FoundAccount {
    pub account_id: String,
    pub number: String,
    pub username: Option<String>,
    pub display_name: String,
    pub avatar_path: Option<String>,
    pub is_me: bool,
    /// The verified official badge label of the account (engine/operator.rs).
    pub official: Option<String>,
    /// The name looked up is an alias of the account (`username` is then that alias).
    pub via_alias: Option<String>,
    /// The display name the account gave that alias (`display_name` is then this name,
    /// unless we named the contact ourselves).
    pub alias_name: Option<String>,
}

/// A notice from the operator of the server, verified against the pinned operator keys
/// (engine/operator.rs). Kept on this device only.
#[derive(Debug, Clone, Serialize)]
pub struct Notice {
    /// The server's id (notices are fetched in id order).
    pub id: i64,
    pub title: String,
    pub body: String,
    /// When the operator signed it (ms).
    pub created_at: i64,
    /// When this device received it (ms).
    pub received_at: i64,
    pub read: bool,
    /// The video that comes with it (null: only text).
    pub media: Option<NoticeMedia>,
}

/// The video of a notice, as the operator signed it.
#[derive(Debug, Clone, Serialize)]
pub struct NoticeMedia {
    pub mime: String,
    pub size: i64,
    /// The file on this device; null until the user asked for it (`download_notice_media`).
    pub local_path: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PrivacyPatch {
    pub last_seen: Option<String>,
    pub read_receipts: Option<bool>,
    pub typing_indicators: Option<bool>,
    /// `requests` or `everyone`.
    #[serde(default)]
    pub messages_from: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TypingEventPayload {
    pub conversation_id: String,
    pub account_id: String,
    pub sender_name: String,
    pub typing: bool,
    /// What the sender (an agent) is doing while typing (engine/agent_control.rs); null for
    /// ordinary typing.
    pub status: Option<String>,
}

/// One version of an edited message (see engine/edits.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EditVersion {
    pub text: String,
    /// When this version was written (sent or edited).
    pub at: i64,
}
