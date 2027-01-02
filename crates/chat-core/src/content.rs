//! End-to-end encrypted payload format (the plaintext inside Signal messages).
//!
//! Serialized as JSON, then padded (see `crypto::pad`) before encryption.

use serde::{Deserialize, Serialize};

use crate::model::{Location, SharedContact};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Content {
    /// A user-visible message (or a modification of one: edit, delete, reaction).
    Data(DataMessage),
    /// Delivery / read receipts for message ids.
    Receipt { kind: ReceiptKind, ids: Vec<String> },
    /// Typing indicator (sent as ephemeral, never stored by the server).
    Typing {
        typing: bool,
        group_id: Option<String>,
        /// What the sender (an agent) is doing, e.g. "Running npm test" (engine/agent_control.rs).
        /// Direct chats only; older apps ignore it and show ordinary typing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
    },
    /// Messages from our own other devices.
    Sync(SyncMessage),
    /// Sender key distribution for a group (sent pairwise).
    SenderKey { group_id: String, skdm: String },
    /// Group state change notification carrying the group key (sent pairwise).
    Group(GroupControl),
    /// Our profile (name, about, avatar) changed: contacts should refetch it.
    ProfileUpdated { profile_key: String },
    /// Asks the sender to resend a message we could not decrypt.
    ResendRequest { timestamp: i64, group_id: Option<String> },
    /// Voice call signaling (WebRTC offer / answer / ICE, ringing, hangup); see engine/calls.rs.
    Call(CallSignal),
    /// The sender deleted our direct conversation "for both": wipe everything up to `before`.
    /// Sent to our own other devices too, with `peer` naming the conversation (absent when it is
    /// sent to the peer, whose conversation is the one with the sender).
    ConversationWiped {
        before: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer: Option<String>,
        /// Set when the sender started a new session (engine/sessions.rs) instead of deleting
        /// anything: apps that know sessions keep everything; apps from before sessions do not
        /// know the field and clear the chat up to `before`, so they show the new session
        /// alone. Only ever sent to the peer, never to our own devices.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    },
    /// The sender deleted the messages they sent to a group up to `before`.
    GroupMessagesWiped { group_id: String, before: i64 },
    /// A group admin cleared the group history for every member up to `before`
    /// (receivers check that the sender is an admin).
    GroupHistoryCleared { group_id: String, before: i64 },
    /// Member labels (engine/group_admin.rs): a member sets their own label, or an admin sets
    /// anyone's and the rule of who may set them. Sent to the group (and pairwise by an admin
    /// to a new member, with every label). Receivers check the sender against the attested
    /// member list and the rule. Older apps cannot decode it and drop it.
    GroupLabels {
        group_id: String,
        #[serde(default)]
        labels: Vec<MemberLabel>,
        /// Admins only: true when only admins set labels, false when everyone sets their own.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        admins_only: Option<bool>,
        /// When the rule was set (ms, the admin's clock); the latest rule wins.
        #[serde(default, skip_serializing_if = "is_zero")]
        rule_at: i64,
    },
    /// An admin ended the group for good (engine/group_admin.rs): nobody sends to it anymore.
    /// Receivers check that the sender is an attested admin. Older apps drop it.
    GroupEnded { group_id: String, at: i64 },
    /// An admin deleted every message `account` sent to the group up to `before`, for everyone
    /// (engine/group_admin.rs; shown as deleted by that admin). Receivers check that the sender
    /// is an attested admin. Older apps drop it.
    GroupMemberMessagesDeleted { group_id: String, account: String, before: i64 },
    /// Stories (engine/stories.rs), always sent pairwise. Older apps cannot decode it and
    /// drop it.
    Story(StoryMessage),
}

/// What is said about a story, by its author (`post`, `delete`) or to its author (`viewed`,
/// `like`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "a", rename_all = "snake_case")]
pub enum StoryMessage {
    /// A new story of the sender's.
    Post(StoryPost),
    /// The author takes the story back.
    Delete { id: String },
    /// The sender saw the recipient's story (only with read receipts on).
    Viewed { id: String },
    /// The sender likes the recipient's story, or no longer does.
    Like { id: String, liked: bool },
    /// An action added later: ignored.
    #[serde(other)]
    Unknown,
}

/// A story as its author sends it. It ends 24 hours after `created_at`, whatever happens on
/// the way.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StoryPost {
    /// UUID chosen by the author.
    pub id: String,
    /// "photo" | "text" | "video". An app that does not know the kind drops the story.
    pub kind: String,
    /// The text of a text story, or the caption of a photo or video.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Background of a text story, "#rrggbb".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    /// An http or https address shown with the story.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// The photo, uploaded once for everyone. Of a video story: the video, with its length and a
    /// still frame; the kind says which of the two it is, here and in the pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo: Option<AttachmentPointer>,
    pub created_at: i64,
    /// The accounts the story went to. Only in the copy for the author's own other devices,
    /// so that any of them can take it back from everyone; never sent to a contact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audience: Option<Vec<String>>,
}

