//! Encrypted server vault: syncs contacts, group keys, conversation settings and (optionally)
//! message history between the devices of an account. Records are encrypted with the vault
//! key derived from the account secret; record ids are HMACs of logical ids.
//!
//! The server stores the vault and is not trusted with it: it cannot read or forge a record,
//! but it could hand out an older copy, or one record in place of another. Against that:
//! * every record carries a version `(n, d)`: a counter that only grows (one more than the
//!   highest this device has seen, a Lamport clock) and the id of the device that wrote it.
//!   Version and record id are authenticated with the content. A device keeps the newest
//!   version of each record it wrote or applied (table `vault_versions`) and refuses anything
//!   below it; it then uploads its own copy again, so the vault heals.
//! * a device that links another one writes a manifest (the versions of every record except
//!   messages) and sends its hash inside the link payload, end to end. The new device takes
//!   those versions as the minimum before it applies anything, and asks for a new upload
//!   when the server's vault falls short. Without that manifest it applies nothing, however
//!   long the server withholds it: it keeps asking for it and shows the restore as still
//!   under way. A linking device that cannot store the manifest does not link the device.
//! * signing in with the password or the recovery phrase has no such anchor: the profile key
//!   is rotated once the restore is done, so a key the server brought back is not kept.
//! Two devices changing the same record: the higher version wins (the device id breaks a tie)
//! and the per-record rules of `apply_record` still merge what they can (accepted chats,
//! message edits and deletions, timestamps of settings).

use std::rc::Rc;
use std::time::Duration;

use libsignal_protocol::IdentityKey;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::messages::{MessageRow, NewMessage};
use super::Inner;
use crate::api::{VaultPageDto, VaultRecordDto};
use crate::content::{Content, SyncMessage};
use crate::crypto::{self, b64, unb64};
use crate::error::{CoreError, Result};
use crate::model::*;

/// Pages of 500 records one pull applies before yielding to the next sync.
const MAX_VAULT_PAGES_PER_PULL: usize = 200;
use crate::util::now_ms;

/// Records written before versions existed (no header; they count as version (0, 0)).
const VAULT_AAD: &[u8] = b"chatapp-vault-v1";
const VAULT_AAD_V2: &[u8] = b"chatapp-vault-v2";
const BLOB_V2: u8 = 2;
const HEADER_LEN: usize = 13;
const BATCH: usize = 200;
/// Entries per manifest record (a record holds at most 256 KiB).
const MANIFEST_PART: usize = 2000;
/// How long a newly linked device waits for the manifest before it reports it as late (it
/// keeps waiting: going on without it would let the server pick which copies it applies).
const FLOOR_WAIT_MS: i64 = 120_000;
/// Seconds between pulls of a device whose manifest is late (an upload of our other devices
/// still wakes it at once).
const LATE_FLOOR_PULL_SECS: u64 = 60;
/// Pulls, 10 s apart, before a started engine settles for the slow rhythm.
const SETTLING_PULLS: u32 = 6;
/// A record the server returned older than known is uploaded again at most this often.
const HEAL_EVERY_MS: i64 = 600_000;

/// Version of a record: (counter, device id), compared in that order.
type Version = (u64, u32);
/// (record id, counter, device id)
type ManifestEntry = (String, u64, u32);

/// What a linking device vouches for: the manifest records and the hash of their content.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultFloor {
    pub parts: u32,
    pub hash: String,
}

struct Known {
    version: Version,
    lid: Option<String>,
    applied: bool,
}

fn aad_v2(record_id: &str, header: &[u8]) -> Vec<u8> {
    [VAULT_AAD_V2, &[0u8], record_id.as_bytes(), &[0u8], header].concat()
}

/// `[2][n: u64 BE][d: u32 BE]` followed by the sealed content; the header and the record id
/// are authenticated with it.
fn seal_record(key: &[u8; 32], record_id: &str, version: Version, plain: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(HEADER_LEN + plain.len() + 28);
    out.push(BLOB_V2);
    out.extend_from_slice(&version.0.to_be_bytes());
    out.extend_from_slice(&version.1.to_be_bytes());
    let sealed = crypto::aead_seal(key, plain, &aad_v2(record_id, &out))?;
    out.extend_from_slice(&sealed);
    Ok(out)
}

fn open_record(key: &[u8; 32], record_id: &str, blob: &[u8]) -> Result<(Version, Vec<u8>)> {
    if blob.len() > HEADER_LEN && blob[0] == BLOB_V2 {
        let (header, sealed) = blob.split_at(HEADER_LEN);
        if let Ok(plain) = crypto::aead_open(key, sealed, &aad_v2(record_id, header)) {
            let n = u64::from_be_bytes(header[1..9].try_into().expect("8 bytes"));
            let d = u32::from_be_bytes(header[9..13].try_into().expect("4 bytes"));
            return Ok(((n, d), plain));
        }
    }
    Ok(((0, 0), crypto::aead_open(key, blob, VAULT_AAD)?))
}

/// Where a conversation points to (stable across devices, unlike local conversation ids).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum Target {
    Peer { account_id: String },
    Group { group_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "r", rename_all = "snake_case")]
enum Record {
    Deleted {
        lid: String,
    },
    Settings {
        privacy: PrivacySettings,
        /// Our rotated profile key (engine/profile_key.rs), so new devices use it too.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile_key: Option<String>,
        /// Do not disturb (engine/dnd.rs); absent in records from older versions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dnd: Option<super::dnd::DndSetting>,
        /// Call privacy settings (engine/call_settings.rs); absent in records from older versions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        calls: Option<super::call_settings::CallSettingsRecord>,
        /// Media retention period (engine/retention.rs); absent in records from older versions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        media_retention: Option<super::retention::MediaRetentionRecord>,
        /// Default disappearing timer (engine/default_timer.rs); absent in records from older versions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        default_timer: Option<super::default_timer::DefaultTimerRecord>,
        /// Media quality and auto-download rules (engine/media_settings.rs); absent in records
        /// from older versions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        media: Option<super::media_settings::MediaSettingsRecord>,
        /// Chat folders (engine/chat_folders.rs); absent in records from older versions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_folders: Option<super::chat_folders::ChatFoldersRecord>,
        /// Notification profiles and the one turned on by hand (engine/notification_profiles.rs);
        /// absent in records from older versions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notification_profiles: Option<super::notification_profiles::NotificationProfilesRecord>,
        /// When `privacy.messages_from` last changed (engine/requests.rs). The privacy settings
        /// carry no time of their own and an older version writes them without that field, so
        /// it is taken from a record only when this is newer than ours; absent in records from
        /// older versions (ours then stays).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        messages_from_at: Option<i64>,
    },
    Contact {
        account_id: String,
        number: String,
        local_name: Option<String>,
        phone: Option<String>,
        blocked: bool,
        verified: bool,
        is_contact: bool,
        profile_key: Option<String>,
        updated_at: i64,
        /// Pinned Signal identity key (base64), so a newly linked device starts with the
        /// identities this account already trusts instead of trusting the server.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity_key: Option<String>,
        /// The alias of ours through which they found us (engine/aliases.rs); absent in
        /// records from older versions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        via_alias: Option<String>,
        /// The alias of theirs through which we found them, and its display name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        found_alias: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        found_alias_name: Option<String>,
        /// How their key came to be trusted (engine/trust.rs). Absent in records from older
        /// versions, which then leave this device's origin as it is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trust_origin: Option<super::trust::TrustOrigin>,
    },
    Group {
        group_id: String,
        group_key: String,
        /// End-to-end attested member list (engine/attest.rs), so a newly linked device does
        /// not have to take the server's list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attested: Option<super::attest::Attested>,
        /// An admin ended the group for good (engine/group_admin.rs). Absent in records from
        /// older versions and for a group that goes on; an end never goes away.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ended: Option<GroupEnded>,
        /// The members' labels, removals included, each with the time it was set (the latest
        /// one wins, as between members). Absent in records from older versions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        labels: Option<Vec<VaultLabel>>,
        /// Who sets labels, once the admins chose. Absent otherwise and in older records.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        labels_rule: Option<LabelsRule>,
    },
    Conversation {
        target: Target,
        muted_until: Option<i64>,
        archived: bool,
        pinned: bool,
        disappearing_seconds: i64,
        /// Message request accepted (records from older versions: everything was accepted).
        #[serde(default = "accepted_default")]
        accepted: bool,
        /// Screenshot notices (engine/screen_capture.rs; older records: on).
        #[serde(default = "accepted_default")]
        screenshot_notices: bool,
        /// Exceptions while muted (engine/chat_alerts.rs). Absent in records from older
        /// versions, which then leave this device's exceptions as they are; this version
        /// always writes them (a chat without any: the default), so removing them syncs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notify: Option<super::chat_alerts::ChatNotify>,
        /// Marked as unread by hand, or no longer (engine/mark_unread.rs), with the time of the
        /// change. Absent when it never changed and in records from older versions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unread_mark: Option<super::mark_unread::UnreadMark>,
        /// Whether mentions of everyone get through the mute (engine/everyone.rs). Next to
        /// `notify` and not in it: an app that knows only the older exceptions writes `notify`
        /// without this, which must not read as "on". Absent then, and nothing changes here.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notify_everyone: Option<bool>,
        /// The chat is locked (engine/chat_lock.rs). Always written by this version; absent in
        /// records from older versions, which then leave this device's lock as it is.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locked: Option<bool>,
    },
    Message(Box<VaultMessage>),
    /// Versions of the records (messages aside) as a device knew them when it linked another.
    Manifest {
        part: u32,
        entries: Vec<ManifestEntry>,
    },
}

/// The end of a group, as its record keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct GroupEnded {
    by: String,
    #[serde(default)]
    at: i64,
}

/// A member's label, as the group's record keeps it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct VaultLabel {
    account: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    at: i64,
    /// Who set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct LabelsRule {
    admins_only: bool,
    at: i64,
}

/// Most labels of one group record (a group has a few hundred members at most).
const MAX_LABELS: usize = 1024;

/// The parts of each kind of record that came after the first published versions: an app
/// from before one of them writes the record without it (it does not know what it read).
/// A part added to a record later belongs here too.
const LATER_SECTIONS: &[(&str, &[&str])] = &[
    ("settings", &["media", "chat_folders", "notification_profiles"]),
    ("group", &["ended", "labels", "labels_rule"]),
    ("conversation", &["notify", "unread_mark", "notify_everyone", "locked"]),
    ("message", &["private_quote", "everyone"]),
];

/// Whether a received record lacks a part that ours (what this device would write) has.
fn lost_sections(received: &serde_json::Value, ours: &Record) -> bool {
    let Ok(ours) = serde_json::to_value(ours) else { return false };
    let kind = ours.get("r").and_then(|r| r.as_str()).unwrap_or_default();
    if received.get("r").and_then(|r| r.as_str()) != Some(kind) {
        return false; // a deletion, or ours is one
    }
    let absent = |v: Option<&serde_json::Value>| v.is_none_or(|v| v.is_null());
    // No exceptions while muted is what a record without them means already, and so is a chat
    // that is not marked as unread.
    let nothing = |section: &str, v: &serde_json::Value| match section {
        "notify" => serde_json::to_value(super::chat_alerts::ChatNotify::default()).is_ok_and(|d| d == *v),
        "unread_mark" => v["unread"] == false,
        "notify_everyone" => *v == true,
        "locked" => *v == false,
        _ => false,
    };
    LATER_SECTIONS.iter().filter(|(k, _)| *k == kind).flat_map(|(_, s)| s.iter()).any(|s| {
        absent(received.get(*s)) && ours.get(*s).is_some_and(|v| !v.is_null() && !nothing(s, v))
    })
}

