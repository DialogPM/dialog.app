//! Tries the recognizer on this computer, with a pack downloaded beforehand:
//! `transcribe <directory of the packs> <language> <recording> [live]`. Prints the text and the speed.

use std::sync::Arc;
use std::time::Instant;

use voice_text::engine::{Engine, Listener, Live};

struct Print;

impl Listener for Print {
    fn progress(&self, _: &str, text: &str, part: f64) {
        eprintln!("[{:3.0}%] {}", part * 100.0, text.lines().last().unwrap_or(""));
    }
    fn dictation(&self, _: &str, live: &Live) {
        eprintln!("[live] {} | {}", live.done, live.open);
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, lang, file, rest @ ..] = &args[..] else { return Err("transcribe <packs> <language> <recording> [live]".into()) };
    let dir = std::path::Path::new(dir);
    let recording = std::fs::read(file).map_err(|e| e.to_string())?;
    let mut samples = Vec::new();
    voice_text::audio::decode(recording.clone(), |s, _| {
        samples.extend_from_slice(s);
        true
    })?;
    let seconds = samples.len() as f64 / voice_text::audio::RATE as f64;
    let engine = Engine::new(Arc::new(Print));
    let start = Instant::now();
    let speed = engine.probe(dir, lang).await?;
    println!("probe: {:.1}x full, {:.1}x live, took {:.2} s with loading", speed.full, speed.live, start.elapsed().as_secs_f64());
    let start = Instant::now();
    let text = if rest.is_empty() {
        engine.transcribe("1", dir, lang, recording).await?
    } else {
        engine.dictate("1", dir, lang).await?;
        // As fast as it goes, without filling the queue.
        for piece in samples.chunks(1600) {
            while engine.hear("1", piece.to_vec()).is_err_and(|e| e.starts_with("too_slow")) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }
        while let Err(e) = engine.hear("1", Vec::new()) {
            if !e.starts_with("too_slow") {
                return Err(e);
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        engine.finish("1").await?
    };
    let took = start.elapsed().as_secs_f64();
    println!("{text}\n{seconds:.1} s of speech in {took:.2} s: {:.1}x", seconds / took);
    Ok(())
}