/// A story for everyone (engine/public_stories.rs): the text its author signs, which the server
/// keeps and passes on as it is. It has no recipients: the key of the photo is public too.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublicStory {
    /// UUID chosen by the author.
    pub id: String,
    /// The author's account.
    pub author: String,
    /// "photo" | "text" | "video", with the fields of [`StoryPost`].
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo: Option<AttachmentPointer>,
    pub created_at: i64,
    /// How long it lasts from `created_at`.
    pub ttl_seconds: i64,
    /// The author's profile name and picture, for people who do not hold their profile key.
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<AvatarRef>,
}

/// The story a private message answers (engine/stories.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct StoryQuote {
    pub id: String,
    /// "photo" | "text" | "video"
    pub kind: String,
    /// The beginning of its text, caption or link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// A member's label in a group (engine/group_admin.rs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberLabel {
    pub account: String,
    /// An emoji and a few words (sanitize::clean_member_label); empty removes the label.
    #[serde(default)]
    pub label: String,
    /// When it was set (ms, the setter's clock); the latest one wins.
    #[serde(default)]
    pub at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallSignal {
    pub call_id: String,
    /// "offer" | "answer" | "ice" | "ringing" | "hangup" | "busy"
    pub kind: String,
    /// Kind-specific payload (SDP, ICE candidates, hangup reason), opaque to the core.
    #[serde(default)]
    pub data: serde_json::Value,
    /// When set, only this device of the recipient handles the signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_device: Option<u32>,    /// Group call signaling (engine/group_calls.rs); None for one-to-one calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptKind {
    Delivered,
    Read,
    /// View-once media was opened (engine/view_once.rs); implies read.
    Viewed,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DataMessage {
    /// Globally unique message id (UUID) chosen by the sender.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// @mentions inside `body`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<crate::model::Mention>,
    /// Groups: everyone is mentioned, by these words of `body` (engine/everyone.rs). Receivers
    /// check that the sender is an attested admin. Older apps ignore it: an ordinary message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub everyone: Option<crate::model::EveryoneMention>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentPointer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    /// Shared contact cards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<SharedContact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    /// Reply privately (engine/private_replies.rs): `quote` is a message of a group the sender
    /// and the recipient share, answered in their direct chat. Direct chats only; older apps
    /// ignore it and show the quote as an ordinary one when they have the message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_quote: Option<PrivateQuote>,
    /// Reply to a story of the recipient's (engine/stories.rs). Direct chats only; older apps
    /// ignore it and show an ordinary message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub story: Option<StoryQuote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaction: Option<ReactionAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edit: Option<EditAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete: Option<String>,
    /// Disappearing timer (seconds) of the conversation, 0 = off.
    #[serde(default)]
    pub expire_timer: i64,
    /// True when this message only announces a new disappearing timer.
    #[serde(default, skip_serializing_if = "is_false")]
    pub timer_update: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub forwarded: bool,
    /// View-once media (one image or video, no text): see engine/view_once.rs.
    #[serde(default, skip_serializing_if = "is_false")]
    pub view_once: bool,
    /// A view-once text (engine/view_once.rs): the text itself, alone in its message. It is
    /// carried here and not in `body` so that older apps, which ignore this field, never show
    /// it as an ordinary message: their `body` is a notice to update. With this field `body`
    /// is that notice and `view_once` is false on the wire (older apps drop a view-once
    /// message without media).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub once_text: Option<String>,
    /// View-once messages only: once opened, the message is visible for at most this many
    /// seconds (one of `view_once::VISIBLE_FOR_CHOICES`); 0: until the viewer is closed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub visible_for: i64,
    /// The sender took a screenshot ("screenshot") or started recording the screen
    /// ("recording") while a view-once or disappearing message was on screen
    /// (engine/screen_capture.rs). A notice, no body: older apps drop it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_capture: Option<String>,
    /// The sender turned the chat's screenshot notices on or off (engine/screen_capture.rs; a
    /// modification, no body).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot_notices: Option<bool>,
    /// Sender's profile key (base64), so recipients can decrypt the sender's profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_key: Option<String>,
    /// The alias of the recipient through which the sender found them (engine/aliases.rs);
    /// only while the recipient has not answered yet, and only in direct chats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_alias: Option<String>,
    /// Written by the sender's virtual assistant (engine/assistant): "reply" | "notice".
    /// Absent for messages a person wrote. Receivers never answer such a message with their
    /// own assistant (two assistants cannot talk to each other forever).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant: Option<String>,
    /// The sender pressed "I want to talk to a human" (the recipient's assistant hands over).
    #[serde(default, skip_serializing_if = "is_false")]
    pub wants_human: bool,
    /// A structured request (engine/prompts.rs): a question with options that the recipient
    /// answers with buttons. `body` carries the same as readable text for older apps.
    /// Direct chats only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Prompt>,
    /// The answer to a request of the recipient's (a modification, like a reaction). `body`
    /// carries the chosen labels as text for older apps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_answer: Option<PromptAnswer>,
    /// The sender withdraws their own request with this message id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_cancel: Option<String>,
    /// Sessions (engine/sessions.rs): the session of the sender's conversation this message
    /// belongs to (sender with sessions on: id and title), or the peer's session it answers
    /// (an echo: id only). Direct chats only; older apps ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionRef>,
    /// The sender proposes a title for one of the recipient's sessions (a modification, no
    /// body): applied only where the recipient did not type a title themself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_title: Option<SessionTitle>,
    /// The sender asks the recipient (an agent) to stop what it is doing (a modification, no
    /// body; engine/agent_control.rs). Never synced to our own devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<StopRequest>,
    /// The "/" commands the sender (an agent) offers in this direct conversation; an empty
    /// list clears them (a modification, no body; engine/agent_control.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<Vec<AgentCommand>>,
    /// A poll (engine/polls.rs): a question with options that the members of the conversation
    /// vote on. `body` carries the question and options as text for older apps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<Poll>,
    /// The sender's vote on a poll (a modification, like a reaction; no body, so older apps
    /// drop it). It replaces the sender's earlier votes on that poll; no options withdraws it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_vote: Option<PollVote>,
    /// The author of the poll with this message id closes it (a modification, no body).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_close: Option<String>,
    /// Live location (engine/live_location.rs): this location message is shared live until the
    /// given time; `location` is the first position. `body` is a note for older apps, which
    /// show the first position as an ordinary location with that note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_location: Option<LiveLocation>,
    /// A new position of the sender's live location, or its end (a modification, no body:
    /// older apps drop it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_update: Option<LiveUpdate>,
    /// The sender pins or unpins a message of the conversation for everyone in it
    /// (engine/marks.rs; a modification, no body: older apps drop it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<PinAction>,
    /// Sent without sound: the recipient's device notifies, but makes no sound and does not
    /// vibrate. Older apps ignore it. The server gets one bit of it (`SendReq::quiet`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub silent: bool,
    /// Sender's latest verified key transparency tree head (gossip, engine/keytrans.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kt: Option<crate::keytrans::TreeHead>,
    pub sent_at: i64,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A structured request: see engine/prompts.rs for the rules.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Prompt {
    /// The question.
    pub text: String,
    /// "confirm" (approve / deny) | "single" | "multi" | "text" (free text only).
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PromptOption>,
    /// The answer may carry free text next to (or instead of) the options.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_text: bool,
    /// When the request stops accepting an answer (ms since the epoch); None: never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PromptOption {
    /// What the answer names (chosen by the sender, unique in the request).
    pub id: String,
    /// What the button says. Empty only for the two options of a "confirm" request
    /// ("approve", "deny"): the app then shows its own words for them.
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PromptAnswer {
    /// Message id of the request.
    pub target_id: String,
    /// Ids of the chosen options.
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// A poll: see engine/polls.rs for the rules.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Poll {
    pub question: String,
    /// 2-12 options, ids unique in the poll.
    pub options: Vec<PollOption>,
    /// Several options may be chosen at once.
    #[serde(default, skip_serializing_if = "is_false")]
    pub multi: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PollOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PollVote {
    /// Message id of the poll.
    pub target_id: String,
    /// Ids of the chosen options; empty withdraws the vote.
    #[serde(default)]
    pub options: Vec<String>,
}

/// Pins or unpins a message for everyone in the conversation (engine/marks.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PinAction {
    /// Message id of the pinned message.
    pub target_id: String,
    /// How long it stays pinned (seconds, one of `marks::PIN_DURATIONS`); 0: until unpinned.
    #[serde(default)]
    pub seconds: i64,
    /// Unpins it instead.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unpin: bool,
}

/// A live location (engine/live_location.rs), on the message that starts it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LiveLocation {
    /// When the sharing ends by itself (the sender's clock, ms since the epoch).
    pub until: i64,
    /// Accuracy of the first position (metres), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy: Option<f64>,
}

/// A change of a live location (engine/live_location.rs): a new position, or the end.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LiveUpdate {
    /// Message id of the live location.
    pub target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lng: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy: Option<f64>,
    /// The sender stopped sharing.
    #[serde(default, skip_serializing_if = "is_false")]
    pub stop: bool,
    /// With `stop`: the last position stays in the chat as an ordinary location; otherwise it
    /// is removed everywhere.
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_last: bool,
}

/// A request to stop (engine/agent_control.rs): the sender's current session, if any.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct StopRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// A "/" command of an agent: the same shape and rules as a bot's.
pub use crate::model::BotCommand as AgentCommand;

/// Where the message quoted by a private reply was written (engine/private_replies.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PrivateQuote {
    /// The group of the quoted message.
    pub group_id: String,
    /// The quoted text (cut), shown when the recipient no longer has the message; absent for
    /// disappearing messages, whose text must not outlive them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// The session a message belongs to (engine/sessions.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SessionRef {
    /// UUID chosen by the owner of the session.
    pub id: String,
    /// Set by the owner of the session (absent while untitled, and on echoes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// A title proposed for a session of the recipient's.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SessionTitle {
    pub id: String,
    pub title: String,
}

