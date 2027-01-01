//! Translation of received messages (crates/translate-text) for the Dart side
//! (mobile/lib/state/translate.dart): the commands `mt_*` of
//! [`invoke`](crate::api::core::invoke), and the core-style event `mt`.
//!
//! Texts come in and go out through these calls and are not written anywhere: the app has the core
//! keep a finished translation. Languages are downloaded over the same route as everything else
//! (the user's proxy).
//!
//! Speech recognition (crate::asr) and translation never work at the same time, nor have their
//! models in memory together: recognition holds the translator while it works ([`hold`]), and a
//! translation has the recognizer free its model first.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Value};
use tokio::sync::Notify;
use translate_text::detect::{self, Detector};
use translate_text::engine::{Device, Engine};
use translate_text::packs::{self, Status};
use translate_text::{message, probe};
use voice_text::cpu;

static DIR: OnceLock<PathBuf> = OnceLock::new();
static ENGINE: LazyLock<Engine> = LazyLock::new(|| {
    Engine::new(Device {
        prepare_thread: || {
            cpu::prepare_thread();
        },
        thread_seconds: cpu::thread_seconds,
    })
});
static DETECTOR: OnceLock<Detector> = OnceLock::new();
/// The download going on: its pair, and how to stop it.
static DOWNLOAD: Mutex<Option<(String, String, Arc<Notify>)>> = Mutex::new(None);

/// The languages are the phone's, not an account's: they hold nothing personal.
pub(crate) fn set_data_dir(data_dir: &Path) {
    let _ = DIR.set(data_dir.join("translate-packs"));
}

/// Speech recognition starts (true) or stops working.
pub(crate) fn hold(on: bool) {
    ENGINE.hold(on);
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn text<'a>(req: &'a Value, key: &str) -> Result<&'a str, String> {
    req.get(key).and_then(Value::as_str).ok_or_else(|| format!("invalid_input: {key} is missing"))
}

fn texts(req: &Value, key: &str) -> Vec<String> {
    let list = req.get(key).and_then(Value::as_array);
    list.into_iter().flatten().filter_map(Value::as_str).map(String::from).collect()
}

/// `[[start, length], ...]` in UTF-16 units, as the app has them, in bytes. A mention that does not
/// fit the text becomes an empty one, so that the order stays.
fn mentions(req: &Value, text: &str) -> Vec<Range<usize>> {
    let place = |m: &Value| {
        let (start, len) = (m.get(0)?.as_u64()? as usize, m.get(1)?.as_u64()? as usize);
        Some(message::from_utf16(text, start)?..message::from_utf16(text, start.checked_add(len)?)?)
    };
    req.get("mentions").and_then(Value::as_array).into_iter().flatten().map(|m| place(m).unwrap_or(0..0)).collect()
}

/// Runs one of the commands; None when `cmd` is not one.
pub(crate) async fn invoke(cmd: &str, req: &Value) -> Option<Result<Value, String>> {
    let cmd = cmd.strip_prefix("mt_")?;
    let Some(dir) = DIR.get() else { return Some(Err("internal: core not started".into())) };
    Some(run(dir, cmd, req).await)
}

