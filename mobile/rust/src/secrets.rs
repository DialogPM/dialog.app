//! The phone's secret store (iOS Keychain, Android Keystore) as the core's
//! `chat_core::secrets::SecretStore`.
//!
//! Used for one thing only: the database key of an account whose "remember the password on
//! this phone" is on (chat-core engine/local_lock.rs). The store itself is the Flutter app's
//! (mobile/lib/services/secret_store.dart, flutter_secure_storage); this side asks it over the
//! channels the bridge already has: a request goes out as the core event `secret_store`
//! (`{id, op, name, value}`), which the Dart backend answers, without passing it on to the
//! rest of the app, with the command `secret_store_reply` (`{id, ok, value, error}`).
//! An app that does not answer (not listening yet, or too slow) counts as no secret store.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use chat_core::secrets::SecretStore;
use tokio::sync::oneshot;

type Answer = Result<Option<String>, String>;

static PENDING: Mutex<Option<HashMap<u64, oneshot::Sender<Answer>>>> = Mutex::new(None);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// How long the app has to start listening to core events (the first request can come right
/// at app start), and to answer a request.
const LISTEN_WAIT: Duration = Duration::from_secs(5);
const ANSWER_WAIT: Duration = Duration::from_secs(20);

pub struct DartSecrets;

fn pending<T>(f: impl FnOnce(&mut HashMap<u64, oneshot::Sender<Answer>>) -> T) -> T {
    let mut guard = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(HashMap::new))
}

async fn ask(op: &str, name: &str, value: Option<&str>) -> Answer {
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let (tx, rx) = oneshot::channel();
    pending(|p| p.insert(id, tx));
    let msg = serde_json::json!({ "event": "secret_store", "payload": { "id": id, "op": op, "name": name, "value": value } }).to_string();
    let started = std::time::Instant::now();
    while !crate::api::core::send_event(&msg) {
        if started.elapsed() > LISTEN_WAIT {
            pending(|p| p.remove(&id));
            return Err("the app is not listening to the core".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    match tokio::time::timeout(ANSWER_WAIT, rx).await {
        Ok(Ok(answer)) => answer,
        _ => {
            pending(|p| p.remove(&id));
            Err("the app did not answer".into())
        }
    }
}

/// The Dart side's answer to a request (command `secret_store_reply`).
pub fn reply(req: &serde_json::Value) {
    let Some(id) = req.get("id").and_then(|v| v.as_u64()) else { return };
    let Some(tx) = pending(|p| p.remove(&id)) else { return };
    let answer = if req.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        Ok(req.get("value").and_then(|v| v.as_str()).map(str::to_string))
    } else {
        Err(req.get("error").and_then(|v| v.as_str()).unwrap_or("the secret store failed").to_string())
    };
    let _ = tx.send(answer);
}

#[async_trait::async_trait]
impl SecretStore for DartSecrets {
    async fn set(&self, name: &str, secret: &str) -> Result<(), String> {
        ask("set", name, Some(secret)).await.map(|_| ())
    }

    async fn get(&self, name: &str) -> Result<Option<String>, String> {
        ask("get", name, None).await
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        ask("delete", name, None).await.map(|_| ())
    }
}