/// The sessions of one direct conversation as a device of ours has them, sent whole to our
/// other devices after every change (engine/sessions.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SessionsState {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// When `enabled` / `current` last changed (ms, the changing device's clock).
    pub at: i64,
    #[serde(default)]
    pub sessions: Vec<SyncedSession>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SyncedSession {
    pub id: String,
    #[serde(default)]
    pub title: String,
    /// "auto" | "agent" | "user"
    #[serde(default)]
    pub title_source: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub legacy: bool,
    pub created_at: i64,
    /// When its title or pin last changed (ms).
    #[serde(default)]
    pub changed_at: i64,
    /// Deleted (a tombstone): never comes back, whatever an older state says.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// The legacy session only: its messages sent up to this time were deleted (ms; 0: never).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cleared_at: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactionAction {
    pub target_id: String,
    /// None removes the reaction.
    pub emoji: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditAction {
    pub target_id: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<crate::model::Mention>,
    /// As in [`DataMessage::everyone`]; an edit alerts nobody.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub everyone: Option<crate::model::EveryoneMention>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AttachmentPointer {
    /// Server attachment id.
    pub cdn_id: String,
    /// base64 64-byte key (AES || HMAC).
    pub key: String,
    /// base64 SHA-256 of the ciphertext.
    pub digest: String,
    /// Plaintext size.
    pub size: i64,
    pub mime: String,
    pub file_name: String,
    /// "image" | "video" | "file" | "voice"
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waveform: Option<Vec<f32>>,
    /// Tiny preview as a data: URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    /// A video message: a short clip recorded in the chat, shown round. Only on kind "video"
    /// and never on view-once media; apps from before it show an ordinary video.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub note: bool,
    /// Behind a spoiler: covered until the person taps it (engine/spoiler.rs). Only on kinds
    /// "image" and "video"; apps from before it ignore the field and show the media at once.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spoiler: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "s", rename_all = "snake_case")]
pub enum SyncMessage {
    /// A message we sent from another device to a direct conversation.
    Sent { destination: String, message: DataMessage },
    /// Messages we read on another device: (sender account id, message id).
    Read { entries: Vec<(String, String)> },
    /// Our vault changed: pull new records.
    VaultUpdated,
    /// Our profile changed: refetch it.
    ProfileUpdated,
    /// We opened a view-once message on another device: (sender account id, message id).
    ViewOnceOpened { sender: String, id: String },
    /// Our profile key was rotated on another device (base64; engine/profile_key.rs).
    ProfileKey { key: String },
    /// A device of ours found the vault incomplete or rolled back (engine/vault.rs): upload
    /// the records again.
    VaultResend,
    /// The sessions of our direct conversation with `peer` changed on another device
    /// (engine/sessions.rs). Apps from before sessions cannot decode this variant: they drop
    /// the whole payload as undecodable (engine/receive.rs), which is all they should do.
    Sessions { peer: String, state: SessionsState },
    /// We starred or unstarred a message on another device (engine/marks.rs). Stars are
    /// private: they only ever go to our own devices.
    Starred { sender: String, id: String, starred: bool },
    /// We deleted messages "for me" on another device: (sender account id, message id).
    DeletedForMe { entries: Vec<(String, String)> },
    /// We cleared a conversation "for me" on another device (direct: `peer`, group:
    /// `group_id`): its messages sent up to `before` go; with `remove` the chat goes too
    /// when nothing newer is left.
    ClearedForMe {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
        before: i64,
        #[serde(default, skip_serializing_if = "is_false")]
        remove: bool,
    },
    /// The call log changed on another device (engine/call_log.rs): missed calls seen up to
    /// `seen_at`, the log cleared up to `cleared_at` (ms), entries deleted (their message ids).
    /// Apps from before the call log drop the payload as undecodable, like `Sessions`.
    CallLog {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seen_at: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cleared_at: Option<i64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        deleted: Vec<String>,
    },
    /// This device lacks an attachment it can no longer download (gone from the server, or
    /// sent before the device was linked): another device of ours that has it uploads it again
    /// (engine/attachment_backfill.rs). The message is (sender account id, message id). Apps
    /// from before it drop the payload as undecodable, like `Sessions`.
    AttachmentRequest { sender: String, id: String, attachment: String },
    /// The answer: the attachment uploaded again, encrypted with a new key.
    AttachmentReupload { sender: String, id: String, attachment: String, upload: ReuploadedAttachment },
    /// We marked a chat as unread, or opened it again, on another device (direct: `peer`,
    /// group: `group_id`; engine/mark_unread.rs). Private: only ever to our own devices. Apps
    /// from before it drop the payload as undecodable, like `Sessions`.
    MarkedUnread {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_id: Option<String>,
        unread: bool,
        /// When it changed (ms): the latest change wins.
        at: i64,
    },
}

/// Where an attachment was uploaded again and its new key (the rest of its description is
/// already on the device that asked).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReuploadedAttachment {
    pub cdn_id: String,
    /// base64 64-byte key (AES || HMAC).
    pub key: String,
    /// base64 SHA-256 of the ciphertext.
    pub digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupControl {
    pub group_id: String,
    /// base64 32-byte group key (encrypts the group metadata).
    pub group_key: String,
    pub revision: i64,
    /// Human-readable change for the system message.
    pub change: GroupChange,
    /// Group message timestamp for dedupe of system messages.
    pub id: String,
    /// Full member list (with roles) as the sending admin knows it, end-to-end authenticated
    /// by the pairwise Signal session. Receivers trust group membership only from these
    /// snapshots (see engine/attest.rs), never from the server's list alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub members: Option<Vec<AttestedMember>>,
    /// JoinedByLink: proof that the sender knows the invite link secret (which the server
    /// never sees), so the server cannot add members by pretending they used the link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_proof: Option<String>,
    /// With `members`: the accounts admins removed, which the invite link does not let back in
    /// (see engine/attest.rs). Absent from clients that do not keep them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<Vec<String>>,
    /// Accounts whose ban the sending admin just lifted: the link lets them in again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readmitted: Vec<String>,
}

/// One member in a membership snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttestedMember {
    pub account: String,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "c", rename_all = "snake_case")]
