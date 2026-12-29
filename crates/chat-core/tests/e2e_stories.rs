//! Stories (engine/stories.rs) between real clients: who gets one, the photo, seeing, liking,
//! answering, taking back, and the end after a day on the devices and on the server.
//!
//! `scripts/test-e2e.sh --test e2e_stories`
#![cfg(feature = "insecure-test-hooks")]

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use chat_core::content::{StoryMessage, StoryPost};
use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use serde_json::{json, Value};

const PASSWORD: &str = "stories test password long enough";
const HOUR: i64 = 3600 * 1000;

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);

impl EventSink for Events {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

struct Client {
    name: &'static str,
    core: Core,
    events: Arc<Events>,
    dir: tempfile::TempDir,
}

impl Client {
    fn new(name: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: server(),
            platform: "cli".into(),
            events: events.clone(),
        })
        .unwrap();
        Self { name, core, events, dir }
    }

    async fn register(name: &'static str) -> (Self, AccountInfo) {
        let c = Self::new(name);
        let u = server();
        let r = c.core.run(move |i| async move { i.register(&u, PASSWORD, "test").await }).await.unwrap();
        c.online().await;
        (c, r.account)
    }

    async fn online(&self) {
        self.wait("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
        // What the server can do is asked right after connecting.
        for _ in 0..100 {
            if self.core.run(|i| async move { Ok(i.stories_supported()) }).await.unwrap() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: stories not supported", self.name);
    }

    async fn wait(&self, what: &str, pred: impl Fn(&str, &Value) -> bool) -> Value {
        for _ in 0..300 {
            if let Some((_, v)) = self.events.0.lock().unwrap().iter().rev().find(|(n, v)| pred(n, v)) {
                return v.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}", self.name);
    }

    async fn incoming(&self, text: &str) -> Value {
        self.wait(text, |n, v| n == "message" && v["is_new_incoming"] == true && v["message"]["text"] == text).await["message"].clone()
    }

    async fn feed(&self) -> StoryFeed {
        self.core.run(|i| async move { i.stories_feed() }).await.unwrap()
    }

    /// The feed once `ok` holds.
    async fn feed_when(&self, what: &str, ok: impl Fn(&StoryFeed) -> bool) -> StoryFeed {
        for _ in 0..300 {
            let f = self.feed().await;
            if ok(&f) {
                return f;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{}: timed out waiting for {what}: {:?}", self.name, self.feed().await);
    }

    async fn post(&self, req: Value) -> Story {
        let req: StoryPostRequest = serde_json::from_value(req).unwrap();
        self.core.run(move |i| async move { i.story_post(req).await }).await.unwrap()
    }

    async fn say(&self, conv: &str, text: &str) {
        let req: SendMessageRequest = serde_json::from_value(json!({ "conversation_id": conv, "text": text })).unwrap();
        self.core.run(move |i| async move { i.send_message(req).await }).await.unwrap();
    }

    /// The photo of a story, read from this client's folder.
    async fn photo_of(&self, s: &Story) -> Vec<u8> {
        let p = s.photo.as_ref().unwrap().local_path.clone().unwrap();
        assert!(image::load_from_memory(&std::fs::read(&p).unwrap()).is_err(), "encrypted on the disk");
        self.core.run(move |i| async move { i.read_media_file(std::path::Path::new(&p)).await }).await.unwrap()
    }

    /// How many files of the photos of stories are left in this client's folders.
    fn story_files(&self) -> usize {
        ["media", "media-temp"].iter().filter_map(|d| std::fs::read_dir(self.dir.path().join(d)).ok()).flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("story-")).count()
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

/// Runs SQL against the server's database.
fn sql(query: &str) -> String {
    let cmd = std::env::var("CHATAPP_E2E_SQL").expect("CHATAPP_E2E_SQL");
    let mut child = std::process::Command::new("sh")
        .args(["-c", &format!("{cmd} -N")])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(query.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

/// A direct chat both accepted.
async fn befriend(a: &Client, b: &Client, b_acc: &AccountInfo) {
    let (num, id) = (b_acc.number.clone(), b_acc.account_id.clone());
    a.core.run(move |i| async move { i.add_contact_by_number(&num, None).await }).await.unwrap();
    let conv = a.core.run(move |i| async move { i.open_direct_conversation(&id).await }).await.unwrap().id;
    let hello = format!("hello {}", b.name);
    a.say(&conv, &hello).await;
    let at_b = b.incoming(&hello).await["conversation_id"].as_str().unwrap().to_string();
    let c = at_b.clone();
    b.core.run(move |i| async move { i.accept_conversation(&c).await }).await.unwrap();
    let back = format!("hello from {}", b.name);
    b.say(&at_b, &back).await;
    a.incoming(&back).await;
}

fn photo() -> String {
    let img = image::RgbImage::from_fn(320, 240, |x, y| image::Rgb([(x / 2) as u8, y as u8, 77]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(out.into_inner())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_day_of_stories() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let (ana, ana_acc) = Client::register("ana").await;
    let (bob, bob_acc) = Client::register("bob").await;
    let (eve, eve_acc) = Client::register("eve").await;
    let (dan, _) = Client::register("dan").await;
    let laptop = Client::new("laptop");
    let (u, num) = (server(), ana_acc.number.clone());
    laptop.core.run(move |i| async move { i.login(&u, &num, PASSWORD, "laptop", None).await }).await.unwrap();
    laptop.online().await;
    befriend(&ana, &bob, &bob_acc).await;
    befriend(&ana, &eve, &eve_acc).await;
    let e = eve_acc.account_id.clone();
    ana.core.run(move |i| async move { i.set_blocked(&e, true) }).await.unwrap();

    // A photo reaches the contact, decrypted, and our other device; its size on the wire is a
    // short-lived attachment.
    let s = ana.post(json!({ "kind": "photo", "text": "the lake", "link": "https://example.org/lake", "photo": { "data_base64": photo() } })).await;
    ana.feed_when("sent", |f| f.mine[0].state.as_deref() == Some("sent")).await;
    let done = |s: &Story| s.photo.as_ref().is_some_and(|p| p.download_state == "done");
    let f = bob.feed_when("the photo", |f| f.authors.first().is_some_and(|a| done(&a.stories[0]))).await;
    let at_bob = &f.authors[0].stories[0];
    assert_eq!(f.authors[0].account_id, ana_acc.account_id);
    assert!(f.authors[0].has_new && !at_bob.seen && at_bob.views.is_none() && at_bob.state.is_none());
    assert_eq!((at_bob.id.as_str(), at_bob.text.as_deref(), at_bob.link.as_deref()), (s.id.as_str(), Some("the lake"), Some("https://example.org/lake")));
    let (posted, got) = (ana.photo_of(&s).await, bob.photo_of(at_bob).await);
    assert_eq!(posted, got);
    assert_eq!((image::load_from_memory(&got).unwrap().width(), at_bob.photo.as_ref().unwrap().width), (320, Some(320)));
    let f = laptop.feed_when("our own story", |f| f.mine.first().is_some_and(done)).await;
    assert!(f.mine[0].is_me && f.authors.is_empty());

    // Neither the blocked contact nor a stranger; and what those post does not come in, not
    // even from a modified app.
    for (c, n) in [(&eve, 1), (&dan, 2)] {
        let to = ana_acc.account_id.clone();
        let p = StoryPost { id: format!("{n:08x}-1111-4222-8333-944455556666"), kind: "text".into(), text: Some("let me in".into()), created_at: now(), ..Default::default() };
        c.core.run(move |i| async move { i.insecure_send_story(&to, StoryMessage::Post(p)).await }).await.unwrap();
    }
    // Bob's own story comes in, after those.
    let from_bob = bob.post(json!({ "kind": "text", "text": "hi all", "background": "#1F4E79" })).await;
    let f = ana.feed_when("bob's story", |f| !f.authors.is_empty()).await;
    assert_eq!((f.authors.len(), f.authors[0].account_id.as_str()), (1, bob_acc.account_id.as_str()));
    assert_eq!((f.authors[0].stories[0].id.as_str(), f.authors[0].stories[0].background.as_deref()), (from_bob.id.as_str(), Some("#1f4e79")));
    for c in [&eve, &dan] {
        let f = c.feed().await;
        assert!(f.authors.is_empty() && f.mine.is_empty(), "{}: {f:?}", c.name);
    }

    // Seen, liked and answered.
    let id = s.id.clone();
    let m = bob
        .core
        .run(move |i| async move {
            i.story_mark_seen(&id)?;
            i.story_like(&id, true)?;
            i.story_reply(&id, "where is this?").await
        })
        .await
        .unwrap();
    assert_eq!(m.story.as_ref().map(|q| (q.kind.as_str(), q.text.as_deref(), q.available)), Some(("photo", Some("the lake"), true)));
    let liked = ana.wait("the like", |n, _| n == "story_liked").await;
    assert_eq!((liked["story_id"].as_str(), liked["account_id"].as_str()), (Some(s.id.as_str()), Some(bob_acc.account_id.as_str())));
    for c in [&ana, &laptop] {
        c.feed_when("the view and the like", |f| f.mine[0].views == Some(1) && f.mine[0].likes == Some(1)).await;
    }
    let id = s.id.clone();
    let v = ana.core.run(move |i| async move { i.story_viewers(&id).await }).await.unwrap();
    assert_eq!((v.viewers.len(), v.viewers[0].account_id.as_str(), v.viewers[0].liked), (1, bob_acc.account_id.as_str(), true));
    let reply = ana.incoming("where is this?").await;
    assert_eq!(reply["story"], json!({ "story_id": s.id, "kind": "photo", "text": "the lake", "checked": true, "available": true }));
    // It is a message like any other; the like is none.
    let conv = reply["conversation_id"].as_str().unwrap().to_string();
    let c = ana.core.run(move |i| async move { i.get_conversation(&conv) }).await.unwrap();
    assert_eq!(c.last_message.unwrap().text.as_deref(), Some("where is this?"));

    // Taken back on the other device: gone everywhere, photo included.
    let id = s.id.clone();
    laptop.core.run(move |i| async move { i.story_delete(&id) }).await.unwrap();
    bob.feed_when("it is gone", |f| f.authors.is_empty()).await;
    ana.feed_when("it is gone", |f| f.mine.is_empty()).await;
    for c in [&ana, &laptop, &bob] {
        assert_eq!(c.story_files(), 0, "{}", c.name);
    }

    // The end, on both sides.
    ana.post(json!({ "kind": "photo", "photo": { "data_base64": photo() } })).await;
    bob.feed_when("the second photo", |f| f.authors.first().is_some_and(|a| done(&a.stories[0]))).await;
    for (hours, left) in [(23, 1), (2, 0)] {
        for c in [&ana, &bob] {
            c.core.run(move |i| async move { i.insecure_age_stories(hours * HOUR) }).await.unwrap();
            let f = c.feed().await;
            let n: usize = f.mine.len() + f.authors.iter().map(|a| a.stories.len()).sum::<usize>();
            // Bob also had one of his own, Ana one of Bob's.
            assert_eq!(n, 2 * left, "{} after {hours} hours more", c.name);
            assert_eq!(c.story_files(), left);
        }
    }
    // On the server the photos are there for a day at most, and go when that is over.
    // (Other tests of the suite may have left files too.)
    let hers = format!("owner_id = '{}'", ana_acc.account_id);
    let photos = format!("SELECT COUNT(*) FROM attachments WHERE {hers} AND expires_at IS NOT NULL");
    assert_eq!(sql(&photos), "2");
    assert_eq!(sql(&format!("{photos} AND expires_at > {}", now() + 24 * HOUR)), "0");
    sql(&format!("UPDATE attachments SET expires_at = 1 WHERE {hers} AND expires_at IS NOT NULL;"));
    for n in 0.. {
        if sql(&photos) == "0" {
            break;
        }
        assert!(n < 60, "the photos stay on the server");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    // A contact who is away: the server keeps the story for the time it has left, not for as
    // long as a message, and what is over is not delivered.
    bob.core.shutdown().await;
    // Other tests of the suite may have left ordinary envelopes on this server: they stay as
    // they are, and only those about the story expire.
    let lasting = "SELECT COUNT(*) FROM envelopes WHERE expires_at IS NULL";
    let before = sql(lasting);
    let missed = ana.post(json!({ "kind": "text", "text": "missed" })).await;
    let waiting = "SELECT COUNT(expires_at), COALESCE(MAX(expires_at), 0) FROM envelopes";
    let mut v = Vec::new();
    for _ in 0..100 {
        v = sql(waiting).split('\t').map(|x| x.parse::<i64>().unwrap()).collect();
        if v[0] > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(v[0] > 0 && v[1] > now() + 22 * HOUR && v[1] <= now() + 24 * HOUR, "{v:?}");
    assert_eq!(sql(lasting), before);
    // Nothing outside the encryption says when it was made.
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM envelopes WHERE client_timestamp = {}", missed.created_at)), "0");
    sql("UPDATE envelopes SET expires_at = 1 WHERE expires_at IS NOT NULL;");
    for n in 0.. {
        if sql("SELECT COUNT(*) FROM envelopes WHERE expires_at IS NOT NULL") == "0" {
            break;
        }
        assert!(n < 60, "the envelopes stay on the server");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Blocking a contact takes our stories back from them, and from nobody else.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn blocking_takes_stories_back() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let (ana, ana_acc) = Client::register("ana").await;
    let (bob, bob_acc) = Client::register("bob").await;
    let (cara, cara_acc) = Client::register("cara").await;
    befriend(&ana, &bob, &bob_acc).await;
    befriend(&ana, &cara, &cara_acc).await;
    let s = ana.post(json!({ "kind": "text", "text": "for friends" })).await;
    for c in [&bob, &cara] {
        let f = c.feed_when("the story", |f| !f.authors.is_empty()).await;
        assert_eq!((f.authors[0].account_id.as_str(), f.authors[0].stories[0].id.as_str()), (ana_acc.account_id.as_str(), s.id.as_str()));
    }
    let b = bob_acc.account_id.clone();
    ana.core.run(move |i| async move { i.set_blocked(&b, true) }).await.unwrap();
    bob.feed_when("it is gone", |f| f.authors.is_empty()).await;
    assert_eq!((cara.feed().await.authors.len(), ana.feed().await.mine.len()), (1, 1));
    for c in [ana, bob, cara] {
        c.core.shutdown().await;
    }
}
