//! Temporary mode: conversations work normally, but nothing about them is kept on this
//! device after the app closes.
//!
//! The content tables are shadowed by SQLite TEMP tables (temp_store = MEMORY, so they live
//! in RAM only): unqualified queries hit the temp copy first, so the rest of the engine is
//! unchanged. Media of messages go to a separate folder that is wiped at startup and exit.
//! Nothing of it is backed up to the vault. Group conversation rows stay in the main database
//! (membership is server state anyway), their messages do not.

use std::path::PathBuf;

use super::Inner;
use crate::error::Result;

/// Tables holding conversation content. What belongs to a message or to a chat (the group a
/// private reply quotes, polls and their votes, requests, live locations, sessions) comes
/// before `messages` and `conversations`: the stored tables have triggers that delete it with
/// its message or chat, so it must have moved into memory before those rows leave the disk.
const TABLES: &[&str] = &[
    "private_quotes",
    "story_quotes",
    "story_viewers",
    "story_sends",
    "stories_deleted",
    "stories",
    "polls",
    "poll_votes",
    "prompts",
    "live_locations",
    "chat_sessions",
    "peer_sessions",
    "conversations",
    "messages",
    "reactions",
    "receipts",
    "outbox",
    "message_marks",
    "scheduled_messages",
    "nearby_seen",
];

impl Inner {
    pub fn temporary_mode(&self) -> bool {
        self.db.borrow().kv_get_json::<bool>("temporary_mode").ok().flatten().unwrap_or(false)
    }

    pub fn temp_media_dir(&self) -> PathBuf {
        self.data_dir.join("media-temp")
    }

    /// Where message attachments are written.
    pub fn attachment_dir(&self) -> PathBuf {
        if self.temporary_mode() {
            self.temp_media_dir()
        } else {
            self.media_dir()
        }
    }

    /// Deletes the media of temporary conversations (startup, exit, mode change).
    pub fn wipe_temp_media(&self) {
        let dir = self.temp_media_dir();
        let _ = crate::platform::fs::remove_dir_all(&dir);
        let _ = crate::platform::fs::create_dir_all(&dir);
    }

