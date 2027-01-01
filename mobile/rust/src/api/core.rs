//! Bridge between the Flutter app and the shared Rust core (`chat_core`).
//!
//! The Dart side calls [`invoke`] with the same command names and JSON requests as the
//! desktop app (see `app/src/lib/backend.ts`), and listens to core events through [`events`].
//!
//! Several accounts can live on the phone (local profiles, shared with the desktop app:
//! `chat_core::profiles`). The app starts on a blank profile (the start screen); the profile
//! commands (`profiles_list`, `profile_open`, `profile_close`, ...) go through [`invoke`] like
//! the core commands and swap the active profile's core in place. Only the active profile's
//! core runs (connection, notifications, calls).

use std::sync::{Arc, Mutex, OnceLock};

use chat_core::profiles::Profiles;
use chat_core::EventSink;

use crate::frb_generated::StreamSink;

static PROFILES: OnceLock<Profiles> = OnceLock::new();
static SINK: Mutex<Option<StreamSink<String>>> = Mutex::new(None);

/// Configuration passed by the Flutter app at startup.
pub struct BridgeConfig {
    /// App-private directory: the profiles registry, the profiles' data directories, and the
    /// account of versions before profiles (kept in place as the profile "default").
    pub data_dir: String,
    /// Unused (kept for the generated bindings): every profile's core starts with its own
    /// per-run key, since local data is written to disk only once locked with the password.
    pub db_key_hex: String,
    /// Built-in default server URL.
    pub default_server_url: String,
    /// "android" | "ios" | "desktop"
    pub platform: String,
}

struct FlutterEvents;

impl EventSink for FlutterEvents {
    fn emit(&self, event: &str, payload: serde_json::Value) {
        let msg = serde_json::json!({ "event": event, "payload": payload }).to_string();
        if let Ok(guard) = SINK.lock() {
            if let Some(sink) = guard.as_ref() {
                let _ = sink.add(msg);
            }
        }
    }
}

/// Sends one raw event message to the Dart side; false when it is not listening (yet).
pub(crate) fn send_event(msg: &str) -> bool {
    match SINK.lock() {
        Ok(guard) => guard.as_ref().is_some_and(|sink| sink.add(msg.to_string()).is_ok()),
        Err(_) => false,
    }
}

/// Loads the profiles and starts the blank profile of the start screen (idempotent: later
/// calls are ignored).
pub fn start_core(config: BridgeConfig) -> anyhow::Result<()> {
    if PROFILES.get().is_some() {
        return Ok(());
    }
    crate::asr::set_data_dir(config.data_dir.as_ref());
    crate::mt::set_data_dir(config.data_dir.as_ref());
    // The phone's secret store holds one thing: the key of an account whose "remember the
    // password on this phone" is on (crate::secrets).
    let secrets: chat_core::secrets::Secrets = Some(Arc::new(crate::secrets::DartSecrets));
    let profiles = Profiles::start_with_secrets(config.data_dir.into(), config.default_server_url, config.platform, Arc::new(FlutterEvents), secrets)
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let _ = PROFILES.set(profiles);
    Ok(())
}

/// Stream of core events as JSON strings: `{"event": "<name>", "payload": ...}`.
pub fn events(sink: StreamSink<String>) -> anyhow::Result<()> {
    *SINK.lock().map_err(|_| anyhow::anyhow!("event sink poisoned"))? = Some(sink);
    Ok(())
}

/// Runs a core command on the active profile, or a profile command. `req_json` is the JSON
/// request ("null" when the command has none); returns the JSON result. Errors are strings of
/// the form "<code>: <message>".
pub async fn invoke(cmd: String, req_json: String) -> anyhow::Result<String> {
    let req: serde_json::Value = if req_json.trim().is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_str(&req_json)?
    };
    if cmd == "set_low_memory" {
        // The app's word about this phone, `{"on": bool}`, given before the core starts
        // (chat_core::device).
        chat_core::device::set_low_memory(req.get("on").and_then(|v| v.as_bool()) == Some(true));
        return Ok("null".into());
    }
    let profiles = PROFILES.get().ok_or_else(|| anyhow::anyhow!("internal: core not started"))?;
    if cmd == "secret_store_reply" {
        // The app's answer to a request of the core's secret store (crate::secrets).
        crate::secrets::reply(&req);
        return Ok("null".into());
    }
    // Speech to text, which is this app's only (crate::asr).
    if let Some(done) = crate::asr::invoke(profiles, &cmd, &req).await {
        return done.map(|v| v.to_string()).map_err(|e| anyhow::anyhow!(e));
    }
    // Translation of received messages, likewise (crate::mt).
    if let Some(done) = crate::mt::invoke(&cmd, &req).await {
        return done.map(|v| v.to_string()).map_err(|e| anyhow::anyhow!(e));
    }
    match profiles.invoke(&cmd, req).await {
        Ok(v) => Ok(v.to_string()),
        Err(e) => Err(anyhow::anyhow!(e)),
    }
}

/// Generates a random 32-byte database key (hex). Not called any more ([`BridgeConfig`] has no
/// use for a key); kept so that the generated bindings stay as they are.
#[flutter_rust_bridge::frb(sync)]
pub fn new_db_key() -> String {
    hex::encode(chat_core::crypto::random_bytes::<32>())
}
