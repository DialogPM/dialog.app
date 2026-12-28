//! The call log: every call of every chat, newest first, for the apps' Calls tab.
//!
//! There is no second record of calls: the log is read from the call entries the chats already
//! keep (`call` system messages of direct chats, engine/calls.rs; `group_call` ones of groups,
//! engine/group_calls.rs). So an entry disappears with its chat's timer, with the chat, or when
//! it is deleted in the chat, and deleting it from the log deletes it in the chat.
//!
//! Consecutive calls with the same chat, in the same direction and of the same kind (audio or
//! video), are one row with a count ("(3)").
//!
//! Missed calls count as unseen until the Calls tab is opened (`call_log_mark_seen`). Seeing
//! them, deleting entries and clearing the log reach our other devices
//! (`SyncMessage::CallLog`); a call from before the log was cleared is not recorded again.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::send::Job;
use super::Inner;
use crate::content::{Content, SyncMessage};
use crate::error::Result;
use crate::util::now_ms;

/// When the missed calls were last seen (ms): the entries written by then are seen.
const SEEN_KEY: &str = "call_log_seen_at";
/// Up to when the log was cleared (ms): earlier calls are gone and not recorded again.
const CLEARED_KEY: &str = "call_log_cleared_at";
/// Most call entries read for one listing (before grouping).
const MAX_ROWS: i64 = 1000;
/// Most entries deleted by one request or one sync message.
pub const MAX_DELETE: usize = crate::sanitize::CALL_LOG_SYNC_MAX_DELETED;

/// Selects the call entries; the same expression as the partial index of migration 34.
const CALL_ROWS: &str = "kind = 'system' AND json_extract(system_json, '$.type') IN ('call', 'group_call')";

#[derive(Debug, Default, Deserialize)]
pub struct CallLogRequest {
    /// "all" (default) or "missed".
    #[serde(default)]
    pub filter: Option<String>,
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct CallLogDeleteRequest {
    /// The message ids of the entries (a row's `message_ids`).
    pub message_ids: Vec<String>,
}

/// One row of the log: one call, or several consecutive ones alike.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CallLogEntry {
    /// Message id of the newest call of the row.
    pub id: String,
    /// Every call of the row, newest first.
    pub message_ids: Vec<String>,
    pub conversation_id: String,
    /// A group call (the chat is a group).
    pub group: bool,
    /// The other person of a direct chat.
    pub peer_account_id: Option<String>,
    /// "incoming" | "outgoing" | "missed" | "declined".
    pub direction: String,
    /// The newest call's status as recorded ("answered", "missed", "busy"...; "" for a group call).
    pub status: String,
    pub video: bool,
    /// When the newest call started (ms).
    pub at: i64,
    /// Length of the newest call (ms, 0 when it never connected).
    pub duration_ms: i64,
    pub count: usize,
    /// A missed call of the row is not seen yet.
    pub unseen: bool,
}

/// Payload of the `call_log` event and of the unseen count.
#[derive(Debug, Serialize)]
pub struct CallLogState {
    pub unseen: i64,
}

/// A call entry as read from the messages table.
#[derive(Debug, Clone)]
pub(crate) struct CallRow {
    pub id: String,
    pub conversation_id: String,
    pub kind: String,
    pub actor: String,
    pub value: Value,
    /// When the call started.
    pub at: i64,
    /// When this device wrote the entry (when the call was over, or went unanswered).
    pub recorded_at: i64,
    pub group: bool,
    pub peer: Option<String>,
}

impl CallRow {
    /// Direction as the log shows it, seen from `me`.
    pub fn direction(&self, me: &str) -> &'static str {
        if self.kind == "group_call" {
            let said = |k: &str| self.value.get(k).and_then(Value::as_bool).unwrap_or(false);
            return if self.actor == me {
                "outgoing"
            } else if said("joined") {
                "incoming"
            } else if said("declined") {
                "declined"
            } else {
                "missed"
            };
        }
        if self.actor == me {
            return "outgoing";
        }
        match self.status() {
            "answered" => "incoming",
            "declined" => "declined",
            _ => "missed",
        }
    }

    /// A missed call nobody looked at yet. The log was seen up to `seen_at`: what was in it by
    /// then. A call that started earlier but was written down later (it was still ringing, or
    /// still going on, while the Calls tab was open) was not there to be seen.
    pub fn unseen(&self, me: &str, seen_at: i64) -> bool {
        self.at.max(self.recorded_at) > seen_at && self.direction(me) == "missed"
    }

    fn status(&self) -> &str {
        self.value.get("status").and_then(Value::as_str).unwrap_or("")
    }

    fn video(&self) -> bool {
        self.value.get("video").and_then(Value::as_bool).unwrap_or(false)
    }

    fn duration_ms(&self) -> i64 {
        self.value.get("duration_ms").and_then(Value::as_i64).unwrap_or(0).max(0)
    }
}

