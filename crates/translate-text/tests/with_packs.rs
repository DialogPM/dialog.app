//! The engine for real, with models on this computer. Nothing is downloaded: without
//! `TRANSLATE_TEXT_PACKS`, a directory with the .zst files of the models under the names of
//! src/packs/models.rs, these tests do nothing. A pair whose files are not there is passed over.
//! `TRANSLATE_TEXT_LANGUAGES` ("en-ro ro-en de-ro") says which must be there.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use translate_text::engine::{Device, Engine};
use translate_text::packs::{self, Status};

/// The models unpacked into a directory of their own, as the app does it: from a server.
async fn packs_for(pairs: &[(&str, &str)]) -> Option<&'static Path> {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let from = PathBuf::from(std::env::var_os("TRANSLATE_TEXT_PACKS")?);
    let must = std::env::var("TRANSLATE_TEXT_LANGUAGES").unwrap_or_default();
    let _one = ONE.lock().await;
    let dir = DIR.get_or_init(|| tempfile::tempdir().unwrap()).path();
    for (a, b) in pairs {
        let legs = packs::legs(a, b).unwrap();
        if !legs.iter().flat_map(|m| m.files).all(|f| from.join(f.path).is_file()) {
            assert!(!must.split(' ').any(|m| m == format!("{a}-{b}")), "{a}-{b} is not in {}", from.display());
            return None;
        }
        let base = serve(from.clone()).await;
        packs::download(&reqwest::Client::new(), &base, dir, a, b, |_, _| {}).await.unwrap();
        assert_eq!(packs::pair_status(dir, a, b), Status::Installed);
    }
    Some(dir)
}

async fn serve(dir: PathBuf) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let at = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = at.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = at.accept().await {
            let mut buf = vec![0; 4096];
            let n = s.read(&mut buf).await.unwrap();
            let asked = String::from_utf8_lossy(&buf[..n]).split(' ').nth(1).unwrap().trim_start_matches('/').to_string();
            let body = std::fs::read(dir.join(asked)).unwrap();
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await;
            let _ = s.write_all(&body).await;
        }
    });
    format!("http://{addr}/")
}

fn engine() -> Engine {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now);
    Engine::new(Device { prepare_thread: || {}, thread_seconds: || START.get().unwrap().elapsed().as_secs_f64() })
}

async fn say(e: &Engine, dir: &Path, from: &str, to: &str, text: &str) -> String {
    let t = e.translate("1", dir, from, to, text, vec![]).await.unwrap();
    println!("{from}-{to}: {text:?} -> {:?}{}", t.text, if t.numbers_differ { " (numbers differ)" } else { "" });
    assert!(!t.numbers_differ, "{t:?}");
    t.text
}

/// All of `words` are in the text.
fn has(text: &str, words: &[&str]) {
    let low = text.to_lowercase();
    for w in words {
        assert!(low.contains(w), "{w:?} is not in {text:?}");
    }
}

#[tokio::test]
async fn english_and_romanian() {
    let Some(dir) = packs_for(&[("en", "ro"), ("ro", "en")]).await else { return };
    let e = engine();
    has(&say(&e, dir, "en", "ro", "Are we meeting tomorrow at the station?").await, &["mâine", "gar"]);
    has(&say(&e, dir, "ro", "en", "Ne vedem mâine la gară?").await, &["tomorrow", "station"]);
    let t = say(&e, dir, "en", "ro", "The rent is 1,250 euros 👍\n\nCall me at 0721 123 456, details at https://a.example/x?y=1").await;
    has(&t, &["chiri", "1,250", "👍\n\n", "0721 123 456", "https://a.example/x?y=1"]);
    // Today's letters.
    has(&say(&e, dir, "en", "ro", "I know you want to teach and to travel the country.").await, &["ș"]);
    assert!(!t.contains(['ş', 'ţ']));
}

#[tokio::test]
async fn through_english() {
    let Some(dir) = packs_for(&[("de", "ro"), ("hu", "ro")]).await else { return };
    let e = engine();
    has(&say(&e, dir, "de", "ro", "Morgen bringe ich die Unterlagen mit.").await, &["mâine", "aduc"]);
    has(&say(&e, dir, "hu", "ro", "Holnap találkozunk az állomáson.").await, &["mâine"]);
}