pub enum GroupChange {
    Created,
    MembersAdded { accounts: Vec<String> },
    MemberRemoved { account: String },
    Left,
    Renamed { name: String },
    AvatarChanged,
    DescriptionChanged,
    AdminChanged { account: String, admin: bool },
    SettingsChanged,
    KeyRotated,
    /// The sender joined with the group's invite link.
    JoinedByLink,
    /// An admin hands the current membership snapshot to a member (e.g. one who just joined
    /// by link); no system message.
    Snapshot,
}

/// Encrypted group metadata stored on the server.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GroupMetadata {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub avatar: Option<AvatarRef>,
    /// Secret of the group's invite link (base64url), when there is one (see engine/invites.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite: Option<String>,
    /// Set when the group is a scheduled conference (see engine/conferences.rs). Clients from
    /// before conferences ignore it (and drop it if they rewrite the metadata as an admin).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conference: Option<ConferenceMeta>,
    /// Set when the group is a call link (see engine/call_links.rs). Clients from before call
    /// links ignore it and show an ordinary group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_link: Option<CallLinkMeta>,
}

/// A call link: a group made for its call, not for a chat, that people join with its invite
/// link (with or without an admin's approval). Travels in the group's encrypted metadata and in
/// the invite link's blob.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CallLinkMeta {
    /// Account id of the creator.
    pub created_by: String,
    /// UTC milliseconds after which the link no longer lets anyone in and no new call starts;
    /// None: it does not expire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// An admin deleted it: it leaves everyone's list of call links.
    #[serde(default)]
    pub deleted: bool,
}