/// Groups consecutive rows (newest first) of the same chat, direction and kind.
pub(crate) fn group_rows(rows: &[CallRow], me: &str, seen_at: i64, missed_only: bool) -> Vec<CallLogEntry> {
    let mut out: Vec<CallLogEntry> = Vec::new();
    for r in rows {
        let direction = r.direction(me);
        if missed_only && direction != "missed" {
            continue;
        }
        let unseen = r.unseen(me, seen_at);
        if let Some(last) = out.last_mut() {
            if last.conversation_id == r.conversation_id && last.direction == direction && last.video == r.video() {
                last.message_ids.push(r.id.clone());
                last.count += 1;
                last.unseen |= unseen;
                continue;
            }
        }
        out.push(CallLogEntry {
            id: r.id.clone(),
            message_ids: vec![r.id.clone()],
            conversation_id: r.conversation_id.clone(),
            group: r.group,
            peer_account_id: r.peer.clone(),
            direction: direction.to_string(),
            status: r.status().to_string(),
            video: r.video(),
            at: r.at,
            duration_ms: r.duration_ms(),
            count: 1,
            unseen,
        });
    }
    out
}

pub use crate::sanitize::is_call_entry_id;

impl Inner {
    pub(crate) fn call_log_cleared_at(&self) -> i64 {
        self.db.borrow().kv_get_i64(CLEARED_KEY).ok().flatten().unwrap_or(0)
    }

    fn call_log_seen_at(&self) -> i64 {
        self.db.borrow().kv_get_i64(SEEN_KEY).ok().flatten().unwrap_or(0)
    }

