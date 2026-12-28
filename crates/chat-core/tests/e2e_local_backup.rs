//! Local backups (engine/backup.rs) and attachments asked of our other devices
//! (engine/attachment_backfill.rs) against a real server: a backup made on one device is
//! restored on a new install of the same account with its media, refused by another account
//! and when altered; older backups beyond the number kept are deleted; nothing is written in
//! temporary mode. A device that lacks an attachment gets it from another device of ours.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8081 cargo test -p chat-core --test e2e_local_backup`

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chat_core::{Core, CoreConfig, CoreError, EventSink};
use serde_json::{json, Value};

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _event: &str, _payload: Value) {}
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

const PASSWORD: &str = "Backup-test-password-1";

struct Client(Core);

impl Client {
    fn new(dir: &Path) -> Self {
        std::fs::create_dir_all(dir).unwrap();
        Self(
            Core::start(CoreConfig {
                data_dir: dir.to_path_buf(),
                db_key: [7u8; 32],
                default_server_url: server(),
                platform: "cli".into(),
                events: Arc::new(NoEvents),
            })
            .unwrap(),
        )
    }

    async fn try_rpc(&self, cmd: &str, req: Value) -> Result<Value, CoreError> {
        chat_core::rpc::dispatch(&self.0, cmd, req).await
    }

    async fn rpc(&self, cmd: &str, req: Value) -> Value {
        self.try_rpc(cmd, req).await.unwrap_or_else(|e| panic!("{cmd}: {e:?}"))
    }