#[tokio::test]
async fn japanese_and_serbian() {
    let Some(dir) = packs_for(&[("ja", "en"), ("en", "ja"), ("en", "sr-Latn"), ("sr-Latn", "en")]).await else { return };
    let e = engine();
    has(&say(&e, dir, "ja", "en", "明日、駅で会いましょう。書類を持ってきます。").await, &["tomorrow", "station", ". "]);
    assert!(say(&e, dir, "en", "ja", "See you tomorrow at the station.").await.contains('駅'));
    let sr = say(&e, dir, "en", "sr-Latn", "See you tomorrow at the station, my friend.").await;
    assert!(!sr.chars().any(|c| ('а'..='џ').contains(&c)), "{sr}");
    has(&say(&e, dir, "sr-Latn", "en", "Vidimo se sutra na stanici.").await, &["tomorrow", "station"]);
    has(&say(&e, dir, "sr-Latn", "en", "Видимо се сутра на станици.").await, &["tomorrow", "station"]);
}

#[tokio::test]
async fn a_translation_can_be_stopped_and_waits_while_the_thread_is_held() {
    let Some(dir) = packs_for(&[("en", "ro")]).await else { return };
    let e = std::sync::Arc::new(engine());
    let long = "We will meet tomorrow evening at the station and go home together. ".repeat(100);
    let start = |text: &str| {
        let (e, text) = (e.clone(), text.to_string());
        tokio::spawn(async move { e.translate("x", dir, "en", "ro", &text, vec![]).await })
    };
    let t = start(&long);
    tokio::time::sleep(Duration::from_millis(100)).await;
    e.cancel("x");
    assert!(t.await.unwrap().unwrap_err().starts_with("cancelled: "));

    e.hold(true);
    let t = start("Good morning, my friend.");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!t.is_finished());
    e.hold(false);
    assert!(t.await.unwrap().is_ok());

    // Holding takes hold in the middle of a message, and stopping works meanwhile.
    let t = start(&long);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let clock = std::time::Instant::now();
    e.hold(true);
    assert!(clock.elapsed() < Duration::from_secs(2));
    e.cancel("x");
    assert!(t.await.unwrap().unwrap_err().starts_with("cancelled: "));
    e.hold(false);
}

#[tokio::test]
async fn this_computer_is_fast_enough() {
    let Some(dir) = packs_for(&[("en", "ro")]).await else { return };
    let seconds = engine().probe(dir, "en", "ro").await.unwrap();
    println!("{seconds:.3} s for {:?}", translate_text::probe::SENTENCE);
    if !cfg!(debug_assertions) {
        assert!(seconds < translate_text::probe::MAX_SECONDS);
    }
}

/// Texts nobody would write, and all of a file given in `TRANSLATE_TEXT_LINES` (one message a
/// line, "\\n" for a line break): each comes back, with its links and lines.
#[tokio::test]
async fn odd_texts() {
    let Some(dir) = packs_for(&[("en", "ro")]).await else { return };
    let e = engine();
    let mut texts: Vec<String> = ["\u{0}\u{1}abc", "a\u{0301}\u{0301}\u{0301}", "ØÙÚ ﷽ 𝕳𝖊𝖑𝖑𝖔", "🏳️‍🌈a🏳️‍🌈", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"].map(String::from).to_vec();
    texts.push("word ".repeat(600));
    if let Some(f) = std::env::var_os("TRANSLATE_TEXT_LINES") {
        texts.extend(std::fs::read_to_string(f).unwrap().lines().map(|l| l.replace("\\n", "\n")));
    }
    for text in texts {
        let t = match e.translate("1", dir, "en", "ro", &text, vec![]).await {
            Ok(t) => t.text,
            Err(e) if e.starts_with("too_long: ") => continue,
            Err(e) => panic!("{e}: {text:?}"),
        };
        println!("{text:?}\n    {t:?}");
        assert_eq!(t.matches('\n').count(), text.matches('\n').count());
        assert_eq!(t.matches("https://").count(), text.matches("https://").count());
    }
}