    /// Call entries, newest first (chats deleted or hidden left out).
    fn call_rows(&self, limit: i64) -> Result<Vec<CallRow>> {
        let db = self.db.borrow();
        let mut stmt = db.conn.prepare(
            "SELECT m.id, m.conversation_id, m.system_json, m.sent_at, c.kind, c.peer_account_id, m.received_at
               FROM messages m JOIN conversations c ON c.id = m.conversation_id
              WHERE m.kind = 'system' AND json_extract(m.system_json, '$.type') IN ('call', 'group_call') AND c.hidden = 0
              ORDER BY m.sent_at DESC, m.id DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map([limit], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, conversation_id, system, at, kind, peer, recorded_at)| {
                let system: crate::model::StoredSystemEvent = serde_json::from_str(system.as_deref()?).ok()?;
                let value = system.value.as_deref().and_then(|v| serde_json::from_str(v).ok()).unwrap_or_else(|| json!({}));
                Some(CallRow {
                    id,
                    conversation_id,
                    kind: system.kind,
                    actor: system.actor.unwrap_or_default(),
                    value,
                    at,
                    recorded_at: recorded_at.unwrap_or(at),
                    group: kind == "group",
                    peer,
                })
            })
            .collect())
    }

    /// The log, newest first; `filter` "missed" keeps the missed calls only.
    pub fn call_log(&self, req: CallLogRequest) -> Result<Vec<CallLogEntry>> {
        let me = self.me()?;
        let limit = req.limit.unwrap_or(MAX_ROWS).clamp(1, MAX_ROWS);
        let rows = self.call_rows(MAX_ROWS)?;
        let mut entries = group_rows(&rows, &me, self.call_log_seen_at(), req.filter.as_deref() == Some("missed"));
        entries.truncate(limit as usize);
        Ok(entries)
    }

    /// Missed calls not seen yet (each call counts, also within a grouped row).
    pub fn call_log_unseen(&self) -> Result<CallLogState> {
        let me = self.me()?;
        let seen = self.call_log_seen_at();
        let unseen = self.call_rows(MAX_ROWS)?.iter().filter(|r| r.unseen(&me, seen)).count();
        Ok(CallLogState { unseen: unseen as i64 })
    }

    pub(crate) fn emit_call_log(&self) {
        match self.call_log_unseen() {
            Ok(state) => self.emit("call_log", &state),
            Err(e) => log::warn!("call log: {e}"),
        }
    }

    /// The Calls tab was opened: the missed calls so far are seen, here and on our devices.
    pub fn call_log_mark_seen(&self) -> Result<CallLogState> {
        let now = now_ms();
        if self.call_log_seen_at() < now {
            self.db.borrow().kv_set_json(SEEN_KEY, &now)?;
            self.sync_call_log(Some(now), None, vec![])?;
        }
        self.emit_call_log();
        self.call_log_unseen()
    }

    /// Deletes entries of the log (and so from their chats), here and on our devices.
    pub fn call_log_delete(&self, req: CallLogDeleteRequest) -> Result<()> {
        let ids: Vec<String> = req.message_ids.into_iter().filter(|id| is_call_entry_id(id)).take(MAX_DELETE).collect();
        if ids.is_empty() {
            return Ok(());
        }
        self.delete_call_entries(&ids)?;
        self.sync_call_log(None, None, ids)?;
        self.emit_call_log();
        Ok(())
    }

    /// Clears the log: every call entry so far goes, in every chat, here and on our devices.
    pub fn call_log_clear(&self) -> Result<()> {
        let now = now_ms();
        self.clear_call_entries_before(now)?;
        self.sync_call_log(None, Some(now), vec![])?;
        self.emit_call_log();
        Ok(())
    }

    /// Deletes call entries (only those: other ids are ignored).
    fn delete_call_entries(&self, ids: &[String]) -> Result<()> {
        let existing: Vec<String> = {
            let db = self.db.borrow();
            let mut stmt = db.conn.prepare(&format!("SELECT id FROM messages WHERE id = ?1 AND {CALL_ROWS}"))?;
            ids.iter().filter(|id| stmt.exists([id.as_str()]).unwrap_or(false)).cloned().collect()
        };
        self.delete_messages_local(&existing)
    }

    fn clear_call_entries_before(&self, until: i64) -> Result<()> {
        let prev = self.call_log_cleared_at();
        if until > prev {
            self.db.borrow().kv_set_json(CLEARED_KEY, &until)?;
        }
        let ids: Vec<String> = {
            let db = self.db.borrow();
            let mut stmt = db.conn.prepare(&format!("SELECT id FROM messages WHERE {CALL_ROWS} AND sent_at <= ?1"))?;
            let ids = stmt.query_map([until], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
            ids
        };
        self.delete_messages_local(&ids)
    }

    fn sync_call_log(&self, seen_at: Option<i64>, cleared_at: Option<i64>, deleted: Vec<String>) -> Result<()> {
        self.enqueue(&Job::OwnDevices { content: Content::Sync(SyncMessage::CallLog { seen_at, cleared_at, deleted }) })
    }

    /// The log changed on another of our devices (already checked by `sanitize::clean_call_log_sync`).
    pub(super) fn apply_call_log_sync(&self, seen_at: Option<i64>, cleared_at: Option<i64>, deleted: Vec<String>) -> Result<()> {
        let Some((seen_at, cleared_at, deleted)) = crate::sanitize::clean_call_log_sync(seen_at, cleared_at, deleted, now_ms()) else {
            log::warn!("dropping a malformed call log sync");
            return Ok(());
        };
        if let Some(seen) = seen_at.filter(|s| *s > self.call_log_seen_at()) {
            self.db.borrow().kv_set_json(SEEN_KEY, &seen)?;
        }
        if let Some(cleared) = cleared_at {
            self.clear_call_entries_before(cleared)?;
        }
        if !deleted.is_empty() {
            self.delete_call_entries(&deleted)?;
        }
        self.emit_call_log();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "me";

    fn row(id: &str, conv: &str, kind: &str, actor: &str, value: Value, at: i64) -> CallRow {
        CallRow {
            id: id.into(),
            conversation_id: conv.into(),
            kind: kind.into(),
            actor: actor.into(),
            value,
            at,
            recorded_at: at,
            group: kind == "group_call",
            peer: (kind == "call").then(|| "peer".to_string()),
        }
    }

    #[test]
    fn directions() {
        let call = |actor: &str, status: &str| row("a", "c", "call", actor, json!({ "status": status }), 1).direction(ME);
        assert_eq!(call(ME, "missed"), "outgoing");
        assert_eq!(call(ME, "answered"), "outgoing");
        assert_eq!(call("peer", "answered"), "incoming");
        assert_eq!(call("peer", "missed"), "missed");
        assert_eq!(call("peer", "busy"), "missed");
        assert_eq!(call("peer", "declined"), "declined");
        let group = |actor: &str, joined: bool| row("g", "c", "group_call", actor, json!({ "joined": joined }), 1).direction(ME);
        assert_eq!(group(ME, true), "outgoing");
        assert_eq!(group("peer", true), "incoming");
        assert_eq!(group("peer", false), "missed");
        let declined = row("g", "c", "group_call", "peer", json!({ "joined": false, "declined": true }), 1);
        assert_eq!(declined.direction(ME), "declined", "a group call we said no to is not missed");
        assert!(!declined.unseen(ME, 0));
    }

    /// A call that rang while the log was open and went unanswered afterwards: its entry
    /// carries the time the call started (before the log was seen) but was not there to be seen.
    #[test]
    fn missed_after_the_log_was_seen_is_unseen() {
        let seen_at = 100;
        let late = CallRow { recorded_at: 130, ..row("m1", "a", "call", "peer", json!({ "status": "missed" }), 90) };
        assert!(late.unseen(ME, seen_at), "written after the log was seen");
        let old = CallRow { recorded_at: 95, ..row("m0", "a", "call", "peer", json!({ "status": "missed" }), 90) };
        assert!(!old.unseen(ME, seen_at), "in the log when it was seen");
        let answered = CallRow { recorded_at: 130, ..row("a1", "a", "call", "peer", json!({ "status": "answered" }), 90) };
        assert!(!answered.unseen(ME, seen_at));
        // In a grouped row and in the count alike.
        let rows = vec![late, old];
        let grouped = group_rows(&rows, ME, seen_at, false);
        assert_eq!((grouped.len(), grouped[0].count, grouped[0].unseen), (1, 2, true));
        assert_eq!(rows.iter().filter(|r| r.unseen(ME, seen_at)).count(), 1);
    }

    /// Consecutive alike calls are one row; another kind, direction or chat starts a new one.
    #[test]
    fn grouping_and_unseen() {
        let missed = |id: &str, conv: &str, at: i64, video: bool| row(id, conv, "call", "peer", json!({ "status": "missed", "video": video }), at);
        let rows = vec![
            missed("m4", "a", 40, false),
            missed("m3", "a", 30, false),
            missed("m2", "a", 20, true),
            row("o1", "a", "call", ME, json!({ "status": "answered", "duration_ms": 5000 }), 15),
            missed("m1", "b", 10, false),
            missed("m0", "a", 5, false),
        ];
        let all = group_rows(&rows, ME, 25, false);
        let shape: Vec<_> = all.iter().map(|e| (e.id.as_str(), e.count, e.direction.as_str(), e.video, e.unseen)).collect();
        assert_eq!(
            shape,
            vec![
                ("m4", 2, "missed", false, true),
                ("m2", 1, "missed", true, false),
                ("o1", 1, "outgoing", false, false),
                ("m1", 1, "missed", false, false),
                ("m0", 1, "missed", false, false),
            ]
        );
        assert_eq!(all[0].message_ids, vec!["m4", "m3"]);
        assert_eq!(all[2].duration_ms, 5000);
        // Missed only: the outgoing call no longer separates the calls of chat "a"... but chat
        // "b" does.
        let missed_only = group_rows(&rows, ME, 0, true);
        assert_eq!(missed_only.iter().map(|e| e.count).collect::<Vec<_>>(), vec![2, 1, 1, 1]);
        assert!(missed_only.iter().all(|e| e.unseen));
    }

    /// Entries come from the chats' call entries; deleting, clearing and a sync from another
    /// device remove them there too, and a cleared call is not recorded again.
    #[tokio::test]
    async fn log_from_the_chats() {
        use crate::engine::{Core, CoreConfig, EventSink, RecordCallRequest};
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct Events(Mutex<Vec<(String, Value)>>);
        impl EventSink for Events {
            fn emit(&self, name: &str, v: Value) {
                self.0.lock().unwrap().push((name.to_string(), v));
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [6u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: events.clone(),
        })
        .unwrap();
        const PEER: &str = "11111111-1111-4111-8111-111111111111";
        core.run(|i| async move {
            i.db.borrow().conn.execute_batch(&format!(
                "INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at) VALUES ('a', 'direct', '{PEER}', 0, 0);
                 INSERT INTO conversations (id, kind, created_at, updated_at) VALUES ('gone', 'direct', 0, 0);"
            ))?;
            let now = now_ms();
            let record = |conv: &str, call: &str, status: &str, at: i64, video: Option<bool>| RecordCallRequest {
                conversation_id: conv.into(),
                call_id: call.into(),
                caller_account_id: PEER.into(),
                status: status.into(),
                duration_ms: 0,
                started_at: at,
                video,
                dropped: false,
            };
            // The offer said video: the entry says so without being told.
            i.remember_call_video("c-3", true);
            i.record_call(record("a", "c-1", "missed", now - 3000, None))?;
            i.record_call(record("a", "c-2", "missed", now - 2000, None))?;
            i.record_call(record("a", "c-3", "missed", now - 1000, None))?;
            i.record_call(record("a", "c-4", "answered", now - 500, Some(false)))?;
            i.record_call(record("gone", "c-5", "missed", now, None))?;
            // A deleted chat (hidden) is not in the log.
            i.db.borrow().conn.execute("UPDATE conversations SET hidden = 1 WHERE id = 'gone'", [])?;
            let rows = i.call_rows(MAX_ROWS)?;
            assert_eq!(rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["sys-call-c-4", "sys-call-c-3", "sys-call-c-2", "sys-call-c-1"]);
            let log = group_rows(&rows, "me", i.call_log_seen_at(), false);
            let shape: Vec<_> = log.iter().map(|e| (e.direction.as_str(), e.video, e.count)).collect();
            assert_eq!(shape, [("incoming", false, 1), ("missed", true, 1), ("missed", false, 2)]);
            assert_eq!(log[0].peer_account_id.as_deref(), Some(PEER));
            Ok(())
        })
        .await
        .unwrap();
        let missed = events.0.lock().unwrap().iter().filter(|(n, _)| n == "missed_call").map(|(_, v)| v.clone()).collect::<Vec<_>>();
        assert_eq!(missed.len(), 4, "every new missed call is announced once");
        assert_eq!(missed[2]["video"], true);
        core.run(|i| async move {
            // Recording the same call again changes nothing and announces nothing.
            let n = i.call_rows(MAX_ROWS)?.len();
            i.call_answered_elsewhere("c-2")?;
            let row = i.call_rows(MAX_ROWS)?.into_iter().find(|r| r.id == "sys-call-c-2").unwrap();
            assert_eq!(row.direction("me"), "incoming", "answered on another device");
            // Another device deleted one and saw the missed calls.
            i.apply_call_log_sync(Some(now_ms()), None, vec!["sys-call-c-3".into(), "0f7c1d8e-1111-4111-8111-111111111111".into()])?;
            assert_eq!(i.call_rows(MAX_ROWS)?.len(), n, "a malformed sync is dropped whole");
            i.apply_call_log_sync(Some(now_ms()), None, vec!["sys-call-c-3".into()])?;
            assert_eq!(i.call_rows(MAX_ROWS)?.len(), n - 1);
            assert!(i.message_row("sys-call-c-3")?.is_none(), "gone from the chat too");
            assert!(group_rows(&i.call_rows(MAX_ROWS)?, "me", i.call_log_seen_at(), false).iter().all(|e| !e.unseen));
            // Cleared: everything goes, and a late record of an older call stays out.
            let before = now_ms() - 10;
            i.apply_call_log_sync(None, Some(now_ms()), vec![])?;
            assert!(i.call_rows(MAX_ROWS)?.is_empty());
            i.record_call(RecordCallRequest {
                conversation_id: "a".into(),
                call_id: "c-old".into(),
                caller_account_id: PEER.into(),
                status: "missed".into(),
                duration_ms: 0,
                started_at: before,
                video: None,
                dropped: false,
            })?;
            assert!(i.call_rows(MAX_ROWS)?.is_empty());
            Ok(())
        })
        .await
        .unwrap();
    }

    #[test]
    fn deletable_ids() {
        assert!(is_call_entry_id("sys-call-abc-123"));
        assert!(is_call_entry_id("sys-group-call-abc"));
        assert!(!is_call_entry_id("sys-call-"));
        assert!(!is_call_entry_id("sys-other-abc"));
        assert!(!is_call_entry_id("0f7c1d8e-1111-4111-8111-111111111111"));
        assert!(!is_call_entry_id("sys-call-a b"));
        assert!(!is_call_entry_id(&format!("sys-call-{}", "a".repeat(65))));
    }
}