async fn run(dir: &Path, cmd: &str, req: &Value) -> Result<Value, String> {
    match cmd {
        // What this phone lacks (null: nothing), and the languages.
        "status" => Ok(json!({ "missing": translate_text::missing(cpu::total_memory()), "langs": packs::catalog(dir) })),
        "pair" => Ok(match packs::pair_status(dir, text(req, "from")?, text(req, "to")?) {
            Status::Unavailable => json!({ "status": "unavailable" }),
            Status::NeedsDownload { bytes } => json!({ "status": "download", "bytes": bytes }),
            Status::Installed => json!({ "status": "installed" }),
        }),
        "download" => download(dir, text(req, "from")?, text(req, "to")?).await,
        "download_stop" => {
            if let Some((_, _, stop)) = lock(&DOWNLOAD).as_ref() {
                stop.notify_one();
            }
            Ok(Value::Null)
        }
        "delete" => {
            if lock(&DOWNLOAD).is_some() {
                return Err("busy: a language is being downloaded".into());
            }
            ENGINE.unload();
            packs::delete(dir, text(req, "lang")?).map(|()| Value::Null)
        }
        "probe" => {
            crate::asr::make_room();
            let seconds = ENGINE.probe(dir, text(req, "from")?, text(req, "to")?).await?;
            log::info!("translation: {seconds:.2} s of work for a sentence");
            Ok(json!({ "seconds": seconds, "ok": seconds <= probe::MAX_SECONDS }))
        }
        // The language identification model, which is among the app's files.
        "detector" => {
            let model = STANDARD.decode(text(req, "model")?).map_err(|e| format!("invalid_input: {e}"))?;
            if DETECTOR.get().is_none() {
                let made = tokio::task::spawn_blocking(move || Detector::new(&model)).await.map_err(|e| format!("internal: {e}"))??;
                let _ = DETECTOR.set(made);
            }
            Ok(Value::Null)
        }
        // The words to judge a message by; "before": what the same person wrote just before it.
        "sample" => {
            let all = text(req, "text")?;
            let own = message::words(all, &mentions(req, all));
            let before: Vec<String> = texts(req, "before").iter().map(|t| message::words(t, &[])).collect();
            // "wide": a few words that could not be told alone, together with the ones before; null
            // when there are none.
            if req.get("wide").and_then(Value::as_bool).unwrap_or(false) {
                return Ok(json!(detect::wider(&own, &before)));
            }
            Ok(json!(detect::sample(&own, &before)))
        }
        // "apple": the word of the system's own judge, language to likelihood.
        "detect" => {
            let detector = DETECTOR.get().ok_or("no_detector: the model was not handed over")?;
            let (sample, own, to) = (text(req, "sample")?, texts(req, "own"), text(req, "to")?);
            let apple: Option<HashMap<String, f64>> = req.get("apple").and_then(|v| serde_json::from_value(v.clone()).ok());
            let scores = detect::combine(apple.map(|a| detect::from_apple(&a, sample)), detector.scores(sample));
            let words = message::count(sample);
            // "lean": the sample is a wide one, of a message that leans to this language.
            let offer = match req.get("lean").and_then(Value::as_str) {
                Some(lean) => detect::offer_leaning(&scores, words, lean, &own, to),
                None => detect::offer(&scores, words, &own, to),
            };
            // "picked": the user picked "to" for this message, which is translated from whatever else
            // it may be in.
            let picked = req.get("picked").and_then(Value::as_bool).unwrap_or(false);
            let guess = if picked { detect::source(&scores, to) } else { detect::guess(&scores, &own, to) };
            // Worth asking once more with a wide sample.
            let lean = if req.get("lean").is_none() { detect::lean(&scores, words, &own, to) } else { None };
            Ok(json!({ "offer": offer.map(|(l, _)| l), "guess": guess.map(|(l, _)| l), "lean": lean }))
        }
        "translate" => {
            let source = text(req, "text")?;
            crate::asr::make_room();
            let t = ENGINE.translate(text(req, "id")?, dir, text(req, "from")?, text(req, "to")?, source, mentions(req, source)).await?;
            let places: Vec<[usize; 2]> =
                t.mentions.iter().map(|m| [message::to_utf16(&t.text, m.start), t.text[m.clone()].encode_utf16().count()]).collect();
            Ok(json!({ "text": t.text, "numbers_differ": t.numbers_differ, "mentions": places }))
        }
        "cancel" => {
            ENGINE.cancel(text(req, "id")?);
            Ok(Value::Null)
        }
        "unload" => {
            ENGINE.unload();
            Ok(Value::Null)
        }
        _ => Err(format!("invalid_input: unknown command mt_{cmd}")),
    }
}

/// Takes the download off its place, however it ends.
struct Listed;

impl Drop for Listed {
    fn drop(&mut self) {
        *lock(&DOWNLOAD) = None;
    }
}

