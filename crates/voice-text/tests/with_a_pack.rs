//! The recognizer for real, with a language pack on this computer. Nothing is downloaded: without
//! `VOICE_TEXT_PACKS` (a directory with ro-sq.tzf, silero_vad.onnx and tinypar.tpar) and
//! `VOICE_TEXT_CLIP` (Romanian speech, half a minute or so) these tests do nothing.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use voice_text::engine::{Engine, Listener, Live};

#[derive(Default)]
struct Log(Mutex<Vec<String>>);

impl Listener for Log {
    fn progress(&self, id: &str, _: &str, _: f64) {
        self.0.lock().unwrap().push(format!("progress {id}"));
    }
    fn dictation(&self, id: &str, live: &Live) {
        self.0.lock().unwrap().push(format!("live {id} {}", live.done.len() + live.open.len()));
    }
}

fn given() -> Option<(PathBuf, Vec<u8>)> {
    let packs = std::env::var_os("VOICE_TEXT_PACKS")?;
    Some((packs.into(), std::fs::read(std::env::var_os("VOICE_TEXT_CLIP")?).unwrap()))
}

fn samples(clip: &[u8]) -> Vec<f32> {
    let mut x = Vec::new();
    voice_text::audio::decode(clip.to_vec(), |s, _| {
        x.extend_from_slice(s);
        true
    })
    .unwrap();
    x
}

#[tokio::test]
async fn a_recording_and_a_dictation() {
    let Some((packs, clip)) = given() else { return };
    let log = Arc::new(Log::default());
    let e = Engine::new(log.clone());
    let text = e.transcribe("a", &packs, "ro", clip.clone()).await.unwrap();
    assert!(text.split_whitespace().count() > 20, "{text}");

    e.dictate("d", &packs, "ro").await.unwrap();
    for piece in samples(&clip)[..16000 * 6].chunks(1600) {
        e.hear("d", piece.to_vec()).unwrap();
    }
    let said = e.finish("d").await.unwrap();
    assert!(!said.is_empty() && text.starts_with(said.split_whitespace().next().unwrap()), "{said}");
    assert!(log.0.lock().unwrap().iter().any(|l| l.starts_with("live d ")));
    assert!(e.hear("d", vec![0.0; 10]).unwrap_err().starts_with("cancelled: "));

}

/// With the two fast cores of a phone. `--nocapture` shows the figures; `VOICE_TEXT_THREADS` tries
/// another number.
#[tokio::test]
async fn this_computer_is_fast_enough() {
    let Some((packs, _)) = given() else { return };
    let threads = std::env::var("VOICE_TEXT_THREADS").map_or(2, |n| n.parse().unwrap());
    let e = Engine::with_threads(Arc::new(Log::default()), threads);
    let start = std::time::Instant::now();
    let speed = e.probe(&packs, "ro").await.unwrap();
    println!("{threads} threads: {speed:?}, measured in {:?}", start.elapsed());
    assert!(speed.transcribes() && speed.dictates(), "{speed:?}");
}

#[tokio::test]
async fn dictation_goes_before_a_transcription_which_is_done_afterwards() {
    let Some((packs, clip)) = given() else { return };
    let e = Arc::new(Engine::new(Arc::new(Log::default())));
    let long = {
        let (e, packs, clip) = (e.clone(), packs.clone(), clip.clone());
        tokio::spawn(async move { e.transcribe("a", &packs, "ro", clip).await })
    };
    tokio::task::yield_now().await;
    e.dictate("d", &packs, "ro").await.unwrap();
    e.drop_dictation("d");
    assert!(!long.await.unwrap().unwrap().is_empty());
}

#[tokio::test]
async fn a_transcription_can_be_stopped_and_asked_for_again() {
    let Some((packs, clip)) = given() else { return };
    let e = Arc::new(Engine::new(Arc::new(Log::default())));
    let run = |id: &'static str| {
        let (e, packs, clip) = (e.clone(), packs.clone(), clip.clone());
        tokio::spawn(async move { e.transcribe(id, &packs, "ro", clip).await })
    };
    let (first, second) = (run("a"), run("b"));
    tokio::task::yield_now().await;
    e.cancel("b");
    assert!(second.await.unwrap().unwrap_err().starts_with("cancelled: "));
    assert!(first.await.unwrap().is_ok());
    e.unload();
    assert!(run("b").await.unwrap().is_ok(), "loads the model again");
}