    /// Waits for a message of `conv` that `pred` accepts.
    async fn wait_message(&self, conv: &str, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..300 {
            let all = self.rpc("get_messages", json!({"conversation_id": conv, "limit": 200})).await;
            if let Some(m) = all.as_array().unwrap().iter().find(|m| pred(m)) {
                return m.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for {what}");
    }

    async fn conversation_with(&self, account_id: &Value) -> String {
        for _ in 0..300 {
            let all = self.rpc("list_conversations", json!({})).await;
            if let Some(c) = all.as_array().unwrap().iter().find(|c| &c["peer_account_id"] == account_id) {
                return c["id"].as_str().unwrap().to_string();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for the conversation with {account_id}");
    }

    async fn media_of(&self, m: &Value) -> Vec<u8> {
        let path = m["attachments"][0]["local_path"].as_str().expect("a local file");
        let data = self.rpc("read_media", json!({"path": path})).await;
        let s = data.as_str().unwrap();
        let s = s.split_once("base64,").map(|(_, r)| r).unwrap_or(s);
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(s).unwrap()
    }
}

fn b64(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn backups(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    v.sort();
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_backup_is_restored_on_a_new_install_and_attachments_come_from_our_devices() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let folder = base.path().join("backups");
    std::fs::create_dir_all(&folder).unwrap();

    let ana = Client::new(&base.path().join("ana"));
    let phone = Client::new(&base.path().join("phone"));
    let ana_acc = ana.rpc("register", json!({"server_url": server(), "password": PASSWORD, "device_name": "ana"})).await["account"].clone();
    let bob_acc = phone.rpc("register", json!({"server_url": server(), "password": PASSWORD, "device_name": "phone"})).await["account"].clone();
    let bob_number = bob_acc["number"].as_str().unwrap().to_string();

    // Ana sends Bob a text and a file; Bob's phone downloads the file.
    let a_conv = ana.rpc("open_direct_conversation", json!({"account_id": bob_acc["account_id"]})).await["id"].as_str().unwrap().to_string();
    let file: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    ana.rpc("send_message", json!({"conversation_id": a_conv, "text": "hello bob"})).await;
    ana.rpc(
        "send_message",
        json!({"conversation_id": a_conv, "text": "the report", "attachments": [{"data_base64": b64(&file), "file_name": "report.bin", "mime": "application/octet-stream", "kind": "file"}]}),
    )
    .await;
    let p_conv = phone.conversation_with(&ana_acc["account_id"]).await;
    let m = phone.wait_message(&p_conv, "the file", |m| m["text"] == "the report").await;
    let (mid, aid) = (m["id"].as_str().unwrap().to_string(), m["attachments"][0]["id"].as_str().unwrap().to_string());
    phone.rpc("download_attachment", json!({"message_id": mid, "attachment_id": aid})).await;
    phone.wait_message(&p_conv, "hello", |m| m["text"] == "hello bob").await;

    // --- backups ----------------------------------------------------------------------------
    let e = phone.try_rpc("local_backup_run", json!({})).await.unwrap_err();
    assert_eq!(e.message, "backup_no_folder");
    let bad = phone.try_rpc("local_backup_set_settings", json!({"folder": base.path().join("phone").join("x").to_string_lossy()})).await;
    assert!(bad.is_err(), "never inside the app's own data");
    let s = phone.rpc("local_backup_set_settings", json!({"folder": folder.to_string_lossy(), "keep": 2, "schedule": "weekly"})).await;
    assert_eq!((s["keep"].clone(), s["include_media"].clone(), s["schedule"].clone()), (json!(2), json!(true), json!("weekly")));
    let r = phone.rpc("local_backup_run", json!({})).await;
    assert!(r["messages"].as_u64().unwrap() >= 2, "{r}");
    assert_eq!(r["media"], 1);
    let first = r["path"].as_str().unwrap().to_string();
    let raw = std::fs::read(&first).unwrap();
    assert!(!raw.windows(9).any(|w| w == b"hello bob"), "nothing in the clear");
    assert!(!raw.windows(64).any(|w| w == &file[1000..1064]), "media in the clear");
    for _ in 0..2 {
        tokio::time::sleep(Duration::from_millis(1100)).await; // names have seconds
        phone.rpc("local_backup_run", json!({})).await;
    }
    let names = backups(&folder);
    assert_eq!(names.len(), 2, "the last two are kept: {names:?}");
    assert!(!names.iter().any(|n| first.ends_with(n.as_str())), "the oldest went");
    let latest = folder.join(names.last().unwrap()).to_string_lossy().to_string();
    let s = phone.rpc("local_backup_settings", json!({})).await;
    assert!(s["last_backup_at"].as_i64().is_some() && s["last_error"].is_null(), "{s}");

    // Not in temporary mode.
    phone.rpc("set_temporary_mode", json!({"enabled": true})).await;
    assert_eq!(phone.try_rpc("local_backup_run", json!({})).await.unwrap_err().message, "backup_temporary_mode");
    phone.rpc("set_temporary_mode", json!({"enabled": false})).await;
    assert_eq!(backups(&folder).len(), 2);

    // Another account cannot open it.
    assert_eq!(ana.try_rpc("local_backup_inspect", json!({"path": latest})).await.unwrap_err().message, "backup_wrong_account");
    assert_eq!(ana.try_rpc("local_backup_restore", json!({"path": latest})).await.unwrap_err().message, "backup_wrong_account");

    // --- restored on a new install of Bob's account -------------------------------------------
    let laptop = Client::new(&base.path().join("laptop"));
    laptop.rpc("login", json!({"server_url": server(), "number": bob_number, "password": PASSWORD, "device_name": "laptop"})).await;
    let info = laptop.rpc("local_backup_inspect", json!({"path": latest})).await;
    assert_eq!(info["with_media"], true);
    // An altered copy changes nothing.
    let mut damaged = std::fs::read(&latest).unwrap();
    let at = damaged.len() / 2;
    damaged[at] ^= 0x20;
    let damaged_path = base.path().join("damaged.dlgbackup");
    std::fs::write(&damaged_path, &damaged).unwrap();
    assert_eq!(laptop.try_rpc("local_backup_restore", json!({"path": damaged_path.to_string_lossy()})).await.unwrap_err().message, "backup_corrupt");
    let cut = base.path().join("cut.dlgbackup");
    std::fs::write(&cut, &damaged[..damaged.len() - 30]).unwrap();
    assert!(laptop.try_rpc("local_backup_restore", json!({"path": cut.to_string_lossy()})).await.is_err());

    let restored = laptop.rpc("local_backup_restore", json!({"path": latest})).await;
    assert!(restored["messages"].as_u64().unwrap() >= 2, "{restored}");
    assert_eq!(restored["media"].as_u64().unwrap() + restored["media_skipped"].as_u64().unwrap(), 1, "{restored}");
    let l_conv = laptop.conversation_with(&ana_acc["account_id"]).await;
    laptop.wait_message(&l_conv, "the restored text", |m| m["text"] == "hello bob").await;
    let m = laptop.wait_message(&l_conv, "the restored file", |m| m["text"] == "the report" && m["attachments"][0]["download_state"] == "done").await;
    assert_eq!(laptop.media_of(&m).await, file);
    // Again: nothing doubles.
    let again = laptop.rpc("local_backup_restore", json!({"path": latest})).await;
    assert_eq!(again["media"], 0);
    let all = laptop.rpc("get_messages", json!({"conversation_id": l_conv, "limit": 200})).await;
    assert_eq!(all.as_array().unwrap().iter().filter(|m| m["text"] == "hello bob").count(), 1);
    // And the laptop still talks with fresh sessions.
    let l_conv_ana = laptop.rpc("open_direct_conversation", json!({"account_id": ana_acc["account_id"]})).await["id"].as_str().unwrap().to_string();
    laptop.rpc("send_message", json!({"conversation_id": l_conv_ana, "text": "from the laptop"})).await;
    ana.wait_message(&a_conv, "the laptop's message", |m| m["text"] == "from the laptop").await;

    // --- an attachment asked of our other devices ----------------------------------------------
    let tablet = Client::new(&base.path().join("tablet"));
    tablet.rpc("login", json!({"server_url": server(), "number": bob_number, "password": PASSWORD, "device_name": "tablet"})).await;
    // Restored without media: the tablet knows the message, not the file.
    phone.rpc("local_backup_set_settings", json!({"include_media": false})).await;
    let r = phone.rpc("local_backup_run", json!({})).await;
    assert_eq!(r["media"], 0);
    tablet.rpc("local_backup_restore", json!({"path": r["path"]})).await;
    let t_conv = tablet.conversation_with(&ana_acc["account_id"]).await;
    let m = tablet.wait_message(&t_conv, "the file's message", |m| m["text"] == "the report").await;
    assert_ne!(m["attachments"][0]["download_state"], "done");
    tablet.rpc("request_attachment_from_devices", json!({"message_id": mid, "attachment_id": aid})).await;
    let m = tablet.wait_message(&t_conv, "the file from the phone", |m| m["text"] == "the report" && m["attachments"][0]["download_state"] == "done").await;
    assert!(m["attachments"][0]["backfill"].is_null(), "{m}");
    assert_eq!(tablet.media_of(&m).await, file);
    // Asked again right away: already here, nothing to do.
    tablet.rpc("request_attachment_from_devices", json!({"message_id": mid, "attachment_id": aid})).await;

}