async fn download(dir: &Path, from: &str, to: &str) -> Result<Value, String> {
    let stop = Arc::new(Notify::new());
    {
        // One at a time: two languages may need the same files.
        let mut going_on = lock(&DOWNLOAD);
        if going_on.is_some() {
            return Err("busy: another language is being downloaded".into());
        }
        *going_on = Some((from.into(), to.into(), stop.clone()));
    }
    let _listed = Listed;
    let cut = chat_core::proxy::Cut::new();
    let client = chat_core::platform::http::outside_client_builder(Duration::from_secs(20), Duration::from_secs(2 * 3600))
        .build()
        .map_err(|e| format!("internal: {e}"))?;
    let tell = |received: u64, total: u64| {
        let payload = json!({ "type": "download", "from": from, "to": to, "received": received, "total": total });
        crate::api::core::send_event(&json!({ "event": "mt", "payload": payload }).to_string());
    };
    tokio::select! {
        biased;
        () = stop.notified() => Err("cancelled: stopped".into()),
        done = cut.run(packs::download(&client, packs::BASE_URL, dir, from, to, tell)) => match done {
            Ok(r) => r.map(|()| Value::Null),
            Err(e) => Err(e.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn ask(dir: &Path, cmd: &str, req: Value) -> Result<Value, String> {
        run(dir, cmd, &req).await
    }

    #[tokio::test]
    async fn the_commands_of_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        assert_eq!(ask(dir, "status", Value::Null).await.unwrap()["langs"].as_array().unwrap().len(), 42);
        assert_eq!(ask(dir, "pair", json!({ "from": "sw", "to": "ro" })).await.unwrap()["status"], "unavailable");
        let pair = ask(dir, "pair", json!({ "from": "de", "to": "ro" })).await.unwrap();
        assert!(pair["status"] == "download" && pair["bytes"].as_u64().unwrap() > 20_000_000);
        let e = ask(dir, "translate", json!({ "id": "1", "from": "en", "to": "ro", "text": "hi" })).await.unwrap_err();
        assert!(e.starts_with("no_pack: "), "{e}");
        assert!(ask(dir, "translate", json!({})).await.unwrap_err().starts_with("invalid_input: "));
        assert!(ask(dir, "other", json!({})).await.unwrap_err().starts_with("invalid_input: "));
        ask(dir, "download_stop", Value::Null).await.unwrap();
        ask(dir, "delete", json!({ "lang": "de" })).await.unwrap();
    }

    #[tokio::test]
    async fn the_language_of_a_message() {
        let dir = Path::new("/nowhere");
        let ro = |sample: &str| json!({ "sample": sample, "own": ["ro"], "to": "ro" });
        assert!(ask(dir, "detect", ro("x")).await.unwrap_err().starts_with("no_detector: "));
        assert!(ask(dir, "detector", json!({ "model": "eA==" })).await.unwrap_err().starts_with("damaged: "));
        let model = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../assets/lang-id/lid.176.ftz")).unwrap();
        ask(dir, "detector", json!({ "model": STANDARD.encode(model) })).await.unwrap();

        let sample = ask(dir, "sample", json!({ "text": "👍 Ana, are you coming?", "mentions": [[3, 3]], "before": [] })).await.unwrap();
        assert_eq!(sample, ", are you coming?".trim_start_matches(", "));
        let sample = ask(dir, "sample", json!({ "text": "hurry up", "before": ["we are waiting for you https://a.example"] })).await.unwrap();
        assert_eq!(sample, "we are waiting for you hurry up");
        assert_eq!(ask(dir, "detect", ro(sample.as_str().unwrap())).await.unwrap(), json!({ "offer": "en", "guess": "en", "lean": null }));
        assert_eq!(ask(dir, "detect", ro("ne vedem mâine la gară cu toții")).await.unwrap()["offer"], Value::Null);
        // Into a language picked for the message: from whatever it is in, unless it is in that one.
        let picked = |to: &str| json!({ "sample": "we are waiting for you", "own": [], "to": to, "picked": true });
        assert_eq!(ask(dir, "detect", picked("ro")).await.unwrap()["guess"], "en");
        assert_eq!(ask(dir, "detect", picked("en")).await.unwrap(), json!({ "offer": null, "guess": null, "lean": null }));
        // The system's judge is the one that counts where there is one.
        let mut req = ro("we are waiting for you");
        req["apple"] = json!({ "it": 0.95 });
        assert_eq!(ask(dir, "detect", req).await.unwrap()["offer"], "it");
    }

    #[test]
    fn mentions_are_counted_as_the_app_counts() {
        let t = "👍 Ana și Ion";
        let m = mentions(&json!({ "mentions": [[3, 3], [1, 2], [10, 3], ["x"]] }), t);
        assert_eq!(m.iter().map(|m| &t[m.clone()]).collect::<Vec<_>>(), ["Ana", "", "Ion", ""]);
    }
}
