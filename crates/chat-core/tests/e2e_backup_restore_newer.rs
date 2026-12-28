//! Restoring a local backup (engine/backup.rs) on a device whose state is newer than the
//! backup, against a real server: the chat settings changed since (mute, archive, pin, timer,
//! exceptions while muted) and the privacy settings are not taken back, neither on the device
//! that restores nor, through the server vault, on the account's other devices.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8081 cargo test -p chat-core --test e2e_backup_restore_newer`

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

const PASSWORD: &str = "Backup-test-password-2";
const MUTED_UNTIL: i64 = 9_000_000_000_000;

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

    /// The chat with `account_id`, once `pred` accepts it.
    async fn wait_chat(&self, account_id: &Value, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..300 {
            let all = self.rpc("list_conversations", json!({})).await;
            if let Some(c) = all.as_array().unwrap().iter().find(|c| &c["peer_account_id"] == account_id && pred(c)) {
                return c.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for {what}");
    }

    async fn privacy(&self) -> Value {
        self.rpc("get_account_details", json!({})).await["privacy"].clone()
    }
}

/// What the test changes after the backup, as a chat shows it.
fn settings(c: &Value) -> (Value, Value, Value, Value, Value) {
    (c["muted_until"].clone(), c["archived"].clone(), c["pinned"].clone(), c["disappearing_seconds"].clone(), c["notify_replies"].clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restore_does_not_take_back_newer_settings_on_any_device() {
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
    let a_conv = ana.rpc("open_direct_conversation", json!({"account_id": bob_acc["account_id"]})).await["id"].as_str().unwrap().to_string();
    ana.rpc("send_message", json!({"conversation_id": a_conv, "text": "hello bob"})).await;
    let p_conv = phone.wait_chat(&ana_acc["account_id"], "the chat on the phone", |_| true).await["id"].as_str().unwrap().to_string();
    // Accepted, so that its settings can be changed like any chat's.
    phone.rpc("send_message", json!({"conversation_id": p_conv, "text": "hello ana"})).await;

    // The backup: the chat as it is at first (not muted, not archived, no timer).
    phone.rpc("local_backup_set_settings", json!({"folder": folder.to_string_lossy()})).await;
    let backup = phone.rpc("local_backup_run", json!({})).await["path"].as_str().unwrap().to_string();

    // Since the backup, on the phone.
    phone
        .rpc(
            "set_conversation_settings",
            json!({"conversation_id": p_conv, "muted_until": MUTED_UNTIL, "archived": true, "pinned": true, "disappearing_seconds": 3600, "notify_replies": true}),
        )
        .await;
    phone.rpc("set_privacy", json!({"last_seen": "nobody", "read_receipts": false})).await;
    let newer = (json!(MUTED_UNTIL), json!(true), json!(true), json!(3600), json!(true));
    let p = phone.wait_chat(&ana_acc["account_id"], "the phone's own change", |c| c["archived"] == true).await;
    assert_eq!(settings(&p), newer, "{p}");
    let newer_privacy = phone.privacy().await;
    assert_eq!((newer_privacy["last_seen"].clone(), newer_privacy["read_receipts"].clone()), (json!("nobody"), json!(false)));

    // A new device of the account gets that state from the vault, then restores the old backup.
    let laptop = Client::new(&base.path().join("laptop"));
    laptop.rpc("login", json!({"server_url": server(), "number": bob_number, "password": PASSWORD, "device_name": "laptop"})).await;
    let l = laptop.wait_chat(&ana_acc["account_id"], "the chat's settings from the vault", |c| settings(c) == newer).await;
    assert_eq!(settings(&l), newer);
    for _ in 0..100 {
        if laptop.privacy().await == newer_privacy {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(laptop.privacy().await, newer_privacy, "the privacy settings from the vault");

    let restored = laptop.rpc("local_backup_restore", json!({"path": backup})).await;
    assert!(restored["messages"].as_u64().unwrap() >= 2, "{restored}");
    assert_eq!(restored["records_failed"], 0, "{restored}");
    let l = laptop.wait_chat(&ana_acc["account_id"], "the chat after the restore", |_| true).await;
    assert_eq!(settings(&l), newer, "the restore took back newer settings on the device that restored: {l}");
    assert_eq!(laptop.privacy().await, newer_privacy);

    // The restored device uploads what it restored; the phone pulls it. For as long as that
    // takes (and some more), the phone keeps its settings.
    for _ in 0..80 {
        let p = phone.wait_chat(&ana_acc["account_id"], "the chat on the phone", |_| true).await;
        assert_eq!(settings(&p), newer, "the restore took back newer settings on another device: {p}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(phone.privacy().await, newer_privacy);
    assert_eq!(laptop.privacy().await, newer_privacy);
    let l = laptop.wait_chat(&ana_acc["account_id"], "the chat on the laptop", |_| true).await;
    assert_eq!(settings(&l), newer);
}
