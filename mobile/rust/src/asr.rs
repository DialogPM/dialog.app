//! Speech to text (crates/voice-text) for the Dart side (mobile/lib/state/voice_text.dart): the
//! commands `asr_*` of [`invoke`](crate::api::core::invoke), and the core-style event `asr`.
//!
//! The recordings are read by the core and stay in this process, decrypted in memory only. The
//! recognition itself runs on its own thread; the calls here wait for it without holding up the
//! others. Packs are downloaded over the same route as everything else (the user's proxy).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chat_core::profiles::Profiles;
use serde_json::{json, Value};
use tokio::sync::Notify;
use voice_text::engine::{Engine, Listener, Live};
use voice_text::{cpu, packs};

static DIR: OnceLock<PathBuf> = OnceLock::new();
static ENGINE: LazyLock<Engine> = LazyLock::new(|| Engine::new(Arc::new(Events)));
/// The downloads going on, to be stopped.
static DOWNLOADS: LazyLock<Mutex<HashMap<String, Arc<Notify>>>> = LazyLock::new(Mutex::default);

/// The packs are the phone's, not an account's: they hold nothing personal.
pub(crate) fn set_data_dir(data_dir: &Path) {
    let _ = DIR.set(data_dir.join("voice-packs"));
}

struct Events;

fn event(payload: Value) {
    crate::api::core::send_event(&json!({ "event": "asr", "payload": payload }).to_string());
}

impl Listener for Events {
    fn progress(&self, id: &str, text: &str, part: f64) {
        event(json!({ "type": "progress", "id": id, "text": text, "part": part }));
    }

    fn dictation(&self, id: &str, live: &Live) {
        event(json!({ "type": "dictation", "id": id, "done": live.done, "open": live.open }));
    }

    fn working(&self, on: bool) {
        crate::mt::hold(on);
    }
}

/// Frees the memory of the model, for translation (crate::mt).
pub(crate) fn make_room() {
    ENGINE.unload();
}

fn text<'a>(req: &'a Value, key: &str) -> Result<&'a str, String> {
    req.get(key).and_then(Value::as_str).ok_or_else(|| format!("invalid_input: {key} is missing"))
}

/// Runs one of the commands; None when `cmd` is not one.
pub(crate) async fn invoke(profiles: &Profiles, cmd: &str, req: &Value) -> Option<Result<Value, String>> {
    let cmd = cmd.strip_prefix("asr_")?;
    let Some(dir) = DIR.get() else { return Some(Err("internal: core not started".into())) };
    Some(run(profiles, dir, cmd, req).await)
}

async fn run(profiles: &Profiles, dir: &Path, cmd: &str, req: &Value) -> Result<Value, String> {
    match cmd {
        // What this processor lacks (null: nothing), and the packs.
        "status" => {
            let mut v = packs::catalog(dir);
            v["missing"] = json!(cpu::missing());
            Ok(v)
        }
        "download" => download(dir, text(req, "id")?).await,
        "download_stop" => {
            if let Some(stop) = lock(&DOWNLOADS).get(text(req, "id")?) {
                stop.notify_one();
            }
            Ok(Value::Null)
        }
        "delete" => {
            let id = text(req, "id")?;
            if lock(&DOWNLOADS).contains_key(id) {
                return Err("busy: this pack is being downloaded".into());
            }
            ENGINE.unload();
            packs::delete(dir, id)?;
            Ok(Value::Null)
        }
        "probe" => {
            let speed = ENGINE.probe(dir, text(req, "lang")?).await?;
            log::info!("speech recognition: {:.1}x full, {:.1}x live", speed.full, speed.live);
            Ok(json!({ "full": speed.full, "live": speed.live, "transcribes": speed.transcribes(), "dictates": speed.dictates() }))
        }
        "transcribe" => {
            let recording = profiles.invoke("read_media", json!({ "path": text(req, "path")? })).await?;
            let recording = STANDARD.decode(recording.as_str().unwrap_or_default()).map_err(|e| format!("internal: {e}"))?;
            Ok(json!(ENGINE.transcribe(text(req, "id")?, dir, text(req, "lang")?, recording).await?))
        }
        "cancel" => {
            ENGINE.cancel(text(req, "id")?);
            Ok(Value::Null)
        }
        "dictate" => ENGINE.dictate(text(req, "id")?, dir, text(req, "lang")?).await.map(|()| Value::Null),
        // The next piece of the microphone: 16 kHz, 16 bits.
        "hear" => {
            let pcm = STANDARD.decode(text(req, "pcm")?).map_err(|e| format!("invalid_input: {e}"))?;
            ENGINE.hear(text(req, "id")?, voice_text::audio::from_pcm16(&pcm)).map(|()| Value::Null)
        }
        "finish" => Ok(json!(ENGINE.finish(text(req, "id")?).await?)),
        "drop" => {
            ENGINE.drop_dictation(text(req, "id")?);
            Ok(Value::Null)
        }
        "unload" => {
            ENGINE.unload();
            Ok(Value::Null)
        }
        _ => Err(format!("invalid_input: unknown command asr_{cmd}")),
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Takes the download off the list, however it ends.
struct Listed<'a>(&'a str);

impl Drop for Listed<'_> {
    fn drop(&mut self) {
        lock(&DOWNLOADS).remove(self.0);
    }
}

async fn download(dir: &Path, id: &str) -> Result<Value, String> {
    let stop = Arc::new(Notify::new());
    {
        // One at a time: the first ones would fetch the shared files twice.
        let mut all = lock(&DOWNLOADS);
        if !all.is_empty() {
            return Err("busy: another pack is being downloaded".into());
        }
        all.insert(id.to_string(), stop.clone());
    }
    let _listed = Listed(id);
    let cut = chat_core::proxy::Cut::new();
    let client = chat_core::platform::http::outside_client_builder(Duration::from_secs(20), Duration::from_secs(2 * 3600))
        .build()
        .map_err(|e| format!("internal: {e}"))?;
    let tell = |received: u64, total: u64| event(json!({ "type": "download", "id": id, "received": received, "total": total }));
    tokio::select! {
        biased;
        () = stop.notified() => Err("cancelled: stopped".into()),
        done = cut.run(packs::download(&client, packs::BASE_URL, dir, id, tell)) => match done {
            Ok(r) => r.map(|()| Value::Null),
            Err(e) => Err(e.to_string()),
        },
    }
}
