//! Chat folders: tabs of the chat list the user makes (next to "All"). A folder has a name (and
//! an optional emoji), chats picked one by one and rules: every direct chat, every group, only
//! chats with unread messages, muted chats or not; chats picked to leave out stay out.
//!
//! The core only keeps and checks the list: the apps work out which chats a folder shows (the
//! same rules in app/src/lib/chatFolders.ts and mobile/lib/state/chat_folders.dart). Chats are
//! named by what they point to ("peer:<account id>", "group:<group id>"), which is the same on
//! all our devices, unlike local conversation ids.
//!
//! Until the user changes anything the list is the two tabs the apps always had (Unread and
//! Groups) as presets that can be renamed or removed, so nobody loses a tab. The list reaches
//! our other devices through the vault settings record (engine/vault.rs); the newest change
//! wins, like engine/dnd.rs.

use serde::{Deserialize, Serialize};

use super::Inner;
use crate::error::{CoreError, Result};
use crate::util::now_ms;

/// The most folders an account can have.
pub const MAX_FOLDERS: usize = 10;
/// Longest folder name (characters).
pub const MAX_NAME_CHARS: usize = 32;
/// Longest emoji (bytes: a flag or a family is several code points).
const MAX_EMOJI_BYTES: usize = 32;
/// The most chats a folder can list (included and left out, each).
pub const MAX_FOLDER_CHATS: usize = 500;
/// Folders the apps suggest; a folder made from one shows its translated name until renamed.
pub const PRESETS: [&str; 3] = ["unread", "direct", "groups"];
const KV_KEY: &str = "chat_folders";

/// Ids of the folders every account starts with (the same on every device, so they match
/// before the list is ever changed).
const DEFAULT_UNREAD_ID: &str = "00000000-0000-4000-8000-0000000f0001";
const DEFAULT_GROUPS_ID: &str = "00000000-0000-4000-8000-0000000f0002";

fn yes() -> bool {
    true
}

/// One folder (as stored, synced and given to the apps).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatFolder {
    pub id: String,
    /// Empty only for a preset that keeps its translated name.
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    /// One of [`PRESETS`] when made from a suggestion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Every direct chat.
    #[serde(default)]
    pub direct: bool,
    /// Every group.
    #[serde(default)]
    pub groups: bool,
    /// Only chats with unread messages.
    #[serde(default)]
    pub unread_only: bool,
    /// Muted chats too (off: muted chats are left out).
    #[serde(default = "yes")]
    pub muted: bool,
    /// Chats picked one by one ("peer:<account id>" / "group:<group id>").
    #[serde(default)]
    pub include: Vec<String>,
    /// Chats left out whatever the rules say.
    #[serde(default)]
    pub exclude: Vec<String>,
}

/// Stored list (also the vault copy).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatFoldersRecord {
    #[serde(default)]
    pub folders: Vec<ChatFolder>,
    /// When it was changed (ms), to keep the newest change across devices; 0 = never set
    /// (the account has the starting folders).
    #[serde(default)]
    pub updated_at: i64,
}

/// Payload of `get_chat_folders` / `set_chat_folders` and of the `chat_folders_changed` event.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChatFolders {
    pub folders: Vec<ChatFolder>,
    /// The most folders allowed.
    pub max: usize,
    /// The user has never changed the list (the apps offer the suggested folders then).
    pub untouched: bool,
}

fn preset_folder(id: &str, preset: &str) -> ChatFolder {
    ChatFolder {
        id: id.into(),
        name: String::new(),
        emoji: None,
        preset: Some(preset.into()),
        direct: preset != "groups",
        groups: preset != "direct",
        unread_only: preset == "unread",
        muted: true,
        include: Vec::new(),
        exclude: Vec::new(),
    }
}

/// The folders of an account that never changed them: the two tabs the apps always had.
pub fn default_folders() -> Vec<ChatFolder> {
    vec![preset_folder(DEFAULT_UNREAD_ID, "unread"), preset_folder(DEFAULT_GROUPS_ID, "groups")]
}