/// The logical id a record belongs under (its record id is derived from it).
fn lid_of(rec: &Record) -> String {
    let target = |t: &Target| match t {
        Target::Peer { account_id } => format!("conv:peer:{account_id}"),
        Target::Group { group_id } => format!("conv:group:{group_id}"),
    };
    match rec {
        Record::Deleted { lid } => lid.clone(),
        Record::Settings { .. } => "settings".into(),
        Record::Contact { account_id, .. } => format!("contact:{account_id}"),
        Record::Group { group_id, .. } => format!("group:{group_id}"),
        Record::Conversation { target: t, .. } => target(t),
        Record::Message(m) => format!("msg:{}", m.id),
        Record::Manifest { part, .. } => format!("manifest:{part}"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultMessage {
    id: String,
    target: Target,
    sender_account_id: String,
    outgoing: bool,
    body: Option<String>,
    attachments: Vec<StoredAttachment>,
    location: Option<Location>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    contacts: Vec<SharedContact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mentions: Vec<Mention>,
    reply_to_id: Option<String>,
    forwarded: bool,
    status: String,
    sent_at: i64,
    received_at: i64,
    edited_at: Option<i64>,
    deleted: bool,
    system: Option<StoredSystemEvent>,
    reactions: Vec<(String, String)>,
    read: bool,
    /// Written by a virtual assistant ("reply" | "notice", engine/assistant): a restored
    /// history keeps the label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assistant: Option<String>,
    /// A poll with every vote and close received for it (engine/polls.rs); devices merge them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    poll: Option<super::polls::VaultPoll>,
    /// Deleted for everyone by this group admin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    deleted_by: Option<String>,
    /// A live location (engine/live_location.rs): never with a position, except the last one
    /// its sender left in the chat when stopping it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    live: Option<super::live_location::VaultLive>,
    /// Reply privately (engine/private_replies.rs): the group of the quoted message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    private_quote: Option<crate::content::PrivateQuote>,
    /// The words that mention everyone (engine/everyone.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    everyone: Option<EveryoneMention>,
}

impl Inner {
    fn mark_dirty(&self, lid: &str) {
        let _ = self
            .db
            .borrow()
            .conn
            .execute("INSERT OR IGNORE INTO vault_dirty (logical_id) VALUES (?1)", [lid]);
        self.vault_notify.notify_one();
    }

    /// Whether a change of this record made here is still to be uploaded.
    fn is_dirty(&self, lid: &str) -> Result<bool> {
        Ok(self.db.borrow().conn.query_row("SELECT EXISTS(SELECT 1 FROM vault_dirty WHERE logical_id = ?1)", [lid], |r| r.get(0))?)
    }

    pub fn vault_put_message(&self, id: &str) {
        if !self.backup_enabled() || self.temporary_mode() {
            return;
        }
        // Disappearing messages are never backed up (and must not produce tombstones either,
        // which would delete them on every device, including this one).
        if matches!(self.message_row(id), Ok(Some(m)) if m.is_disappearing()) {
            return;
        }
        self.mark_dirty(&format!("msg:{id}"));
    }

    pub fn vault_put_conversation(&self, conv_id: &str) {
        if self.temporary_mode() {
            return;
        }
        if let Ok(row) = self.conversation_row(conv_id) {
            if let Some(p) = row.peer_account_id {
                self.mark_dirty(&format!("conv:peer:{p}"));
            } else if let Some(g) = row.group_id {
                self.mark_dirty(&format!("conv:group:{g}"));
            }
        }
    }

    pub fn vault_put_contact(&self, account_id: &str) {
        self.mark_dirty(&format!("contact:{account_id}"));
    }

    pub fn vault_put_group(&self, group_id: &str) {
        self.mark_dirty(&format!("group:{group_id}"));
    }

    pub async fn vault_put_settings(&self) {
        self.mark_dirty("settings");
    }

    /// Marks a logical record as deleted (the flush will write a tombstone).
    pub fn vault_delete(&self, lid: &str) {
        self.mark_dirty(lid);
    }

    pub fn vault_backfill_messages(&self) -> Result<()> {
        self.db.borrow().conn.execute(
            "INSERT OR IGNORE INTO vault_dirty (logical_id) SELECT 'msg:' || id FROM messages WHERE expires_at IS NULL AND expires_in = 0 AND view_once = 0",
            [],
        )?;
        Ok(())
    }

    fn target_of(&self, conv_id: &str) -> Option<Target> {
        let row = self.conversation_row(conv_id).ok()?;
        match (row.peer_account_id, row.group_id) {
            (Some(p), _) => Some(Target::Peer { account_id: p }),
            (None, Some(g)) => Some(Target::Group { group_id: g }),
            _ => None,
        }
    }

    /// True for a disappearing message that still exists locally.
    fn is_ephemeral_message(&self, lid: &str) -> Result<bool> {
        Ok(match lid.strip_prefix("msg:") {
            Some(id) => matches!(self.message_row(id)?, Some(m) if m.is_disappearing()),
            None => false,
        })
    }

    /// Builds the current record for a logical id (None = nothing to store, tombstone).
    fn build_record(&self, lid: &str) -> Result<Option<Record>> {
        let db = self.db.borrow();
        if let Some(part) = lid.strip_prefix("manifest:") {
            let parts: Vec<Vec<ManifestEntry>> = db.kv_get_json("vault_manifest")?.unwrap_or_default();
            let part = part.parse::<usize>().ok();
            return Ok(part.and_then(|i| parts.get(i).cloned().map(|entries| Record::Manifest { part: i as u32, entries })));
        }
        if lid == "settings" {
            drop(db);
            return Ok(Some(Record::Settings {
                privacy: self.privacy()?,
                profile_key: self.rotated_profile_key_b64(),
                dnd: Some(self.dnd_setting()).filter(|d| d.updated_at > 0),
                calls: Some(self.call_settings_record()).filter(|c| c.updated_at > 0),
                media_retention: Some(self.media_retention_record()).filter(|r| r.updated_at > 0),
                default_timer: Some(self.default_timer_record()).filter(|r| r.updated_at > 0),
                media: Some(self.media_settings_record()).filter(|r| r.updated_at > 0),
                chat_folders: Some(self.chat_folders_record()).filter(|r| r.updated_at > 0),
                notification_profiles: Some(self.notification_profiles_record()).filter(|r| r.updated_at > 0 || r.manual.updated_at > 0),
                messages_from_at: Some(self.messages_from_at()).filter(|t| *t > 0),
            }));
        }
        if let Some(id) = lid.strip_prefix("contact:") {
            let r = db
                .conn
                .query_row(
                    "SELECT number, local_name, phone, blocked, verified, is_contact, profile_key, updated_at, via_alias, found_alias, found_alias_name, trust_origin FROM contacts WHERE account_id = ?1",
                    [id],
                    |r| {
                        Ok(Record::Contact {
                            account_id: id.to_string(),
                            number: r.get(0)?,
                            local_name: r.get(1)?,
                            phone: r.get(2)?,
                            blocked: r.get(3)?,
                            verified: r.get(4)?,
                            is_contact: r.get(5)?,
                            profile_key: r.get::<_, Option<Vec<u8>>>(6)?.map(b64),
                            updated_at: r.get(7)?,
                            identity_key: None,
                            via_alias: r.get(8)?,
                            found_alias: r.get(9)?,
                            found_alias_name: r.get(10)?,
                            trust_origin: r.get::<_, Option<String>>(11)?.and_then(|j| serde_json::from_str(&j).ok()),
                        })
                    },
                )
                .optional()?;
            let identity: Option<Vec<u8>> = db
                .conn
                .query_row("SELECT identity_key FROM identities WHERE account_id = ?1", [id], |r| r.get(0))
                .optional()?;
            return Ok(r.map(|rec| match rec {
                Record::Contact { identity_key: _, account_id, number, local_name, phone, blocked, verified, is_contact, profile_key, updated_at, via_alias, found_alias, found_alias_name, trust_origin } => {
                    Record::Contact { identity_key: identity.map(b64), account_id, number, local_name, phone, blocked, verified, is_contact, profile_key, updated_at, via_alias, found_alias, found_alias_name, trust_origin }
                }
                other => other,
            }));
        }
        if let Some(gid) = lid.strip_prefix("group:") {
            let key: Option<Option<Vec<u8>>> = db
                .conn
                .query_row("SELECT group_key FROM groups WHERE group_id = ?1", [gid], |r| r.get(0))
                .optional()?;
            let attested = db.kv_get_json::<super::attest::Attested>(&format!("group_attested:{gid}")).ok().flatten();
            let Some(k) = key.flatten() else { return Ok(None) };
            let (ended, labels_rule) = db.conn.query_row(
                "SELECT ended_by, ended_at, labels_admins_only, labels_rule_at FROM groups WHERE group_id = ?1",
                [gid],
                |r| {
                    let ended = r.get::<_, Option<String>>(0)?.map(|by| Ok::<_, rusqlite::Error>(GroupEnded { by, at: r.get::<_, Option<i64>>(1)?.unwrap_or(0) })).transpose()?;
                    let rule_at: i64 = r.get(3)?;
                    Ok((ended, (rule_at > 0).then_some(LabelsRule { admins_only: r.get(2)?, at: rule_at })))
                },
            )?;
            let labels: Vec<VaultLabel> = db
                .conn
                .prepare("SELECT account_id, label, set_at, set_by FROM group_labels WHERE group_id = ?1 ORDER BY account_id LIMIT ?2")?
                .query_map(params![gid, MAX_LABELS as i64], |r| Ok(VaultLabel { account: r.get(0)?, label: r.get(1)?, at: r.get(2)?, by: r.get(3)? }))?
                .collect::<rusqlite::Result<_>>()?;
            return Ok(Some(Record::Group {
                group_id: gid.to_string(),
                group_key: b64(k),
                attested,
                ended,
                labels: Some(labels).filter(|l| !l.is_empty()),
                labels_rule,
            }));
        }
        if let Some(rest) = lid.strip_prefix("conv:") {
            let (col, target) = if let Some(p) = rest.strip_prefix("peer:") {
                ("peer_account_id", Target::Peer { account_id: p.to_string() })
            } else if let Some(g) = rest.strip_prefix("group:") {
                ("group_id", Target::Group { group_id: g.to_string() })
            } else {
                return Ok(None);
            };
            let key = rest.split_once(':').map(|(_, k)| k).unwrap_or_default();
            let r = db
                .conn
                .query_row(
                    &format!("SELECT muted_until, archived, pinned, disappearing_seconds, accepted, screenshot_notices, id, marked_unread, marked_unread_at FROM conversations WHERE {col} = ?1"),
                    [key],
                    |r| {
                        Ok(Record::Conversation {
                            target: target.clone(),
                            muted_until: r.get(0)?,
                            archived: r.get(1)?,
                            pinned: r.get(2)?,
                            disappearing_seconds: r.get(3)?,
                            accepted: r.get(4)?,
                            screenshot_notices: r.get(5)?,
                            notify: Some(self.chat_notify(&r.get::<_, String>(6)?)),
                            unread_mark: Some(super::mark_unread::UnreadMark { unread: r.get(7)?, at: r.get(8)? }).filter(|m| m.at > 0),
                            notify_everyone: Some(self.notify_everyone(&r.get::<_, String>(6)?)),
                            locked: Some(self.chat_locked(&r.get::<_, String>(6)?)),
                        })
                    },
                )
                .optional()?;
            return Ok(r);
        }
        if let Some(id) = lid.strip_prefix("msg:") {
            drop(db);
            let Some(m) = self.message_row(id)? else { return Ok(None) };
            if m.is_disappearing() {
                return Ok(None); // disappearing messages are never backed up
            }
            let Some(target) = self.target_of(&m.conversation_id) else { return Ok(None) };
            let reactions: Vec<(String, String)> = self
                .db
                .borrow()
                .conn
                .prepare("SELECT account_id, emoji FROM reactions WHERE message_id = ?1")?
                .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let read: bool = self
                .db
                .borrow()
                .conn
                .query_row("SELECT read_local FROM messages WHERE id = ?1", [id], |r| r.get(0))?;
            let poll = if m.deleted { None } else { self.vault_poll(id) };
            let live = if m.deleted { None } else { self.vault_live(id) };
            let private_quote = if m.deleted { None } else { self.private_quote_of(id) };
            let mut vm = vault_message(m, target, reactions, read);
            vm.poll = poll;
            vm.private_quote = private_quote;
            if let Some((live, keep_position)) = live {
                if !keep_position {
                    vm.location = None;
                }
                vm.live = Some(live);
            }
            return Ok(Some(Record::Message(Box::new(vm))));
        }
        Ok(None)
    }

    async fn vault_flush(&self) -> Result<()> {
        let s = self.session()?;
        loop {
            let lids: Vec<String> = self
                .db
                .borrow()
                .conn
                .prepare("SELECT logical_id FROM vault_dirty LIMIT ?1")?
                .query_map([BATCH as i64], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            if lids.is_empty() {
                return Ok(());
            }
            let mut records = Vec::with_capacity(lids.len());
            let mut notify_devices = false;
            // One more than every version this device has seen.
            let version: Version = (self.vault_clock()? + 1, s.account.device_id);
            let mut written = Vec::with_capacity(lids.len());
            for lid in &lids {
                if self.is_ephemeral_message(lid)? {
                    continue; // exists but must stay local only
                }
                let record = self.build_record(lid)?.unwrap_or(Record::Deleted { lid: lid.clone() });
                if !lid.starts_with("msg:") {
                    notify_devices = true;
                }
                let id = crypto::vault_record_id(&s.keys.vault_key, lid);
                // A record vouched for by the device that linked us and not received yet:
                // what we hold for it is a default, not the account's state. It is not
                // written over the real one (which replaces ours when it arrives).
                if self.vault_known(&id)?.is_some_and(|k| !k.applied) {
                    continue;
                }
                let sealed = seal_record(&s.keys.vault_key, &id, version, &serde_json::to_vec(&record)?)?;
                written.push((id.clone(), lid.clone()));
                records.push(VaultRecordDto { id, data: Some(b64(sealed)), seq: 0 });
            }
            if !records.is_empty() {
                let _: serde_json::Value = s.api.put("/v1/vault/records", &json!({ "records": records })).await?;
                for (id, lid) in &written {
                    self.vault_set_version(id, version, Some(lid), true)?;
                }
                self.vault_bump_clock(version.0)?;
            }
            {
                let db = self.db.borrow();
                for lid in &lids {
                    db.conn.execute("DELETE FROM vault_dirty WHERE logical_id = ?1", [lid])?;
                }
            }
            if notify_devices {
                self.enqueue(&super::send::Job::OwnDevices { content: Content::Sync(SyncMessage::VaultUpdated) })?;
            }
        }
    }

    fn vault_clock(&self) -> Result<u64> {
        Ok(self.db.borrow().kv_get_json("vault_clock")?.unwrap_or(0))
    }

    fn vault_bump_clock(&self, n: u64) -> Result<()> {
        if n > self.vault_clock()? {
            self.db.borrow().kv_set_json("vault_clock", &n)?;
        }
        Ok(())
    }

    fn vault_known(&self, record_id: &str) -> Result<Option<Known>> {
        Ok(self
            .db
            .borrow()
            .conn
            .query_row("SELECT n, d, lid, applied FROM vault_versions WHERE record_id = ?1", [record_id], |r| {
                Ok(Known { version: (r.get::<_, i64>(0)? as u64, r.get(1)?), lid: r.get(2)?, applied: r.get(3)? })
            })
            .optional()?)
    }

    /// Remembers the version of a record; never goes back to a lower one.
    fn vault_set_version(&self, record_id: &str, version: Version, lid: Option<&str>, applied: bool) -> Result<()> {
        if self.vault_known(record_id)?.is_some_and(|k| k.version > version || (k.version == version && k.applied && !applied)) {
            return Ok(());
        }
        self.db.borrow().conn.execute(
            "INSERT INTO vault_versions (record_id, n, d, lid, applied) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(record_id) DO UPDATE SET n = excluded.n, d = excluded.d, lid = COALESCE(excluded.lid, lid), applied = excluded.applied",
            params![record_id, version.0 as i64, version.1, lid, applied],
        )?;
        Ok(())
    }

    /// Takes one record from the server. Returns whether it was applied.
    async fn vault_take(&self, key: &[u8; 32], record_id: &str, data: &str) -> Result<bool> {
        let (version, plain) = open_record(key, record_id, &unb64(data)?)?;
        self.vault_bump_clock(version.0)?;
        let known = self.vault_known(record_id)?;
        // Vouched for by the device that linked us and received only now: whatever we hold
        // for it meanwhile is a default of this device, not a change of the user's.
        let vouched = known.as_ref().is_some_and(|k| !k.applied);
        if let Some(k) = known {
            if version < k.version {
                // An older copy than the one we have (a rollback, or two devices writing at
                // once): ours stays, and goes up again so that the vault has it.
                log::warn!("vault: record {record_id} came back older than known; keeping ours");
                if let (true, Some(lid)) = (k.applied, &k.lid) {
                    // Not in a loop: a server that keeps returning the old copy gets ours
                    // once per period.
                    let last = self.vault_healed.borrow().get(record_id).copied().unwrap_or(0);
                    if now_ms() - last > HEAL_EVERY_MS {
                        self.vault_healed.borrow_mut().insert(record_id.to_string(), now_ms());
                        self.mark_dirty(lid);
                    }
                }
                return Ok(false);
            }
            if version == k.version && k.applied {
                return Ok(false); // our own write, or already applied
            }
        }
        let rec: Record = serde_json::from_slice(&plain)?;
        let lid = lid_of(&rec);
        // Records from before versions do not authenticate their id: check it here, so one
        // record cannot be served in place of another.
        if crypto::vault_record_id(key, &lid) != record_id {
            return Err(crate::error::CoreError::internal("stored under another record's id"));
        }
        // Deleted here a moment ago, and written by another device of ours before it learned of
        // that: it does not come back. The deletion is still to be uploaded, above this version.
        if matches!(&rec, Record::Message(m) if self.message_row(&m.id)?.is_none()) && self.is_dirty(&lid)? {
            self.vault_set_version(record_id, version, Some(&lid), true)?;
            return Ok(false);
        }
        if let Err(e) = self.apply_record(rec, vouched).await {
            log::warn!("vault apply: {e}");
        }
        self.vault_set_version(record_id, version, Some(&lid), true)?;
        // Written by a device of ours whose app is older than a part of the record: that part
        // is still here (a record without it changes nothing), but no longer in the vault,
        // where a device linked later would not find it. Ours goes up again.
        let received: serde_json::Value = serde_json::from_slice(&plain)?;
        // (Nearly every message has no such part: those are not read back for this.)
        let may_hold = match lid.split(':').next() {
            Some("msg") => self.private_quote_of(&lid["msg:".len()..]).is_some(),
            Some(kind) => LATER_SECTIONS.iter().any(|(k, _)| *k == kind || (*k == "conversation" && kind == "conv")),
            None => false,
        };
        if may_hold && matches!(self.build_record(&lid), Ok(Some(ours)) if lost_sections(&received, &ours)) {
            self.vault_restore_sections(record_id, &lid);
        }
        Ok(true)
    }

    /// Uploads our copy of a record that came without a part we hold, once per period for a
    /// record: an older app that keeps writing it gets ours back at that pace and no faster
    /// (the two must not answer each other without end). Inside the period it waits for it.
    fn vault_restore_sections(&self, record_id: &str, lid: &str) {
        let stamp = format!("sections:{record_id}");
        let last = self.vault_healed.borrow().get(&stamp).copied().unwrap_or(0);
        if now_ms() - last > HEAL_EVERY_MS {
            self.vault_healed.borrow_mut().insert(stamp, now_ms());
            self.vault_healed.borrow_mut().remove(&format!("later:{lid}"));
            self.mark_dirty(lid);
        } else {
            self.vault_healed.borrow_mut().insert(format!("later:{lid}"), last + HEAL_EVERY_MS);
        }
    }

    /// The uploads `vault_restore_sections` put off, once their time has come.
    fn vault_restore_due(&self) {
        let now = now_ms();
        let due: Vec<String> = self.vault_healed.borrow().iter().filter(|(k, at)| k.starts_with("later:") && **at < now).map(|(k, _)| k.clone()).collect();
        for k in due {
            self.vault_healed.borrow_mut().remove(&k);
            let lid = &k["later:".len()..];
            if let Ok(s) = self.session() {
                self.vault_healed.borrow_mut().insert(format!("sections:{}", crypto::vault_record_id(&s.keys.vault_key, lid)), now);
            }
            self.mark_dirty(lid);
        }
    }

    /// Existing device, when it links another: writes the manifest of the vault as it knows it
    /// and returns what the new device must find. An error (the server did not store it) fails
    /// the link: a device linked without an anchor would take whatever copies the server
    /// chooses to return.
    pub(super) async fn vault_write_manifest(&self) -> Result<VaultFloor> {
        let write = async {
            self.vault_flush().await?; // everything pending first, so the manifest covers it
            let entries: Vec<ManifestEntry> = {
                let db = self.db.borrow();
                let mut st = db.conn.prepare(
                    "SELECT record_id, n, d FROM vault_versions
                     WHERE applied = 1 AND lid IS NOT NULL AND lid NOT LIKE 'msg:%' AND lid NOT LIKE 'manifest:%' ORDER BY record_id",
                )?;
                let rows = st.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get(2)?)))?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            let parts: Vec<Vec<ManifestEntry>> =
                if entries.is_empty() { vec![Vec::new()] } else { entries.chunks(MANIFEST_PART).map(<[_]>::to_vec).collect() };
            let mut content = Vec::new();
            for (i, entries) in parts.iter().enumerate() {
                content.extend(serde_json::to_vec(&Record::Manifest { part: i as u32, entries: entries.clone() })?);
            }
            self.db.borrow().kv_set_json("vault_manifest", &parts)?;
            for i in 0..parts.len() {
                self.mark_dirty(&format!("manifest:{i}"));
            }
            self.vault_flush().await?;
            Ok::<_, crate::error::CoreError>(VaultFloor { parts: parts.len() as u32, hash: b64(crypto::sha256(&content)) })
        };
        write.await.inspect_err(|e| log::warn!("vault manifest: {e}"))
    }

    /// Newly linked device: loads the manifest the linking device vouched for and takes its
    /// versions as the minimum, before any record is applied. False: not there yet, wait.
    async fn vault_floor_ready(&self) -> Result<bool> {
        let s = self.session()?;
        let Some(floor) = self.db.borrow().kv_get_json::<VaultFloor>("vault_floor")? else { return Ok(true) };
        if self.db.borrow().kv_get_json::<bool>("vault_floor_seeded")?.unwrap_or(false) {
            return Ok(true);
        }
        let key = &s.keys.vault_key;
        let ids: Vec<String> = (0..floor.parts.min(1024)).map(|i| crypto::vault_record_id(key, &format!("manifest:{i}"))).collect();
        let mut found = std::collections::HashMap::new();
        let mut since = 0i64;
        for _ in 0..MAX_VAULT_PAGES_PER_PULL {
            let page: VaultPageDto = s.api.get(&format!("/v1/vault/records?since={since}&limit=500")).await?;
            for r in &page.records {
                since = since.max(r.seq);
                if let (true, Some(data)) = (ids.contains(&r.id), &r.data) {
                    found.insert(r.id.clone(), data.clone());
                }
            }
            if !page.more || page.records.is_empty() {
                break;
            }
        }
        let mut content = Vec::new();
        let mut entries: Vec<ManifestEntry> = Vec::new();
        let mut complete = true;
        for (i, id) in ids.iter().enumerate() {
            let part = found
                .get(id)
                .and_then(|d| unb64(d).ok())
                .and_then(|blob| open_record(key, id, &blob).ok())
                .and_then(|(_, plain)| match serde_json::from_slice::<Record>(&plain) {
                    Ok(Record::Manifest { part, entries }) if part as usize == i => Some((plain, entries)),
                    _ => None,
                });
            match part {
                Some((plain, e)) => {
                    content.extend(plain);
                    entries.extend(e);
                }
                None => {
                    complete = false;
                    break;
                }
            }
        }
        if complete && b64(crypto::sha256(&content)) == floor.hash {
            for (id, n, d) in &entries {
                if id.len() <= 128 {
                    self.vault_set_version(id, (*n, *d), None, false)?;
                    self.vault_bump_clock(*n)?;
                }
            }
            self.db.borrow().kv_set_json("vault_floor_seeded", &true)?;
            log::info!("vault: {} record versions vouched for by the linking device", entries.len());
            return Ok(true);
        }
        // The server does not have the manifest we were told about (yet, or any more). Nothing
        // is applied without it, however long that takes: restoring without it would let the
        // server serve any older copy of each record (a contact unblocked again, an old group
        // member list). Our other devices are asked to upload it again.
        self.vault_request_resend()?;
        if self.vault_floor_late() {
            log::warn!("vault: the manifest of the linking device has not arrived; still waiting for it");
            self.emit("vault_incomplete", &json!({ "reason": "manifest" }));
        }
        Ok(false)
    }

    /// A newly linked device that has waited longer than it should for the manifest.
    fn vault_floor_late(&self) -> bool {
        let db = self.db.borrow();
        let waiting = matches!(db.kv_get("vault_floor"), Ok(Some(_)))
            && !db.kv_get_json::<bool>("vault_floor_seeded").ok().flatten().unwrap_or(false);
        waiting && now_ms() - db.kv_get_json::<i64>("vault_floor_at").ok().flatten().unwrap_or(0) >= FLOOR_WAIT_MS
    }

    /// After a complete pull on a newly linked device: is everything vouched for there?
    fn vault_floor_check(&self) -> Result<()> {
        let seeded = self.db.borrow().kv_get_json::<bool>("vault_floor_seeded")?.unwrap_or(false);
        if !seeded || self.db.borrow().kv_get("vault_floor")?.is_none() {
            return Ok(());
        }
        let missing: i64 = self.db.borrow().conn.query_row("SELECT COUNT(*) FROM vault_versions WHERE applied = 0", [], |r| r.get(0))?;
        if missing == 0 {
            self.db.borrow().kv_delete("vault_floor")?;
            log::info!("vault: complete, as vouched for by the linking device");
        } else {
            // Withheld or rolled back by the server: our other devices upload them again.
            log::warn!("vault: {missing} records are missing or older than vouched for");
            self.emit("vault_incomplete", &json!({ "missing": missing }));
            self.vault_request_resend()?;
        }
        Ok(())
    }

    /// Asks our other devices to upload their records again (at most once a minute).
    fn vault_request_resend(&self) -> Result<()> {
        let last: i64 = self.db.borrow().kv_get_json("vault_resend_asked")?.unwrap_or(0);
        if now_ms() - last < 60_000 {
            return Ok(());
        }
        self.db.borrow().kv_set_json("vault_resend_asked", &now_ms())?;
        self.enqueue(&super::send::Job::OwnDevices { content: Content::Sync(SyncMessage::VaultResend) })
    }

    /// A device of ours asked for the records again: everything except messages goes up under
    /// new versions, the last manifest included.
    pub(super) fn vault_resend_all(&self) -> Result<()> {
        let last: i64 = self.db.borrow().kv_get_json("vault_resent")?.unwrap_or(0);
        if now_ms() - last < 30_000 {
            return Ok(());
        }
        self.db.borrow().kv_set_json("vault_resent", &now_ms())?;
        let lids: Vec<String> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare("SELECT lid FROM vault_versions WHERE applied = 1 AND lid IS NOT NULL AND lid NOT LIKE 'msg:%'")?;
            let rows = st.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for lid in &lids {
            self.mark_dirty(lid);
        }
        Ok(())
    }

    /// Once per database: records written before versions existed go up again with one.
    fn vault_upgrade_v2(&self) -> Result<()> {
        if self.db.borrow().kv_get_json::<bool>("vault_v2")?.unwrap_or(false) {
            return Ok(());
        }
        let ids = |sql: &str| -> Result<Vec<String>> {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(sql)?;
            let rows = st.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        self.mark_dirty("settings");
        for id in ids("SELECT account_id FROM contacts")? {
            self.vault_put_contact(&id);
        }
        for id in ids("SELECT group_id FROM groups")? {
            self.vault_put_group(&id);
        }
        for id in ids("SELECT id FROM conversations")? {
            self.vault_put_conversation(&id);
        }
        if self.backup_enabled() && !self.temporary_mode() {
            self.vault_backfill_messages()?;
        }
        self.db.borrow().kv_set_json("vault_v2", &true)
    }

    /// Pulls what changed in the vault. False: a newly linked device still waits for the
    /// manifest (nothing was applied, and nothing must be written yet).
    async fn vault_pull(&self) -> Result<bool> {
        let s = self.session()?;
        let restoring: bool = self.db.borrow().kv_get_json("restore_pending")?.unwrap_or(false);
        if !self.vault_floor_ready().await? {
            if restoring {
                // The interface keeps showing the restore as under way (not as done).
                self.emit("history_sync", &json!({ "done": false, "records": 0, "waiting": "manifest" }));
            }
            return Ok(false);
        }
        let mut applied = 0usize;
        let mut complete = false;
        // A server answering `more: true` forever must not keep this loop (and the device)
        // busy: the rest is pulled by the next sync.
        for page_no in 0.. {
            if page_no >= MAX_VAULT_PAGES_PER_PULL {
                log::warn!("vault: stopping after {page_no} pages; continuing at the next sync");
                break;
            }
            let since: i64 = self.db.borrow().kv_get_json("vault_seq")?.unwrap_or(0);
            let page: VaultPageDto = s.api.get(&format!("/v1/vault/records?since={since}&limit=500")).await?;
            let mut max_seq = since;
            for r in &page.records {
                max_seq = max_seq.max(r.seq);
                let Some(data) = &r.data else { continue };
                match self.vault_take(&s.keys.vault_key, &r.id, data).await {
                    Ok(true) => applied += 1,
                    Ok(false) => {}
                    Err(e) => log::warn!("vault record {}: {e}", r.id),
                }
            }
            self.db.borrow().kv_set_json("vault_seq", &max_seq)?;
            if restoring {
                self.emit("history_sync", &json!({ "done": false, "records": applied }));
            }
            if !page.more {
                complete = true;
                break;
            }
        }
        if restoring {
            self.db.borrow().kv_set_json("restore_pending", &false)?;
            self.emit("history_sync", &json!({ "done": true, "records": applied }));
            // Pull groups and profiles now that keys are known.
            self.sync_all_groups().await;
            let me = self.me()?;
            let _ = self.fetch_profile(&me).await;
            self.refresh_stale_profiles().await;
        }
        if complete {
            self.vault_floor_check()?;
            // Restored with nothing but the server's vault: the profile key found there may
            // be one we had rotated away from. A new one replaces it.
            if self.db.borrow().kv_get_json::<bool>("restore_unanchored")?.unwrap_or(false) {
                self.db.borrow().kv_delete("restore_unanchored")?;
                self.request_profile_key_rotation()?;
            }
        }
        Ok(true)
    }

    async fn conv_for_target(&self, target: &Target) -> Result<String> {
        match target {
            Target::Peer { account_id } => self.ensure_direct_conversation(account_id, false).await,
            Target::Group { group_id } => self.create_group_conversation(group_id),
        }
    }

    /// `vouched`: see `vault_take` (the record wins over what this device holds).
    async fn apply_record(&self, rec: Record, vouched: bool) -> Result<()> {
        match rec {
            Record::Deleted { lid } => {
                if let Some(id) = lid.strip_prefix("msg:") {
                    // Disappearing messages expire on their own; ignore (old, buggy) tombstones.
                    if matches!(self.message_row(id)?, Some(m) if !m.is_disappearing()) {
                        // Deleted on another device.
                        let conv = self.message_row(id)?.map(|m| m.conversation_id);
                        self.drop_marks(id);
                        self.db.borrow().conn.execute("DELETE FROM messages WHERE id = ?1", [id])?;
                        if let Some(c) = conv {
                            self.emit("message_deleted", &json!({ "conversation_id": c, "message_id": id }));
                            self.emit_replies_to(id);
                            self.emit_conversation(&c);
                        }
                    }
                }
            }
            Record::Settings { mut privacy, profile_key, dnd, calls, media_retention, default_timer, media, chat_folders, notification_profiles, messages_from_at } => {
                // "Messages from new people": the newest change wins; otherwise ours stays.
                match messages_from_at {
                    Some(at) if at > self.messages_from_at() => self.set_messages_from_at(at)?,
                    _ => privacy.messages_from = self.privacy()?.messages_from,
                }
                if let Some(p) = notification_profiles {
                    self.apply_synced_notification_profiles(p)?;
                }
                if let Some(m) = media {
                    self.apply_synced_media_settings(m)?;
                }
                if let Some(f) = chat_folders {
                    self.apply_synced_chat_folders(f)?;
                }
                if let Some(t) = default_timer {
                    self.apply_synced_default_timer(t)?;
                }
                if let Some(r) = media_retention {
                    self.apply_synced_media_retention(r)?;
                }
                self.db.borrow().kv_set_json("privacy", &privacy)?;
                if let Some(d) = dnd {
                    self.apply_synced_dnd(d)?;
                }
                if let Some(c) = calls {
                    self.apply_synced_call_settings(c)?;
                }
                if let Some(k) = profile_key.as_deref().and_then(|k| unb64(k).ok()) {
                    self.set_rotated_profile_key(&k, false)?;
                }
            }
            Record::Contact { account_id, number, local_name, phone, blocked, verified, is_contact, profile_key, updated_at, identity_key, via_alias, found_alias, found_alias_name, trust_origin } => {
                if let Some(key) = identity_key.as_deref().and_then(|k| unb64(k).ok()) {
                    // The rest of the record is still good.
                    if let Err(e) = self.pin_identity(&account_id, &key) {
                        log::error!("vault identity for {account_id}: {e}");
                    }
                }
                let local_updated: Option<i64> = self
                    .db
                    .borrow()
                    .conn
                    .query_row("SELECT updated_at FROM contacts WHERE account_id = ?1", [&account_id], |r| r.get(0))
                    .optional()?;
                if !vouched && local_updated.map(|u| u > updated_at).unwrap_or(false) {
                    return Ok(());
                }
                let pk = profile_key.and_then(|k| unb64(&k).ok());
                let found_alias = found_alias.as_deref().and_then(super::aliases::normalize_alias);
                let found_alias_name = found_alias_name.as_deref().filter(|_| found_alias.is_some()).and_then(super::aliases::clean_alias_name);
                // Kept as received (kinds this version does not know included), bounded.
                let trust_origin = trust_origin.and_then(|o| serde_json::to_string(&o).ok()).filter(|j| j.len() <= 1024);
                self.db.borrow().conn.execute(
                    "INSERT INTO contacts (account_id, number, local_name, phone, blocked, verified, is_contact, profile_key, updated_at, via_alias, found_alias, found_alias_name, trust_origin)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                     ON CONFLICT(account_id) DO UPDATE SET number = CASE WHEN excluded.number = '' THEN contacts.number ELSE excluded.number END,
                        local_name = excluded.local_name, phone = excluded.phone, blocked = excluded.blocked,
                        verified = excluded.verified, is_contact = excluded.is_contact,
                        profile_key = COALESCE(excluded.profile_key, contacts.profile_key), updated_at = excluded.updated_at,
                        via_alias = COALESCE(excluded.via_alias, contacts.via_alias),
                        found_alias_name = CASE WHEN excluded.found_alias IS NULL THEN contacts.found_alias_name ELSE excluded.found_alias_name END,
                        found_alias = COALESCE(excluded.found_alias, contacts.found_alias),
                        trust_origin = COALESCE(excluded.trust_origin, contacts.trust_origin)",
                    params![account_id, number, local_name, phone, blocked, verified, is_contact, pk, updated_at, via_alias.as_deref().and_then(super::aliases::normalize_alias), found_alias, found_alias_name, trust_origin],
                )?;
                if let Ok(c) = self.contact_model(&account_id) {
                    self.emit("contact_updated", &c);
                    self.nearby_check_contact(&account_id);
                }
                // The chat with them shows the saved name and whether they are a contact:
                // the interface is told, as on the device where the contact was saved.
                if let Ok(Some(conv)) = self.conversation_id_for_peer(&account_id) {
                    self.emit_conversation(&conv);
                }
            }
            Record::Group { group_id, group_key, attested, ended, labels, labels_rule } => {
                // Our own devices' list wins over a TOFU one, never over a newer snapshot.
                if let Some(mut a) = attested {
                    let take = match self.attested(&group_id) {
                        None => true,
                        Some(cur) => {
                            // A device of ours that does not keep removals leaves them out.
                            a.keep_removals(&cur.removed, &self.me()?);
                            cur.tofu || a.revision >= cur.revision
                        }
                    };
                    if take {
                        // Written before that device heard of a join by link that we know of.
                        self.keep_link_joins(&group_id, &mut a, &self.me()?, &group_key)?;
                        self.set_attested(&group_id, &a)?;
                    }
                }
                if self.store_group_key(&group_id, &unb64(&group_key)?)? {
                    let _ = self.sync_group(&group_id, None).await;
                }
                // What our own devices hold of the group's labels and of its end (they checked
                // who sent them, engine/group_admin.rs). Each merges as between members: the
                // latest label and rule win, an end stays. A record without them changes nothing.
                let mut changed = false;
                if let Some(rule) = labels_rule.filter(|r| r.at > 0) {
                    changed |= self.store_labels_rule(&group_id, rule.admins_only, rule.at)?;
                }
                for l in labels.unwrap_or_default().into_iter().take(MAX_LABELS).filter(|l| crate::util::is_id(&l.account)) {
                    let by = l.by.filter(|b| crate::util::is_id(b)).unwrap_or_else(|| l.account.clone());
                    changed |= self.store_label(&group_id, &crate::content::MemberLabel { account: l.account, label: l.label, at: l.at.max(0) }, &by)?;
                }
                if changed {
                    self.emit_group(&group_id);
                }
                if let Some(end) = ended.filter(|e| crate::util::is_id(&e.by)) {
                    let at = end.at.max(0);
                    let n = self.db.borrow().conn.execute(
                        "UPDATE groups SET ended_by = ?2, ended_at = ?3 WHERE group_id = ?1 AND ended_by IS NULL",
                        params![group_id, end.by, at],
                    )?;
                    if n > 0 {
                        // The notice in the chat, as on the device that saw the group end.
                        if let Some(conv) = self.conversation_id_for_group(&group_id)? {
                            self.insert_system_message(&conv, "group_ended", Some(end.by.clone()), vec![], None, Some(format!("end-{group_id}")), at)?;
                        }
                        self.emit_group(&group_id);
                    }
                }
            }
            Record::Conversation { target, muted_until, archived, pinned, disappearing_seconds, accepted, screenshot_notices, notify, unread_mark, notify_everyone, locked } => {
                let conv = self.conv_for_target(&target).await?;
                // Acceptance only ever goes one way (a stale record must not turn a chat back
                // into a request).
                self.db.borrow().conn.execute(
                    "UPDATE conversations SET muted_until = ?2, archived = ?3, pinned = ?4, disappearing_seconds = ?5,
                        accepted = MAX(accepted, ?6), screenshot_notices = ?7 WHERE id = ?1",
                    params![conv, muted_until, archived, pinned, disappearing_seconds, accepted, screenshot_notices],
                )?;
                // A record from a version before the exceptions says nothing about them.
                if let Some(n) = notify {
                    self.set_chat_notify(&conv, n)?;
                }
                if let Some(on) = notify_everyone {
                    self.set_notify_everyone(&conv, on)?;
                }
                if let Some(on) = locked {
                    self.set_chat_locked(&conv, on)?;
                }
                if let Some(m) = unread_mark {
                    self.merge_unread_mark(&conv, m)?;
                }
                self.emit_conversation(&conv);
            }
            Record::Manifest { .. } => {} // read by `vault_floor_ready`
            Record::Message(m) => {
                if !crate::util::is_id(&m.id) {
                    return Ok(());
                }
                let conv = self.conv_for_target(&m.target).await?;
                let everyone = super::everyone::sanitize_everyone(m.body.as_deref(), m.everyone.as_ref(), &m.mentions).filter(|_| !m.deleted);
                let exists = self.message_row(&m.id)?;
                if let Some(existing) = exists {
                    // A record only moves a message forward (newer edit, deletion): a stale copy
                    // uploaded before an edit must not bring the old text back.
                    let newer_edit = match (m.edited_at, existing.edited_at) {
                        (Some(a), Some(b)) => a > b,
                        (Some(_), None) => true,
                        _ => false,
                    };
                    if m.deleted && !existing.deleted {
                        self.db.borrow().conn.execute(
                            "UPDATE messages SET deleted = 1, body = NULL, edit_history_json = NULL WHERE id = ?1",
                            [&m.id],
                        )?;
                        // A deleted poll goes with its votes (engine/polls.rs).
                        self.drop_poll(&m.id)?;
                        self.emit_replies_to(&m.id);
                        if let Some(by) = m.deleted_by.as_deref().filter(|b| crate::util::is_id(b)) {
                            self.set_deleted_by(&m.id, by)?;
                        }
                    } else if newer_edit && !existing.deleted {
                        let mentions_json = (!m.mentions.is_empty()).then(|| serde_json::to_string(&m.mentions)).transpose()?;
                        self.apply_edit(&m.id, m.body.as_deref().unwrap_or(""), mentions_json, everyone.as_ref(), m.edited_at.unwrap_or(m.sent_at))?;
                    }
                    let db = self.db.borrow();
                    db.conn.execute("UPDATE messages SET read_local = MAX(read_local, ?2) WHERE id = ?1", params![m.id, m.read])?;
                    let rank = |s: &str| ["failed", "pending", "sent", "delivered", "read"].iter().position(|x| *x == s).unwrap_or(0);
                    // Our other devices store their sync copy as "sent" even while this device
                    // still waits for the recipient to have a device (engine/send.rs).
                    let waiting = existing.status_reason.as_deref() == Some("no_devices") && existing.status == "pending";
                    if rank(&m.status) > rank(&existing.status) && !waiting {
                        db.conn.execute("UPDATE messages SET status = ?2 WHERE id = ?1", params![m.id, m.status])?;
                    }
                } else {
                    // Media past the retention limit is stored erased by `insert_message`.
                    let attachments = m.attachments.iter().filter_map(restored_attachment).collect();
                    // A call entry backed up before calls disappeared with their chat: in a chat
                    // with a timer it gets the deadline it would have had (and goes at once if
                    // that is past), instead of staying forever on the restored device.
                    let call_timer = m
                        .system
                        .as_ref()
                        .filter(|s| s.kind == "call")
                        .and_then(|_| self.conversation_row(&conv).ok())
                        .map(|c| c.disappearing_seconds)
                        .filter(|t| *t > 0)
                        .unwrap_or(0);
                    self.insert_message(NewMessage {
                        id: m.id.clone(),
                        conversation_id: conv.clone(),
                        sender_account_id: m.sender_account_id.clone(),
                        sender_device: 0,
                        outgoing: m.outgoing,
                        body: if m.deleted { None } else { m.body.clone() },
                        attachments,
                        location: m.location.clone(),
                        contacts: m.contacts.clone(),
                        mentions: m.mentions.clone(),
                        reply_to_id: m.reply_to_id.clone(),
                        forwarded: m.forwarded,
                        status: m.status.clone(),
                        sent_at: m.sent_at,
                        received_at: m.received_at,
                        expires_in: call_timer,
                        expires_at: (call_timer > 0).then(|| m.sent_at.saturating_add(call_timer.saturating_mul(1000))),
                        system: m.system.clone(),
                        assistant: super::assistant::normalize_label(m.assistant.as_deref()),
                        wants_human: false,
                        assistant_meta: None,
                        // Sessions are not in the vault: a restored message belongs to none
                        // (with sessions on, to the legacy session).
                        session_id: None,
                    })?;
                    let db = self.db.borrow();
                    db.conn.execute(
                        "UPDATE messages SET read_local = ?2, edited_at = ?3, deleted = ?4,
                            deleted_by = CASE WHEN ?4 THEN ?5 END WHERE id = ?1",
                        params![m.id, m.read || m.outgoing, m.edited_at, m.deleted, m.deleted_by.as_deref().filter(|b| crate::util::is_id(b))],
                    )?;
                    drop(db);
                    if let Some(e) = &everyone {
                        self.restore_everyone(&m.id, e)?;
                    }
                }
                if let Some(vp) = m.poll.as_ref().filter(|_| !m.deleted) {
                    self.restore_vault_poll(&m.id, &conv, vp)?;
                }
                if let Some(vl) = m.live.as_ref().filter(|_| !m.deleted) {
                    self.restore_vault_live(&m.id, &conv, &m.sender_account_id, m.sent_at, vl)?;
                }
                let direct = matches!(m.target, Target::Peer { .. });
                if let Some(mut pq) = m.private_quote.clone().filter(|_| !m.deleted) {
                    if crate::sanitize::sanitize_private_quote(&mut pq, direct, m.reply_to_id.as_deref()) {
                        self.store_private_quote(&m.id, &pq)?;
                    }
                }
                {
                    let db = self.db.borrow();
                    db.conn.execute("DELETE FROM reactions WHERE message_id = ?1", [&m.id])?;
                    for (acct, emoji) in &m.reactions {
                        db.conn.execute(
                            "INSERT OR REPLACE INTO reactions (message_id, account_id, emoji, ts) VALUES (?1, ?2, ?3, ?4)",
                            params![m.id, acct, emoji, m.sent_at],
                        )?;
                    }
                }
                self.recount_unread(&conv)?;
                self.emit_message(&m.id, false);
                self.emit_conversation(&conv);
            }
        }
        Ok(())
    }

    pub(super) async fn vault_loop(self: Rc<Self>) {
        let mut pulled_once = false;
        // Complete pulls since this engine started.
        let mut pulls = 0u32;
        loop {
            if self.ws_out.borrow().is_some() {
                if let Err(e) = self.vault_upgrade_v2() {
                    log::info!("vault upgrade: {e}");
                }
                // Pull first: what we write next is versioned above everything seen so far.
                match self.vault_pull().await {
                    Ok(ready) => {
                        pulled_once = ready;
                        if ready {
                            pulls = pulls.saturating_add(1);
                            self.vault_restore_due();
                            if let Err(e) = self.vault_flush().await {
                                log::info!("vault flush: {e}");
                            }
                        }
                    }
                    Err(e) => log::info!("vault pull: {e}"),
                }
            }
            let notify = self.vault_notify.clone();
            // A newly linked device still short of what was vouched for looks again soon.
            let incomplete = matches!(self.db.borrow().kv_get("vault_floor"), Ok(Some(_)));
            // So does a device that just started: another device of ours may be uploading
            // records at this very moment, and it tells only the devices it knows about (a
            // device that signed in seconds ago is not one of them yet).
            // One whose manifest is late looks less often (it reads the whole vault each time).
            let wait = if self.vault_floor_late() {
                LATE_FLOOR_PULL_SECS
            } else if pulled_once && !incomplete && pulls > SETTLING_PULLS {
                300
            } else {
                10
            };
            tokio::select! {
                _ = notify.notified() => {
                    // Coalesce bursts of writes.
                    crate::platform::rt::sleep(Duration::from_millis(500)).await;
                }
                _ = crate::platform::rt::sleep(Duration::from_secs(wait)) => {}
            }
            let _ = now_ms();
        }
    }
}

/// An attachment as backed up / restored: uploaded ones as a pointer to download again, media
/// erased by the retention (engine/retention.rs) as its stub (no key, nothing to download).
fn restored_attachment(a: &StoredAttachment) -> Option<StoredAttachment> {
    if super::retention::is_expired(a) {
        Some(super::retention::expired_attachment(a, a.expired_at.unwrap_or_else(now_ms)))
    } else if a.cdn_id.is_some() {
        Some(StoredAttachment { local_path: None, download_state: "pending".into(), revealed: false, ..a.clone() })
    } else {
        None
    }
}

fn vault_message(m: MessageRow, target: Target, reactions: Vec<(String, String)>, read: bool) -> VaultMessage {
    VaultMessage {
        id: m.id,
        target,
        sender_account_id: m.sender_account_id,
        outgoing: m.outgoing,
        body: m.body,
        attachments: m.attachments.iter().filter_map(restored_attachment).collect(),
        location: m.location,
        contacts: m.contacts,
        mentions: m.mentions,
        reply_to_id: m.reply_to_id,
        forwarded: m.forwarded,
        status: m.status,
        sent_at: m.sent_at,
        received_at: m.received_at,
        edited_at: m.edited_at,
        deleted: m.deleted,
        system: m.system,
        reactions,
        read,
        assistant: m.assistant,
        poll: None,
        deleted_by: m.deleted_by,
        live: None,
        private_quote: None,
        everyone: m.everyone,
    }
}

// --- local backups (engine/backup.rs) -----------------------------------------------------
// A backup file holds the same records as the vault, so restoring one goes through the same
// rules as a vault pull: content only, never a session or key of this device.

/// What a restored record was.
pub(super) enum RestoredRecord {
    Message,
    Other,
    Skipped,
}

impl Inner {
    /// The logical ids of a local backup, messages apart: settings, contacts, groups, chats.
    pub(super) fn backup_lids(&self) -> Result<Vec<String>> {
        let db = self.db.borrow();
        let mut lids = vec!["settings".to_string()];
        let col = |sql: &str| -> Result<Vec<String>> {
            Ok(db.conn.prepare(sql)?.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<_>>()?)
        };
        lids.extend(col("SELECT account_id FROM contacts ORDER BY account_id")?.into_iter().map(|a| format!("contact:{a}")));
        lids.extend(col("SELECT group_id FROM groups WHERE group_key IS NOT NULL ORDER BY group_id")?.into_iter().map(|g| format!("group:{g}")));
        lids.extend(col("SELECT peer_account_id FROM conversations WHERE peer_account_id IS NOT NULL")?.into_iter().map(|p| format!("conv:peer:{p}")));
        lids.extend(col("SELECT group_id FROM conversations WHERE group_id IS NOT NULL")?.into_iter().map(|g| format!("conv:group:{g}")));
        Ok(lids)
    }

    /// The messages a local backup holds, oldest first: never disappearing or view-once ones.
    pub(super) fn backup_message_ids(&self) -> Result<Vec<String>> {
        let db = self.db.borrow();
        let ids = db
            .conn
            .prepare("SELECT id FROM messages WHERE expires_at IS NULL AND expires_in = 0 AND view_once = 0 ORDER BY sent_at, id")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }

    /// The record of `lid` as a backup stores it (JSON), `None` when there is none.
    pub(super) fn backup_record(&self, lid: &str) -> Result<Option<Vec<u8>>> {
        Ok(match self.build_record(lid)? {
            Some(r) => Some(serde_json::to_vec(&r)?),
            None => None,
        })
    }

    /// The logical ids of the chats this device has.
    pub(super) fn conversation_lids(&self) -> Result<std::collections::HashSet<String>> {
        Ok(self.backup_lids()?.into_iter().filter(|l| l.starts_with("conv:")).collect())
    }

    /// Applies one record of a backup file. Newer data on this device wins (as for a vault
    /// record nobody vouched for). The profile key is left to the vault, so an old backup
    /// cannot bring back a key rotated since.
    ///
    /// A backup is older than this device, and two kinds of settings carry no time to tell
    /// which is newer: those of a chat (mute, archive, pin, timer, screenshot notices, the
    /// exceptions) and the privacy settings. They are restored only where this device has
    /// none: a chat that was here before the restore (`existing`, its logical ids when the
    /// restore began) keeps its own, and so do privacy settings once stored here.
    ///
    /// What the restore changed goes to the server vault too, for the other devices; what it
    /// left as it was does not (the vault has it, or a newer one).
    pub(super) async fn restore_backup_record(&self, data: &[u8], existing: &std::collections::HashSet<String>) -> Result<RestoredRecord> {
        let Ok(rec) = serde_json::from_slice::<Record>(data) else { return Ok(RestoredRecord::Skipped) };
        let mut rec = match rec {
            Record::Deleted { .. } | Record::Manifest { .. } => return Ok(RestoredRecord::Skipped),
            Record::Message(m) if !crate::util::is_id(&m.id) => return Ok(RestoredRecord::Skipped),
            other => other,
        };
        if let Record::Settings { profile_key, .. } = &mut rec {
            *profile_key = None;
        }
        let lid = lid_of(&rec);
        match &mut rec {
            Record::Settings { privacy, messages_from_at, .. } => {
                if self.db.borrow().kv_get("privacy")?.is_some() {
                    *privacy = self.privacy()?;
                    *messages_from_at = None;
                }
            }
            Record::Conversation { target, accepted, .. } if existing.contains(&lid) => {
                // Only the acceptance, which ever goes one way.
                if *accepted {
                    let conv = self.conv_for_target(target).await?;
                    let n = self.db.borrow().conn.execute("UPDATE conversations SET accepted = 1 WHERE id = ?1 AND accepted = 0", [&conv])?;
                    if n > 0 {
                        self.emit_conversation(&conv);
                        self.vault_put_conversation(&conv);
                    }
                }
                return Ok(RestoredRecord::Other);
            }
            _ => {}
        }
        let message = match &rec {
            Record::Message(m) => Some(m.id.clone()),
            _ => None,
        };
        // Compared as the vault would store it, before and after: only a change goes up.
        let before = self.backup_record(&lid)?;
        self.apply_record(rec, false).await?;
        let changed = self.backup_record(&lid)? != before;
        Ok(match message {
            Some(id) => {
                if changed {
                    self.vault_put_message(&id);
                }
                RestoredRecord::Message
            }
            None => {
                if changed && !self.temporary_mode() {
                    self.mark_dirty(&lid);
                }
                RestoredRecord::Other
            }
        })
    }
}

impl Inner {
    /// Pins an identity learned by another of our devices (or checked against the key
    /// transparency log for the safety number); never replaces a pinned one.
    pub(super) fn pin_identity(&self, account_id: &str, key: &[u8]) -> Result<()> {
        // No honest account has a key that agrees with every other key on the same value.
        if IdentityKey::decode(key).is_ok_and(|k| !crate::nearby_wire::usable_key(k.public_key())) {
            return Err(CoreError::invalid("not a usable identity key"));
        }
        let db = self.db.borrow();
        let existing: Option<Vec<u8>> = db
            .conn
            .query_row("SELECT identity_key FROM identities WHERE account_id = ?1", [account_id], |r| r.get(0))
            .optional()?;
        match existing {
            None => {
                db.conn.execute(
                    "INSERT INTO identities (account_id, identity_key, first_seen) VALUES (?1, ?2, ?3)",
                    params![account_id, key, crate::util::now_ms()],
                )?;
            }
            Some(old) if old != key => {
                log::error!("vault identity for {account_id} differs from the pinned one; keeping the pinned key");
            }
            Some(_) => {}
        }
        Ok(())
    }
}

fn accepted_default() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_bound_to_their_id_and_version() {
        let key = [3u8; 32];
        let blob = seal_record(&key, "id-a", (7, 2), b"content").unwrap();
        assert_eq!(open_record(&key, "id-a", &blob).unwrap(), ((7, 2), b"content".to_vec()));
        // Served under another record's id.
        assert!(open_record(&key, "id-b", &blob).is_err());
        // A changed version (header) or content.
        for i in [1, 8, 9, 12, HEADER_LEN + 13] {
            let mut bad = blob.clone();
            bad[i] ^= 1;
            assert!(open_record(&key, "id-a", &bad).is_err(), "byte {i}");
        }
        // The header removed (to pass it off as a record from before versions).
        assert!(open_record(&key, "id-a", &blob[HEADER_LEN..]).is_err());
        assert!(open_record(&[4u8; 32], "id-a", &blob).is_err());
    }

    #[test]
    fn records_from_before_versions_count_as_the_lowest_version() {
        let key = [3u8; 32];
        let legacy = crypto::aead_seal(&key, b"old", VAULT_AAD).unwrap();
        assert_eq!(open_record(&key, "any", &legacy).unwrap(), ((0, 0), b"old".to_vec()));
        // Also when its random nonce happens to start like a versioned record.
        let mut tries = 0;
        loop {
            let l = crypto::aead_seal(&key, b"old", VAULT_AAD).unwrap();
            tries += 1;
            if l[0] == BLOB_V2 || tries > 20_000 {
                assert_eq!(open_record(&key, "any", &l).unwrap().0, (0, 0));
                break;
            }
        }
    }

    #[test]
    fn versions_order_by_counter_then_device() {
        let (a, b, c): (Version, Version, Version) = ((5, 9), (6, 1), (6, 2));
        assert!(a < b && b < c && (0, 0) < a);
    }

    /// Contact records across versions: one from an older version (no trust origin) still
    /// reads, a new one round-trips its origin, and fields a later version may add are
    /// ignored (which is also how the older versions read the new field).
    #[test]
    fn contact_records_across_versions() {
        let old = r#"{"r":"contact","account_id":"a","number":"1234567812345678","local_name":null,"phone":null,
            "blocked":false,"verified":true,"is_contact":true,"profile_key":null,"updated_at":5}"#;
        match serde_json::from_str::<Record>(old).unwrap() {
            Record::Contact { trust_origin, verified, .. } => assert!(trust_origin.is_none() && verified),
            _ => panic!("not a contact"),
        }
        let origin = super::super::trust::TrustOrigin { kind: "scanned".into(), by: None, at: 9 };
        let rec = Record::Contact {
            account_id: "a".into(),
            number: "1234567812345678".into(),
            local_name: None,
            phone: None,
            blocked: false,
            verified: true,
            is_contact: true,
            profile_key: None,
            updated_at: 5,
            identity_key: None,
            via_alias: None,
            found_alias: None,
            found_alias_name: None,
            trust_origin: Some(origin.clone()),
        };
        let json = serde_json::to_string(&rec).unwrap();
        assert!(json.contains(r#""trust_origin":{"kind":"scanned","at":9}"#), "{json}");
        match serde_json::from_str::<Record>(&json).unwrap() {
            Record::Contact { trust_origin, .. } => assert_eq!(trust_origin, Some(origin)),
            _ => panic!("not a contact"),
        }
        let later = json.replace(r#""r":"contact","#, r#""r":"contact","from_a_later_version":[1,2],"#);
        assert!(matches!(serde_json::from_str::<Record>(&later).unwrap(), Record::Contact { .. }));
        // Without an origin the field is left out, as older versions write the record.
        let none = Record::Contact {
            account_id: "a".into(),
            number: String::new(),
            local_name: None,
            phone: None,
            blocked: false,
            verified: false,
            is_contact: false,
            profile_key: None,
            updated_at: 0,
            identity_key: None,
            via_alias: None,
            found_alias: None,
            found_alias_name: None,
            trust_origin: None,
        };
        assert!(!serde_json::to_string(&none).unwrap().contains("trust_origin"));
    }

    /// A newly linked device short of its manifest is "late" after the wait, and stays so
    /// (nothing turns the wait into a restore without the anchor) until the manifest arrives.
    #[tokio::test]
    async fn a_missing_manifest_is_late_but_never_given_up_on() {
        struct NoEvents;
        impl crate::EventSink for NoEvents {
            fn emit(&self, _: &str, _: serde_json::Value) {}
        }
        let dir = tempfile::tempdir().unwrap();
        let core = crate::Core::start(crate::CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: std::sync::Arc::new(NoEvents),
        })
        .unwrap();
        core.run(|i| async move {
            assert!(!i.vault_floor_late(), "signed in without a link: nothing to wait for");
            i.db.borrow().kv_set_json("vault_floor", &VaultFloor { parts: 1, hash: "h".into() })?;
            i.db.borrow().kv_set_json("vault_floor_at", &now_ms())?;
            assert!(!i.vault_floor_late(), "just linked");
            i.db.borrow().kv_set_json("vault_floor_at", &(now_ms() - FLOOR_WAIT_MS))?;
            assert!(i.vault_floor_late());
            i.db.borrow().kv_set_json("vault_floor_at", &0i64)?;
            assert!(i.vault_floor_late(), "however long it has been");
            assert!(i.db.borrow().kv_get("vault_floor")?.is_some(), "the anchor is kept");
            assert!(i.db.borrow().kv_get("restore_unanchored")?.is_none());
            i.db.borrow().kv_set_json("vault_floor_seeded", &true)?;
            assert!(!i.vault_floor_late(), "the manifest arrived");
            Ok(())
        })
        .await
        .unwrap();
    }

    /// "Messages from new people" (`privacy.messages_from`): a settings record from an older
    /// app (no field, no time) leaves ours; a newer change from another device wins, an older
    /// one loses; and the record this version writes carries the time.
    #[tokio::test]
    async fn messages_from_follows_the_newest_change() {
        use super::super::backup::test_support::core;
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            let mut mine = i.privacy()?;
            assert_eq!(mine.messages_from, "requests", "the default");
            mine.messages_from = "everyone".into();
            i.db.borrow().kv_set_json("privacy", &mine)?;
            i.set_messages_from_at(1_000)?;

            let old = r#"{"r":"settings","privacy":{"last_seen":"nobody","read_receipts":false,"typing_indicators":true}}"#;
            i.apply_record(serde_json::from_str(old)?, false).await?;
            let p = i.privacy()?;
            assert_eq!(p.messages_from, "everyone", "an older app's record leaves ours");
            assert_eq!((p.last_seen.as_str(), p.read_receipts), ("nobody", false), "the rest of it applies");

            let older = r#"{"r":"settings","privacy":{"last_seen":"nobody","read_receipts":false,"typing_indicators":true,"messages_from":"requests"},"messages_from_at":999}"#;
            i.apply_record(serde_json::from_str(older)?, false).await?;
            assert_eq!(i.privacy()?.messages_from, "everyone", "an older change loses");

            let newer = older.replace("999", "1001");
            i.apply_record(serde_json::from_str(&newer)?, false).await?;
            assert_eq!(i.privacy()?.messages_from, "requests", "a newer change wins");
            assert_eq!(i.messages_from_at(), 1001);

            let written = String::from_utf8(i.backup_record("settings")?.unwrap()).unwrap();
            assert!(written.contains(r#""messages_from":"requests""#) && written.contains(r#""messages_from_at":1001"#), "{written}");
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// A conversation record from an app older than the exceptions while muted says nothing
    /// about them: this device's stay. This version always writes them, so that removing
    /// them on one device removes them on the others.
    #[tokio::test]
    async fn a_conversation_record_without_exceptions_leaves_them() {
        use super::super::backup::test_support::{add_chat, core, uuid};
        use super::super::chat_alerts::ChatNotify;
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            let peer = uuid(1);
            add_chat(&i, &peer, "a")?;
            let mine = ChatNotify { mentions: false, replies: true, calls: Some(false) };
            i.set_chat_notify("a", mine)?;
            let old = format!(
                r#"{{"r":"conversation","target":{{"t":"peer","account_id":"{peer}"}},"muted_until":77,"archived":false,"pinned":false,"disappearing_seconds":0}}"#
            );
            let rec: Record = serde_json::from_str(&old)?;
            assert!(matches!(&rec, Record::Conversation { notify: None, .. }));
            i.apply_record(rec, false).await?;
            assert_eq!(i.chat_notify("a"), mine, "left as they were");
            let muted: Option<i64> = i.db.borrow().conn.query_row("SELECT muted_until FROM conversations WHERE id = 'a'", [], |r| r.get(0))?;
            assert_eq!(muted, Some(77), "the rest of the record is applied");

            // What this version writes names them, also when there are none.
            let lid = format!("conv:peer:{peer}");
            let written = String::from_utf8(i.backup_record(&lid)?.unwrap()).unwrap();
            assert!(written.contains(r#""notify":{"mentions":false,"replies":true,"calls":false}"#), "{written}");
            i.set_chat_notify("a", ChatNotify::default())?;
            let cleared = i.backup_record(&lid)?.unwrap();
            assert!(String::from_utf8_lossy(&cleared).contains(r#""notify":{"mentions":true,"replies":false}"#), "{}", String::from_utf8_lossy(&cleared));
            // And such a record removes them where they are still set.
            i.set_chat_notify("a", mine)?;
            i.apply_record(serde_json::from_slice(&cleared)?, false).await?;
            assert_eq!(i.chat_notify("a"), ChatNotify::default());
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// The lock of a chat syncs like its mute, both ways; a record from an app that does not
    /// know it leaves it on.
    #[tokio::test]
    async fn the_lock_of_a_chat_reaches_our_other_devices() {
        use super::super::backup::test_support::{add_chat, core, uuid};
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            let peer = uuid(1);
            add_chat(&i, &peer, "a")?;
            let lid = format!("conv:peer:{peer}");
            let open = i.backup_record(&lid)?.unwrap();
            i.set_chat_locked("a", true)?;
            let locked = i.backup_record(&lid)?.unwrap();
            i.apply_record(serde_json::from_slice(&open)?, false).await?;
            assert!(!i.chat_locked("a"));
            i.apply_record(serde_json::from_slice(&locked)?, false).await?;
            assert!(i.chat_locked("a"));

            let mut older: serde_json::Value = serde_json::from_slice(&open)?;
            older.as_object_mut().unwrap().remove("locked");
            let ours: Record = serde_json::from_slice(&locked)?;
            assert!(lost_sections(&older, &ours), "ours goes up again");
            assert!(!lost_sections(&older, &serde_json::from_slice(&open)?), "nothing to keep");
            i.apply_record(serde_json::from_value(older)?, false).await?;
            assert!(i.chat_locked("a"));
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// Ignoring mentions of everyone reaches our other devices, and a device on an app that
    /// knows only the older exceptions takes nothing away: it writes `notify` without it.
    #[tokio::test]
    async fn an_older_app_keeps_mentions_of_everyone_off() {
        use super::super::backup::test_support::{add_chat, core, uuid};
        use super::super::chat_alerts::ChatNotify;
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            let peer = uuid(1);
            add_chat(&i, &peer, "a")?;
            let lid = format!("conv:peer:{peer}");
            let on = i.backup_record(&lid)?.unwrap();
            assert!(String::from_utf8_lossy(&on).contains(r#""notify_everyone":true"#));
            i.set_notify_everyone("a", false)?;
            let off = i.backup_record(&lid)?.unwrap();

            // The older app reads our record (the field is unknown to it), changes an
            // exception of its own and writes the record without the field.
            #[derive(serde::Serialize, serde::Deserialize)]
            struct Older {
                r: String,
                target: Target,
                muted_until: Option<i64>,
                archived: bool,
                pinned: bool,
                disappearing_seconds: i64,
                notify: ChatNotify,
            }
            let mut older: Older = serde_json::from_slice(&off)?;
            older.notify.replies = true;
            let older = serde_json::to_vec(&older)?;
            assert!(!String::from_utf8_lossy(&older).contains("everyone"));
            let key = [3u8; 32];
            let id = crypto::vault_record_id(&key, &lid);
            i.db.borrow().conn.execute("DELETE FROM vault_dirty", [])?;
            assert!(i.vault_take(&key, &id, &b64(seal_record(&key, &id, (11, 2), &older).unwrap())).await?);
            assert!(i.chat_notify("a").replies, "its change is taken");
            assert!(!i.notify_everyone("a"), "ours stays");
            let dirty: i64 = i.db.borrow().conn.query_row("SELECT COUNT(*) FROM vault_dirty WHERE logical_id = ?1", [&lid], |r| r.get(0))?;
            assert_eq!(dirty, 1, "and goes up again, for the devices linked later");

            // Between devices of this version both ways sync.
            i.apply_record(serde_json::from_slice(&on)?, false).await?;
            assert!(i.notify_everyone("a"));
            i.apply_record(serde_json::from_slice(&off)?, false).await?;
            assert!(!i.notify_everyone("a"));
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// The record of a group carries its end, its members' labels and who may set them, so a
    /// newly linked device or a restore does not show an ended group as open. A record from
    /// an older app (without them) changes nothing, and an older app reads the new record
    /// (it ignores the fields it does not know).
    #[tokio::test]
    async fn a_group_record_carries_its_end_and_labels() {
        use super::super::backup::test_support::{core, uuid};
        let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (a, _) = core(dir_a.path());
        let (b, _) = core(dir_b.path());
        let (gid, admin, member) = (uuid(9), uuid(1), uuid(2));
        let group = |i: &Inner, gid: &str| -> Result<String> {
            i.db.borrow().conn.execute(
                "INSERT INTO groups (group_id, name, members_json, distribution_id, group_key) VALUES (?1, 'Team', '[]', 'd', ?2)",
                params![gid, vec![4u8; 32]],
            )?;
            i.create_group_conversation(gid)
        };
        let (g, ad, me) = (gid.clone(), admin.clone(), member.clone());
        let record = a
            .run(move |i| async move {
                group(&i, &g)?;
                let lid = format!("group:{g}");
                let plain = String::from_utf8(i.backup_record(&lid)?.unwrap()).unwrap();
                assert!(!plain.contains("ended") && !plain.contains("labels"), "a group without them writes the record of before: {plain}");
                {
                    let db = i.db.borrow();
                    db.conn.execute("UPDATE groups SET ended_by = ?2, ended_at = 77, labels_admins_only = 1, labels_rule_at = 50 WHERE group_id = ?1", params![g, ad])?;
                    db.conn.execute(
                        "INSERT INTO group_labels (group_id, account_id, label, set_by, set_at) VALUES (?1, ?2, 'Host', ?3, 40), (?1, ?3, '', ?3, 41)",
                        params![g, me, ad],
                    )?;
                }
                let full = i.backup_record(&lid)?.unwrap();
                // What an app from before these fields makes of it: the group and its key.
                #[derive(serde::Deserialize)]
                struct Older {
                    r: String,
                    group_id: String,
                    group_key: String,
                }
                let older: Older = serde_json::from_slice(&full)?;
                assert_eq!((older.r.as_str(), older.group_id.as_str(), older.group_key.is_empty()), ("group", g.as_str(), false));
                Ok((plain, full))
            })
            .await
            .unwrap();
        let (g, ad, me) = (gid.clone(), admin.clone(), member.clone());
        b.run(move |i| async move {
            let (plain, full) = record;
            let conv = group(&i, &g)?;
            let none = std::collections::HashSet::new();
            // The older record: the group stays open, without labels.
            i.restore_backup_record(plain.as_bytes(), &none).await?;
            assert!(i.group_ended(&g).is_none() && !i.labels_admins_only(&g));
            // The new one.
            i.restore_backup_record(&full, &none).await?;
            assert_eq!(i.group_ended(&g), Some((ad.clone(), 77)));
            assert_eq!(i.member_label(&g, &me).as_deref(), Some("Host"));
            assert!(i.labels_admins_only(&g));
            let notices: i64 = i.db.borrow().conn.query_row(
                "SELECT COUNT(*) FROM messages WHERE conversation_id = ?1 AND kind = 'system' AND json_extract(system_json, '$.type') = 'group_ended'",
                [&conv],
                |r| r.get(0),
            )?;
            assert_eq!(notices, 1, "the chat says the group ended");
            // The record this device now writes is the same, and the older one arriving again
            // takes nothing back.
            assert_eq!(i.backup_record(&format!("group:{g}"))?.unwrap(), full);
            i.restore_backup_record(plain.as_bytes(), &none).await?;
            i.restore_backup_record(&full, &none).await?;
            assert_eq!(i.group_ended(&g), Some((ad, 77)));
            assert_eq!(i.member_label(&g, &me).as_deref(), Some("Host"));
            Ok(())
        })
        .await
        .unwrap();
        a.shutdown().await;
        b.shutdown().await;
    }

    /// A message deleted here while another device of ours was still writing it to the vault.
    #[tokio::test]
    async fn a_message_deleted_here_does_not_come_back_before_the_deletion_is_uploaded() {
        use super::super::backup::test_support::{add_chat, core, uuid};
        use super::super::messages::NewMessage;
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            let key = [3u8; 32];
            let (peer, id) = (uuid(1), uuid(21));
            add_chat(&i, &peer, "a")?;
            i.insert_message(NewMessage {
                id: id.clone(),
                conversation_id: "a".into(),
                sender_account_id: peer.clone(),
                sender_device: 1,
                outgoing: false,
                body: Some("hi".into()),
                attachments: vec![],
                location: None,
                contacts: vec![],
                mentions: vec![],
                reply_to_id: None,
                forwarded: false,
                status: "delivered".into(),
                sent_at: 1,
                received_at: 1,
                expires_in: 0,
                expires_at: None,
                system: None,
                assistant: None,
                wants_human: false,
                assistant_meta: None,
                session_id: None,
            })?;
            let lid = format!("msg:{id}");
            let record_id = crypto::vault_record_id(&key, &lid);
            let plain = i.backup_record(&lid)?.unwrap();
            let written = |n: u64| b64(seal_record(&key, &record_id, (n, 2), &plain).unwrap());

            i.delete_messages_local(std::slice::from_ref(&id))?;
            assert!(!i.vault_take(&key, &record_id, &written(11)).await?);
            assert!(i.message_row(&id)?.is_none(), "it stays deleted");
            assert!(i.is_dirty(&lid)? && i.build_record(&lid)?.is_none(), "what goes up is the deletion");
            assert_eq!(i.vault_clock()?, 11, "above the version received");

            // Nothing of ours to upload: a message this device does not have is taken.
            i.db.borrow().conn.execute("DELETE FROM vault_dirty", [])?;
            assert!(i.vault_take(&key, &record_id, &written(12)).await?);
            assert!(i.message_row(&id)?.is_some());
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// A device of ours on an app from before a part of a record rewrites the record without
    /// it. This device keeps its own (tested above) and uploads the record again, so that the
    /// vault (what a device linked later reads) has the part back; once per period for a
    /// record, however often the older app writes it.
    #[tokio::test]
    async fn a_record_rewritten_without_a_part_we_hold_goes_up_again() {
        use super::super::backup::test_support::{add_chat, core, uuid};
        use super::super::chat_alerts::ChatNotify;
        use super::super::messages::NewMessage;
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            let key = [3u8; 32];
            let dirty = |i: &Inner| -> Vec<String> {
                let db = i.db.borrow();
                let mut st = db.conn.prepare("SELECT logical_id FROM vault_dirty ORDER BY logical_id").unwrap();
                let v = st.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
                db.conn.execute("DELETE FROM vault_dirty", []).unwrap();
                v
            };
            // What this device would write for `lid`, as an app from before `parts` writes it.
            let older = |i: &Inner, lid: &str, parts: &[&str]| -> Vec<u8> {
                let mut v: serde_json::Value = serde_json::from_slice(&i.backup_record(lid).unwrap().unwrap()).unwrap();
                for p in parts {
                    assert!(v.as_object_mut().unwrap().remove(*p).is_some(), "{lid} has no {p}");
                }
                serde_json::to_vec(&v).unwrap()
            };
            let n = std::cell::Cell::new(10u64);
            let take = |i: Rc<Inner>, lid: &str, plain: Vec<u8>| {
                n.set(n.get() + 1);
                let id = crypto::vault_record_id(&key, lid);
                let data = b64(seal_record(&key, &id, (n.get(), 2), &plain).unwrap());
                async move { i.vault_take(&key, &id, &data).await }
            };

            let (peer, gid) = (uuid(1), uuid(9));
            add_chat(&i, &peer, "a")?;
            i.db.borrow().conn.execute(
                "INSERT INTO groups (group_id, name, members_json, distribution_id, group_key) VALUES (?1, 'Team', '[]', 'd', ?2)",
                params![gid, vec![4u8; 32]],
            )?;
            i.create_group_conversation(&gid)?;
            let (conv_lid, group_lid) = (format!("conv:peer:{peer}"), format!("group:{gid}"));

            // Nothing of ours is missing from them: nothing goes up.
            assert!(take(i.clone(), "settings", older(&i, "settings", &[])).await?);
            assert!(take(i.clone(), &conv_lid, older(&i, &conv_lid, &["notify"])).await?, "no exceptions here either");
            assert!(take(i.clone(), &group_lid, older(&i, &group_lid, &[])).await?);
            assert_eq!(dirty(&i), Vec::<String>::new());

            // Settings: the media rules, folders and notification profiles.
            i.db.borrow().kv_set_json("media_settings", &super::super::media_settings::MediaSettingsRecord { high_quality: true, updated_at: 5, ..Default::default() })?;
            assert!(take(i.clone(), "settings", older(&i, "settings", &["media"])).await?);
            assert!(i.media_settings_record().high_quality, "ours stays");
            assert_eq!(dirty(&i), ["settings"]);
            // The older app writes again at once: ours waits for the period to pass, and
            // then goes up.
            assert!(take(i.clone(), "settings", older(&i, "settings", &["media"])).await?);
            i.vault_restore_due();
            assert_eq!(dirty(&i), Vec::<String>::new(), "not twice in a period");
            for at in i.vault_healed.borrow_mut().values_mut() {
                *at -= HEAL_EVERY_MS + 1;
            }
            i.vault_restore_due();
            assert_eq!(dirty(&i), ["settings"]);
            i.vault_restore_due();
            assert_eq!(dirty(&i), Vec::<String>::new(), "once");
            // A record that has the part: nothing to restore.
            assert!(take(i.clone(), "settings", older(&i, "settings", &[])).await?);
            assert_eq!(dirty(&i), Vec::<String>::new());

            // A chat's exceptions while muted.
            i.set_chat_notify("a", ChatNotify { mentions: false, replies: true, calls: None })?;
            assert!(take(i.clone(), &conv_lid, older(&i, &conv_lid, &["notify"])).await?);
            assert_eq!(dirty(&i), [conv_lid.clone()]);

            // A group's end and labels.
            i.db.borrow().conn.execute("UPDATE groups SET ended_by = ?2, ended_at = 77 WHERE group_id = ?1", params![gid, peer])?;
            assert!(take(i.clone(), &group_lid, older(&i, &group_lid, &["ended"])).await?);
            assert_eq!(i.group_ended(&gid), Some((peer.clone(), 77)));
            assert_eq!(dirty(&i), [group_lid.clone()]);

            // A message's private quote; a message without one is not uploaded again.
            for id in [uuid(21), uuid(22)] {
                i.insert_message(NewMessage {
                    id,
                    conversation_id: "a".into(),
                    sender_account_id: peer.clone(),
                    sender_device: 1,
                    outgoing: false,
                    body: Some("hi".into()),
                    attachments: vec![],
                    location: None,
                    contacts: vec![],
                    mentions: vec![],
                    reply_to_id: None,
                    forwarded: false,
                    status: "delivered".into(),
                    sent_at: 1,
                    received_at: 1,
                    expires_in: 0,
                    expires_at: None,
                    system: None,
                    assistant: None,
                    wants_human: false,
                    assistant_meta: None,
                    session_id: None,
                })?;
            }
            i.store_private_quote(&uuid(21), &crate::content::PrivateQuote { group_id: gid.clone(), text: Some("quoted".into()) })?;
            let (with, without) = (format!("msg:{}", uuid(21)), format!("msg:{}", uuid(22)));
            assert!(take(i.clone(), &with, older(&i, &with, &["private_quote"])).await?);
            assert!(take(i.clone(), &without, older(&i, &without, &[])).await?);
            assert_eq!(i.private_quote_of(&uuid(21)).and_then(|q| q.text).as_deref(), Some("quoted"));
            assert_eq!(dirty(&i), [with]);
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    #[test]
    fn every_record_names_its_logical_id() {
        let peer = Record::Conversation {
            target: Target::Peer { account_id: "p".into() },
            muted_until: None,
            archived: false,
            pinned: false,
            disappearing_seconds: 0,
            accepted: true,
            screenshot_notices: true,
            notify: None,
            unread_mark: None,
            notify_everyone: None,
            locked: None,
        };
        assert_eq!(lid_of(&peer), "conv:peer:p");
        assert_eq!(lid_of(&Record::Deleted { lid: "msg:x".into() }), "msg:x");
        assert_eq!(lid_of(&Record::Manifest { part: 3, entries: vec![] }), "manifest:3");
    }
}