/// A scheduled conference: a group people join with its invite link, whose group call is the
/// conference. Travels in the group's encrypted metadata and in the invite link's blob.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConferenceMeta {
    /// Start, UTC milliseconds (every device shows it in its own time zone).
    pub starts_at: i64,
    pub duration_min: i64,
    /// Who may record: "none" | "creator" | "all".
    pub recording: String,
    /// Account id of the creator.
    pub created_by: String,
    #[serde(default)]
    pub cancelled: bool,
}

/// Reference to an encrypted avatar attachment.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AvatarRef {
    pub cdn_id: String,
    pub key: String,
    pub digest: String,
}

/// Encrypted profile stored on the server.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProfileData {
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub avatar: Option<AvatarRef>,
}

/// Largest decrypted payload accepted (a 64K-character text with 32 attachment pointers is
/// well under it).
pub const MAX_CONTENT_BYTES: usize = 1024 * 1024;

impl Content {
    pub fn encode(&self) -> Vec<u8> {
        crate::crypto::pad(&serde_json::to_vec(self).expect("content serializes"))
    }

    /// Parses a decrypted payload; anything larger than `MAX_CONTENT_BYTES` is refused before
    /// the JSON parser sees it.
    pub fn decode(data: &[u8]) -> crate::error::Result<Self> {
        if data.len() > MAX_CONTENT_BYTES {
            return Err(crate::error::CoreError::invalid("message content is too large"));
        }
        Ok(serde_json::from_slice(crate::crypto::unpad(data)?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The assistant fields are optional both ways: a message without them decodes, they are
    /// left out when unset, and a client that predates them ignores them.
    #[test]
    fn assistant_fields_round_trip_and_stay_optional() {
        let old = r#"{"id":"m1","body":"hi","sent_at":5}"#;
        let dm: DataMessage = serde_json::from_str(old).unwrap();
        assert_eq!((dm.assistant.as_deref(), dm.wants_human), (None, false));
        let json = serde_json::to_value(&dm).unwrap();
        assert!(json.get("assistant").is_none() && json.get("wants_human").is_none(), "{json}");

        let dm = DataMessage { id: "m2".into(), body: Some("x".into()), assistant: Some("reply".into()), wants_human: true, sent_at: 7, ..Default::default() };
        let text = serde_json::to_string(&dm).unwrap();
        let back: DataMessage = serde_json::from_str(&text).unwrap();
        assert_eq!((back.assistant.as_deref(), back.wants_human), (Some("reply"), true));

        // An older client's struct (no such fields, unknown fields ignored as serde does).
        #[derive(Deserialize)]
        struct OldDataMessage {
            id: String,
            body: Option<String>,
            sent_at: i64,
        }
        let old: OldDataMessage = serde_json::from_str(&text).unwrap();
        assert_eq!((old.id.as_str(), old.body.as_deref(), old.sent_at), ("m2", Some("x"), 7));
        let wrapped: Content = serde_json::from_str(&serde_json::to_string(&Content::Data(dm)).unwrap()).unwrap();
        assert!(matches!(wrapped, Content::Data(d) if d.assistant.as_deref() == Some("reply")));
    }
}