/// A chat as folders name it.
pub fn valid_chat_ref(r: &str) -> bool {
    let Some((kind, id)) = r.split_once(':') else { return false };
    matches!(kind, "peer" | "group") && !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Tidies a folder (trimmed name and emoji, no repeated chats) and checks it.
fn clean_folder(mut f: ChatFolder) -> Result<ChatFolder> {
    if !crate::util::is_id(&f.id) {
        return Err(CoreError::invalid("invalid folder id"));
    }
    f.name = f.name.trim().to_string();
    if f.name.chars().count() > MAX_NAME_CHARS || f.name.chars().any(char::is_control) {
        return Err(CoreError::invalid("invalid folder name"));
    }
    if let Some(p) = &f.preset {
        if !PRESETS.contains(&p.as_str()) {
            return Err(CoreError::invalid("unknown folder preset"));
        }
    }
    if f.name.is_empty() && f.preset.is_none() {
        return Err(CoreError::invalid("a folder needs a name"));
    }
    f.emoji = f.emoji.map(|e| e.trim().to_string()).filter(|e| !e.is_empty());
    if f.emoji.as_ref().is_some_and(|e| e.len() > MAX_EMOJI_BYTES || e.chars().any(|c| c.is_control() || c.is_whitespace())) {
        return Err(CoreError::invalid("invalid folder emoji"));
    }
    for list in [&mut f.include, &mut f.exclude] {
        let mut seen = std::collections::HashSet::new();
        list.retain(|r| seen.insert(r.clone()));
        if list.len() > MAX_FOLDER_CHATS || !list.iter().all(|r| valid_chat_ref(r)) {
            return Err(CoreError::invalid("invalid folder chats"));
        }
    }
    // A chat both picked and left out stays out: keep the lists apart.
    let exclude = f.exclude.clone();
    f.include.retain(|r| !exclude.contains(r));
    if f.include.is_empty() && !f.direct && !f.groups {
        return Err(CoreError::invalid("a folder needs chats"));
    }
    Ok(f)
}

/// Checks a whole list (at most [`MAX_FOLDERS`], ids not repeated).
pub fn clean_folders(folders: Vec<ChatFolder>) -> Result<Vec<ChatFolder>> {
    if folders.len() > MAX_FOLDERS {
        return Err(CoreError::invalid("too many folders"));
    }
    let mut ids = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(folders.len());
    for f in folders {
        if !ids.insert(f.id.clone()) {
            return Err(CoreError::invalid("repeated folder id"));
        }
        out.push(clean_folder(f)?);
    }
    Ok(out)
}

impl Inner {
    pub(super) fn chat_folders_record(&self) -> ChatFoldersRecord {
        self.db.borrow().kv_get_json(KV_KEY).ok().flatten().unwrap_or_default()
    }

    pub fn get_chat_folders(&self) -> ChatFolders {
        let r = self.chat_folders_record();
        let untouched = r.updated_at == 0;
        // A damaged stored list counts as the starting one.
        let folders = if untouched { default_folders() } else { clean_folders(r.folders).unwrap_or_else(|_| default_folders()) };
        ChatFolders { folders, max: MAX_FOLDERS, untouched }
    }

    /// Replaces the list (in its order) on all our devices.
    pub async fn set_chat_folders(&self, folders: Vec<ChatFolder>) -> Result<ChatFolders> {
        let folders = clean_folders(folders)?;
        let cur = self.chat_folders_record();
        let r = ChatFoldersRecord { folders, updated_at: now_ms().max(cur.updated_at + 1) };
        self.db.borrow().kv_set_json(KV_KEY, &r)?;
        self.vault_put_settings().await;
        let state = self.get_chat_folders();
        self.emit("chat_folders_changed", &state);
        Ok(state)
    }

    /// The list from another of our devices (vault settings record): newest change wins; a
    /// list that does not pass the checks is ignored.
    pub(super) fn apply_synced_chat_folders(&self, remote: ChatFoldersRecord) -> Result<()> {
        if remote.updated_at <= self.chat_folders_record().updated_at {
            return Ok(());
        }
        let Ok(folders) = clean_folders(remote.folders) else { return Ok(()) };
        let before = self.get_chat_folders();
        self.db.borrow().kv_set_json(KV_KEY, &ChatFoldersRecord { folders, updated_at: remote.updated_at })?;
        let after = self.get_chat_folders();
        if after != before {
            self.emit("chat_folders_changed", &after);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Core, CoreConfig, EventSink};
    use crate::error::ErrorCode;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Events(Mutex<Vec<String>>);
    impl EventSink for Events {
        fn emit(&self, e: &str, _: serde_json::Value) {
            self.0.lock().unwrap().push(e.to_string());
        }
    }

    fn folder(name: &str) -> ChatFolder {
        ChatFolder {
            id: crate::util::new_id(),
            name: name.into(),
            emoji: None,
            preset: None,
            direct: true,
            groups: false,
            unread_only: false,
            muted: true,
            include: Vec::new(),
            exclude: Vec::new(),
        }
    }

    #[test]
    fn folders_are_checked() {
        let peer = format!("peer:{}", crate::util::new_id());
        let group = format!("group:{}", crate::util::new_id());
        assert!(valid_chat_ref(&peer) && valid_chat_ref(&group));
        for bad in ["", "peer:", "chat:abc", "peer:a b", "group:../x", "peer"] {
            assert!(!valid_chat_ref(bad), "{bad}");
        }

        // Tidied: trimmed, repeats dropped, a chat both picked and left out stays out.
        let mut f = folder("  Work  ");
        f.emoji = Some(" 💼 ".into());
        f.direct = false;
        f.include = vec![peer.clone(), peer.clone(), group.clone()];
        f.exclude = vec![group.clone()];
        let f = clean_folders(vec![f]).unwrap().remove(0);
        assert_eq!(f.name, "Work");
        assert_eq!(f.emoji.as_deref(), Some("💼"));
        assert_eq!(f.include, vec![peer.clone()]);

        let refused = |f: ChatFolder| clean_folders(vec![f]).is_err();
        assert!(refused(folder("")), "a name or a preset");
        assert!(refused(folder(&"x".repeat(MAX_NAME_CHARS + 1))));
        assert!(refused(folder("a\u{0}b")));
        assert!(refused(ChatFolder { id: "x".into(), ..folder("a") }));
        assert!(refused(ChatFolder { preset: Some("other".into()), ..folder("a") }));
        assert!(refused(ChatFolder { emoji: Some("🙂".repeat(9)), ..folder("a") }));
        assert!(refused(ChatFolder { direct: false, ..folder("a") }), "no chats at all");
        assert!(refused(ChatFolder { include: vec!["nope".into()], ..folder("a") }));
        assert!(!refused(ChatFolder { name: String::new(), preset: Some("direct".into()), ..folder("") }));
        assert!(clean_folders((0..=MAX_FOLDERS).map(|i| folder(&i.to_string())).collect()).is_err());
        let one = folder("a");
        assert!(clean_folders(vec![one.clone(), one]).is_err(), "repeated id");

        // Records from other versions: missing fields have their defaults.
        let f: ChatFolder = serde_json::from_str(&format!(r#"{{"id":"{}","name":"n"}}"#, crate::util::new_id())).unwrap();
        assert!(f.muted && !f.direct && !f.groups && f.include.is_empty());
    }

    #[tokio::test]
    async fn set_and_sync() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [7u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: events.clone(),
        })
        .unwrap();
        core.run(|i| async move {
            // A new account has the two tabs the apps always had.
            let st = i.get_chat_folders();
            assert!(st.untouched);
            assert_eq!(st.max, MAX_FOLDERS);
            let presets: Vec<_> = st.folders.iter().map(|f| f.preset.clone().unwrap()).collect();
            assert_eq!(presets, ["unread", "groups"]);
            assert!(st.folders[0].unread_only && st.folders[0].direct && st.folders[0].groups);

            let e = i.set_chat_folders(vec![folder("")]).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::InvalidInput);
            assert!(i.get_chat_folders().untouched, "a refused list changes nothing");

            // Removing every folder is a change too (the starting ones do not come back).
            let st = i.set_chat_folders(vec![]).await?;
            assert!(!st.untouched && st.folders.is_empty());
            let st = i.set_chat_folders(vec![folder("Work"), folder("Family")]).await?;
            assert_eq!(st.folders.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Work", "Family"]);

            // Another device: older change loses, a bad list is ignored, newer wins.
            let local = i.chat_folders_record();
            i.apply_synced_chat_folders(ChatFoldersRecord { folders: vec![folder("Old")], updated_at: local.updated_at - 1 })?;
            assert_eq!(i.get_chat_folders().folders.len(), 2);
            i.apply_synced_chat_folders(ChatFoldersRecord { folders: vec![folder("")], updated_at: local.updated_at + 1 })?;
            assert_eq!(i.get_chat_folders().folders.len(), 2);
            i.apply_synced_chat_folders(ChatFoldersRecord { folders: vec![folder("New")], updated_at: local.updated_at + 2 })?;
            assert_eq!(i.get_chat_folders().folders[0].name, "New");
            i.set_chat_folders(vec![]).await?;
            assert!(i.chat_folders_record().updated_at > local.updated_at + 2, "a local change is always the newest");
            Ok(())
        })
        .await
        .unwrap();
        let changes = events.0.lock().unwrap().iter().filter(|e| *e == "chat_folders_changed").count();
        assert_eq!(changes, 4, "three sets and the synced change");
    }
}