    fn create_temp_tables(&self) -> Result<()> {
        let db = self.db.borrow();
        for table in TABLES {
            let exists: i64 =
                db.conn.query_row("SELECT COUNT(*) FROM sqlite_temp_master WHERE type = 'table' AND name = ?1", [table], |r| r.get(0))?;
            if exists > 0 {
                continue;
            }
            let sql: String = db.conn.query_row("SELECT sql FROM main.sqlite_master WHERE type = 'table' AND name = ?1", [table], |r| r.get(0))?;
            db.conn.execute_batch(&sql.replacen("CREATE TABLE", "CREATE TEMP TABLE", 1))?;
            let mut st = db.conn.prepare("SELECT name, sql FROM main.sqlite_master WHERE type = 'index' AND tbl_name = ?1 AND sql IS NOT NULL")?;
            let indexes: Vec<(String, String)> = st.query_map([table], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            for (name, sql) in indexes {
                db.conn.execute_batch(&sql.replacen(&format!("INDEX {name}"), &format!("INDEX temp.tmp_{name}"), 1))?;
            }
        }
        // The triggers of the stored tables (what belongs to a message goes with it) fire only
        // for the stored tables: the copies in memory get their own. In a TEMP trigger the
        // names resolve to the copies in memory first.
        let triggers: Vec<(String, String)> = {
            let mut st = db.conn.prepare("SELECT name, tbl_name, sql FROM main.sqlite_master WHERE type = 'trigger' AND sql IS NOT NULL")?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
            let all = rows.collect::<rusqlite::Result<Vec<_>>>()?;
            all.into_iter().filter(|(_, table, _)| TABLES.contains(&table.as_str())).map(|(name, _, sql)| (name, sql)).collect()
        };
        for (name, sql) in triggers {
            let exists: i64 =
                db.conn.query_row("SELECT COUNT(*) FROM sqlite_temp_master WHERE type = 'trigger' AND name = ?1", [format!("tmp_{name}")], |r| r.get(0))?;
            if exists == 0 {
                db.conn.execute_batch(&sql.replacen(&format!("TRIGGER {name}"), &format!("TEMP TRIGGER tmp_{name}"), 1))?;
            }
        }
        Ok(())
    }

    /// Moves what is stored into memory; group conversation rows stay stored too.
    fn move_content_to_memory(&self) -> Result<()> {
        let db = self.db.borrow();
        for table in TABLES {
            db.conn.execute(&format!("INSERT OR REPLACE INTO temp.{table} SELECT * FROM main.{table}"), [])?;
            let only_direct = if *table == "conversations" { " WHERE group_id IS NULL" } else { "" };
            db.conn.execute(&format!("DELETE FROM main.{table}{only_direct}"), [])?;
        }
        Ok(())
    }

    /// Called at startup: in temporary mode, start from an empty memory copy.
    pub(super) fn start_temporary_mode(&self) -> Result<()> {
        if !self.temporary_mode() {
            // What an earlier version left on disk of a temporary session: the groups quoted
            // by private replies whose messages lived in memory only (and are gone).
            self.db.borrow().conn.execute("DELETE FROM private_quotes WHERE message_id NOT IN (SELECT id FROM messages)", [])?;
            return Ok(());
        }
        self.wipe_temp_media();
        self.create_temp_tables()?;
        // Anything content-like left on disk (e.g. after a crash mid-switch) goes.
        self.move_content_to_memory()?;
        let db = self.db.borrow();
        for table in TABLES {
            if *table != "conversations" {
                db.conn.execute(&format!("DELETE FROM temp.{table}"), [])?;
            }
        }
        db.conn.execute("DELETE FROM temp.conversations WHERE group_id IS NULL", [])?;
        Ok(())
    }

    /// Turns temporary mode on (current history moves into memory and is wiped from disk) or
    /// off (the current session is saved normally from now on).
    pub fn set_temporary_mode(&self, on: bool) -> Result<()> {
        if on == self.temporary_mode() {
            return Ok(());
        }
        if on {
            self.create_temp_tables()?;
            self.move_content_to_memory()?;
            self.move_media(&self.media_dir(), &self.temp_media_dir())?;
            self.db.borrow().kv_set_json("temporary_mode", &true)?;
            self.forget_old_uploads(true)?;
            self.compact_database()?;
        } else {
            self.db.borrow().kv_set_json("temporary_mode", &false)?;
            self.move_media(&self.temp_media_dir(), &self.media_dir())?;
            let db = self.db.borrow();
            for table in TABLES {
                db.conn.execute(&format!("INSERT OR REPLACE INTO main.{table} SELECT * FROM temp.{table}"), [])?;
                db.conn.execute_batch(&format!("DROP TABLE temp.{table};"))?;
            }
        }
        self.emit("conversations_reset", &serde_json::Value::Null);
        Ok(())
    }

    /// Moves message attachments between the stored and the temporary media folder and
    /// rewrites their paths (avatars stay).
    fn move_media(&self, from: &PathBuf, to: &PathBuf) -> Result<()> {
        crate::platform::fs::create_dir_all(to)?;
        if let Ok(entries) = crate::platform::fs::read_dir(from) {
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                // Avatars and the videos of the operator's notices are not part of any chat.
                if !name.starts_with("avatar-") && !name.starts_with(super::operator::MEDIA_PREFIX) {
                    let _ = crate::platform::fs::rename(e.path(), to.join(&name));
                }
            }
        }
        let (from_s, to_s) = (from.to_string_lossy().to_string(), to.to_string_lossy().to_string());
        // JSON-escaped forms too (backslashes on Windows).
        let (from_j, to_j) = (serde_json::to_string(&from_s)?, serde_json::to_string(&to_s)?);
        let db = self.db.borrow();
        db.conn.execute("UPDATE messages SET attachments_json = REPLACE(attachments_json, ?1, ?2)", [&from_s, &to_s])?;
        db.conn.execute(
            "UPDATE messages SET attachments_json = REPLACE(attachments_json, ?1, ?2)",
            [from_j.trim_matches('"'), to_j.trim_matches('"')],
        )?;
        // Scheduled messages keep their attachments the same way (engine/scheduled.rs).
        db.conn.execute("UPDATE scheduled_messages SET attachments_json = REPLACE(attachments_json, ?1, ?2)", [&from_s, &to_s])?;
        db.conn.execute(
            "UPDATE scheduled_messages SET attachments_json = REPLACE(attachments_json, ?1, ?2)",
            [from_j.trim_matches('"'), to_j.trim_matches('"')],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::backup::test_support::{add_chat, core, message, uuid};
    use super::TABLES;
    use crate::content::PrivateQuote;
    use crate::db::Db;
    use crate::engine::Inner;
    use crate::error::Result;

    /// Every table that holds what chats say, by name (not read from the list under test).
    const CONTENT: &[&str] = &[
        "conversations",
        "messages",
        "reactions",
        "receipts",
        "outbox",
        "message_marks",
        "scheduled_messages",
        "private_quotes",
        "story_quotes",
        "story_viewers",
        "story_sends",
        "stories_deleted",
        "stories",
        "polls",
        "poll_votes",
        "prompts",
        "live_locations",
        "chat_sessions",
        "peer_sessions",
        "nearby_seen",
    ];

    fn count(i: &Inner, table: &str) -> i64 {
        i.db.borrow().conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap()
    }

    /// The database of the app 0.2.23 (schema 32) with an account's data in it: a contact, a
    /// direct chat and a group with messages, a reaction, a poll, a request, a live location.
    fn database_of_0_2_23(dir: &Path, temporary: bool) {
        let db = Db::create_at_version(&dir.join("chat.db"), &[5u8; 32], 32).unwrap();
        db.conn
            .execute_batch(
                "INSERT INTO contacts (account_id, number, local_name, updated_at) VALUES ('peer', '1234567812345678', 'Ana', 1);
                 INSERT INTO groups (group_id, name, members_json, distribution_id) VALUES ('g1', 'Team', '[]', 'd');
                 INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted, draft) VALUES ('d1', 'direct', 'peer', 1, 1, 1, 'a draft');
                 INSERT INTO conversations (id, kind, group_id, created_at, updated_at, accepted) VALUES ('c-g1', 'group', 'g1', 1, 1, 1);
                 INSERT INTO messages (id, conversation_id, sender_account_id, outgoing, kind, body, status, sent_at, received_at, expires_in) VALUES
                    ('m1', 'd1', 'peer', 0, 'text', 'from before the update', 'received', 1, 1, 0),
                    ('m2', 'c-g1', 'peer', 0, 'text', 'in the group', 'received', 2, 2, 0),
                    ('m3', 'd1', 'peer', 0, 'text', 'a poll', 'received', 3, 3, 0);
                 INSERT INTO reactions (message_id, account_id, emoji, ts) VALUES ('m1', 'peer', '👍', 1);
                 INSERT INTO polls (message_id, conversation_id, json, created_at) VALUES ('m3', 'd1', '{}', 3);
                 INSERT INTO prompts (message_id, json) VALUES ('m1', '{}');
                 INSERT INTO live_locations (message_id, conversation_id, sender, until, created_at) VALUES ('m2', 'c-g1', 'peer', 9, 2);",
            )
            .unwrap();
        db.kv_set_json("kept", &41).unwrap();
        if temporary {
            db.kv_set_json("temporary_mode", &true).unwrap();
        }
        let v: i64 = db.conn.query_row("SELECT v FROM schema_version", [], |r| r.get(0)).unwrap();
        assert_eq!(v, 32);
        assert!(db.conn.prepare("SELECT 1 FROM scheduled_messages").is_err() && db.conn.prepare("SELECT 1 FROM private_quotes").is_err());
    }

    /// Updating from 0.2.23: the database is brought to the current schema with everything
    /// in it, and what the versions since added works on it.
    #[tokio::test]
    async fn the_database_of_0_2_23_is_upgraded_with_its_data() {
        let dir = tempfile::tempdir().unwrap();
        database_of_0_2_23(dir.path(), false);
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            assert!(!i.db.borrow().is_memory(), "the stored database was opened");
            let v: i64 = i.db.borrow().conn.query_row("SELECT v FROM schema_version", [], |r| r.get(0))?;
            assert_eq!(v as usize, Db::latest_version());
            assert!(Db::latest_version() >= 36);
            assert_eq!((count(&i, "messages"), count(&i, "conversations"), count(&i, "contacts"), count(&i, "groups")), (3, 2, 1, 1));
            assert_eq!((count(&i, "reactions"), count(&i, "polls"), count(&i, "prompts"), count(&i, "live_locations")), (1, 1, 1, 1));
            assert_eq!(i.db.borrow().kv_get_json::<i32>("kept")?, Some(41));
            let m = i.message_row("m1")?.expect("the old message");
            assert_eq!((m.body.as_deref(), m.conversation_id.as_str(), m.view_once, m.deleted_by), (Some("from before the update"), "d1", 0, None));
            let c = i.conversation_row("d1")?;
            assert_eq!(c.peer_account_id.as_deref(), Some("peer"));
            // Columns and tables of the versions since, on the old rows.
            assert!(i.group_ended("g1").is_none() && !i.labels_admins_only("g1") && i.member_label("g1", "peer").is_none());
            assert_eq!(i.scheduled_count("d1"), 0);
            i.store_private_quote("m1", &PrivateQuote { group_id: "g1".into(), text: Some("q".into()) })?;
            assert!(i.private_quote_of("m1").is_some());
            let (notices, public): (bool, Option<String>) = {
                let db = i.db.borrow();
                (db.conn.query_row("SELECT screenshot_notices FROM conversations WHERE id = 'd1'", [], |r| r.get(0))?, db.conn.query_row("SELECT public_name FROM groups WHERE group_id = 'g1'", [], |r| r.get(0))?)
            };
            assert!(notices && public.is_none());
            // And the backup's view of it reads every chat and message.
            assert_eq!(i.backup_message_ids()?.len(), 3);
            assert_eq!(i.conversation_lids()?.len(), 2);
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// The same update with temporary mode on: the app starts, nothing of the chats is left
    /// on disk (the group's own row aside), and nothing written afterwards reaches the disk,
    /// in the tables of the versions since either.
    #[tokio::test]
    async fn the_database_of_0_2_23_is_upgraded_in_temporary_mode() {
        let dir = tempfile::tempdir().unwrap();
        database_of_0_2_23(dir.path(), true);
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            let v: i64 = i.db.borrow().conn.query_row("SELECT v FROM schema_version", [], |r| r.get(0))?;
            assert_eq!(v as usize, Db::latest_version());
            assert!(i.temporary_mode());
            assert_eq!(TABLES.len(), CONTENT.len(), "a table of chat content added: list it in this test too");
            for table in CONTENT {
                let on_disk = count(&i, &format!("main.{table}"));
                assert_eq!(on_disk, if *table == "conversations" { 1 } else { 0 }, "main.{table}");
                let in_memory: i64 =
                    i.db.borrow().conn.query_row("SELECT COUNT(*) FROM sqlite_temp_master WHERE type = 'table' AND name = ?1", [table], |r| r.get(0))?;
                assert_eq!(in_memory, 1, "temp.{table}");
            }
            assert_eq!((count(&i, "contacts"), count(&i, "groups")), (1, 1), "the account itself is intact");
            assert_eq!(i.db.borrow().kv_get_json::<i32>("kept")?, Some(41));
            // A temporary session: a chat, a message, a private reply's quote, a poll.
            write_session(&i)?;
            assert!(i.private_quote_of(&uuid(10)).is_some());
            for table in CONTENT.iter().filter(|t| **t != "conversations") {
                assert_eq!(count(&i, &format!("main.{table}")), 0, "main.{table} after a temporary session");
            }
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }

    /// A chat with a message that is a private reply (its quote names a group) and a poll.
    fn write_session(i: &Inner) -> Result<()> {
        add_chat(i, &uuid(1), "t1")?;
        i.insert_message(message(&uuid(10), "t1", &uuid(1), "a private reply", vec![]))?;
        i.store_private_quote(&uuid(10), &PrivateQuote { group_id: "g1".into(), text: Some("the quoted text".into()) })?;
        i.db.borrow().conn.execute("INSERT INTO polls (message_id, conversation_id, json, created_at) VALUES (?1, 't1', '{}', 1)", [uuid(10)])?;
        i.db.borrow().conn.execute("INSERT INTO prompts (message_id, json) VALUES (?1, '{}')", [uuid(10)])?;
        Ok(())
    }

    /// Temporary mode keeps nothing of a private reply's quote (nor of a poll or a request)
    /// on disk; turning it on and off again loses none of what the messages already had; and
    /// in memory too a quote goes with its message.
    #[tokio::test]
    async fn temporary_mode_keeps_what_belongs_to_a_message_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = core(dir.path());
        core.run(|i| async move {
            write_session(&i)?;
            let belongs = ["private_quotes", "polls", "prompts", "messages"];
            i.set_temporary_mode(true)?;
            for table in belongs {
                assert_eq!((count(&i, &format!("main.{table}")), count(&i, &format!("temp.{table}"))), (0, 1), "{table}: moved, not lost");
            }
            // Written during the temporary session.
            i.insert_message(message(&uuid(11), "t1", &uuid(1), "another", vec![]))?;
            i.store_private_quote(&uuid(11), &PrivateQuote { group_id: "g1".into(), text: None })?;
            assert_eq!((count(&i, "main.private_quotes"), count(&i, "temp.private_quotes")), (0, 2));
            i.db.borrow().conn.execute("DELETE FROM messages WHERE id = ?1", [uuid(11)])?;
            assert!(i.private_quote_of(&uuid(11)).is_none(), "the quote goes with its message");
            assert!(i.private_quote_of(&uuid(10)).is_some());

            i.set_temporary_mode(false)?;
            for table in belongs {
                assert_eq!(count(&i, &format!("main.{table}")), 1, "{table}: back on disk with its message");
            }
            assert_eq!(i.private_quote_of(&uuid(10)).and_then(|q| q.text).as_deref(), Some("the quoted text"));

            // What an earlier version left of a temporary session (a quote without its
            // message) goes at the next start.
            i.store_private_quote(&uuid(12), &PrivateQuote { group_id: "g1".into(), text: Some("left behind".into()) })?;
            i.start_temporary_mode()?;
            assert!(i.private_quote_of(&uuid(12)).is_none() && i.private_quote_of(&uuid(10)).is_some());
            Ok(())
        })
        .await
        .unwrap();
        core.shutdown().await;
    }
}
