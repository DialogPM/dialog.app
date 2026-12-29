//! Public stories (engine/public_stories.rs) between real clients and the admin API: who may post
//! one, who sees it, the count of views, answering, taking back, and what a server that changes
//! them achieves.
//!
//! `scripts/test-e2e.sh --test e2e_public_stories`
#![cfg(feature = "insecure-test-hooks")]

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use chat_core::model::*;
use chat_core::{Core, CoreConfig, EventSink};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};

const PASSWORD: &str = "public stories password long enough";
const DAY: i64 = 24 * 3600 * 1000;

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
    _dir: tempfile::TempDir,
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
        Self { name, core, events, _dir: dir }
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

    /// The photo of a story, read from this client's folder.
    async fn photo_of(&self, s: &Story) -> Vec<u8> {
        let p = s.photo.as_ref().unwrap().local_path.clone().unwrap();
        assert!(image::load_from_memory(&std::fs::read(&p).unwrap()).is_err(), "encrypted on the disk");
        self.core.run(move |i| async move { i.read_media_file(std::path::Path::new(&p)).await }).await.unwrap()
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

fn photo() -> String {
    let img = image::RgbImage::from_fn(320, 240, |x, y| image::Rgb([(x / 2) as u8, y as u8, 77]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(out.into_inner())
}

/// A request to the admin API, signed like the admin app signs it (docs/ADMIN-API.md).
async fn admin(method: &str, path: &str) -> Value {
    use sha2::Digest;
    let key = SigningKey::from_bytes(&std::array::from_fn(|i| i as u8));
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis().to_string();
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let message = format!("dialog-admin-v1\n{method}\n{path}\n{ts}\n{nonce}\n{}", hex::encode(sha2::Sha256::digest(b"")));
    let r = reqwest::Client::new()
        .request(reqwest::Method::from_bytes(method.as_bytes()).unwrap(), format!("{}{path}", server()))
        .header("X-Admin-Key", b64(&key.verifying_key().to_bytes()))
        .header("X-Admin-Timestamp", &ts)
        .header("X-Admin-Nonce", &nonce)
        .header("X-Admin-Signature", b64(&key.sign(message.as_bytes()).to_bytes()))
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    let text = r.text().await.unwrap();
    assert!((200..300).contains(&status), "admin {method} {path}: {status} {text}");
    serde_json::from_str(&text).unwrap_or_default()
}

/// The public stories in someone's feed.
fn public(f: &StoryFeed) -> Vec<Story> {
    f.authors.iter().flat_map(|a| a.stories.clone()).filter(|s| s.public).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stories_for_everyone() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let (ana, ana_acc) = Client::register("ana").await;
    let (bob, bob_acc) = Client::register("bob").await;
    let ana_id = ana_acc.account_id.clone();
    ana.core.run(|i| async move { i.set_profile(serde_json::from_value(json!({ "name": "Ana of the news", "avatar_data_base64": photo() })).unwrap()).await }).await.unwrap();

    // Not marked: the engine does not offer it, and the server refuses it from any app.
    let f = ana.feed().await;
    assert!(!f.can_post_public && f.public_durations.is_empty());
    let req: StoryPostRequest = serde_json::from_value(json!({ "kind": "text", "text": "x", "audience": "everyone" })).unwrap();
    let e = ana.core.run(move |i| async move { i.story_post(req).await }).await.unwrap_err();
    assert_eq!(e.code, chat_core::error::ErrorCode::Forbidden);
    ana.core.run(|i| async move { i.insecure_allow_public_stories() }).await.unwrap();
    let s = ana.post(json!({ "kind": "text", "text": "pushy", "audience": "everyone" })).await;
    ana.feed_when("the refusal", |f| f.mine.iter().any(|m| m.id == s.id && m.state.as_deref() == Some("failed"))).await;
    let id = s.id.clone();
    ana.core.run(move |i| async move { i.story_delete(&id) }).await.unwrap();
    assert_eq!(sql("SELECT COUNT(*) FROM public_stories"), "0");

    // Marked: its running app learns so.
    admin("POST", &format!("/v1/admin/accounts/{ana_id}/public-stories/allow")).await;
    let f = ana.feed_when("the right to post", |f| f.can_post_public && f.public_durations.len() == 4).await;
    assert_eq!(f.public_durations, [86_400, 172_800, 259_200, 604_800]);
    assert_eq!(admin("GET", &format!("/v1/admin/accounts/{ana_id}")).await["public_stories"], true);

    let text = ana.post(json!({ "kind": "text", "text": "good morning, all", "background": "#0b6b52", "link": "https://example.org", "audience": "everyone", "duration_seconds": 172_800 })).await;
    let pic = ana.post(json!({ "kind": "photo", "text": "the lake", "photo": { "data_base64": photo() }, "audience": "everyone", "duration_seconds": 172_800 })).await;
    ana.feed_when("both sent", |f| f.mine.len() == 2 && f.mine.iter().all(|s| s.public && s.state.as_deref() == Some("sent"))).await;

    // Bob has no chat with Ana and never heard of her.
    let f = bob.feed_when("the public stories", |f| public(f).len() == 2 && public(f).iter().all(|s| s.photo.as_ref().is_none_or(|p| p.download_state == "done"))).await;
    let a = &f.authors[0];
    assert_eq!((a.account_id.as_str(), a.name.as_str(), a.public, a.has_new), (ana_id.as_str(), "Ana of the news", true, true));
    assert!(a.avatar_path.is_some());
    let got = &a.stories[0];
    assert_eq!((got.id.as_str(), got.text.as_deref(), got.background.as_deref(), got.link.as_deref()), (text.id.as_str(), Some("good morning, all"), Some("#0b6b52"), Some("https://example.org/")));
    assert_eq!((got.expires_at - got.created_at, got.can_like, got.views), (2 * DAY, false, None));
    let got = &a.stories[1];
    assert_eq!((got.id.as_str(), got.text.as_deref()), (pic.id.as_str(), Some("the lake")));
    let img = image::load_from_memory(&bob.photo_of(got).await).unwrap();
    assert_eq!((img.width(), img.height()), (320, 240));
    // The photo is kept as long as the story.
    assert_eq!(sql("SELECT COUNT(*) FROM public_stories s JOIN attachments a ON a.id = s.attachment_id AND a.expires_at = s.expires_at"), "1");

    // Seen: counted once, however often it is reported.
    let id = pic.id.clone();
    bob.core.run(move |i| async move { i.story_mark_seen(&id)?; i.story_mark_seen(&id) }).await.unwrap();
    let views = |want: i64| {
        let (ana, id) = (&ana, pic.id.clone());
        async move {
            for _ in 0..100 {
                let id = id.clone();
                let v = ana.core.run(move |i| async move { i.story_viewers(&id).await }).await.unwrap();
                assert!(v.count_only && v.viewers.is_empty() && v.likes == 0);
                if v.views == want {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("the views did not become {want}");
        }
    };
    views(1).await;
    let id = pic.id.clone();
    bob.core.run(move |i| async move { i.insecure_view_public_story(&id).await }).await.unwrap();
    views(1).await;
    assert_eq!(ana.feed().await.mine.iter().find(|s| s.id == pic.id).unwrap().views, Some(1));
    assert_eq!(sql(&format!("SELECT COUNT(*) FROM public_story_views WHERE viewer LIKE '%{}%'", bob_acc.account_id)), "0", "nobody is named");
    let id = text.id.clone();
    assert!(bob.core.run(move |i| async move { i.story_like(&id, true) }).await.is_err());

    // Answered: an ordinary first message to someone never met.
    let id = text.id.clone();
    bob.core.run(move |i| async move { i.story_reply(&id, "good morning to you").await }).await.unwrap();
    let m = ana.wait("the reply", |n, v| n == "message" && v["message"]["text"] == "good morning to you").await["message"].clone();
    assert_eq!((&m["story"]["story_id"], &m["story"]["text"], &m["story"]["checked"]), (&json!(text.id), &json!("good morning, all"), &json!(true)));

    // Taken back: it goes from Bob's app too, and the photo is not served any more. What is left of
    // it on the server counts in the day's uploads.
    let id = pic.id.clone();
    ana.core.run(move |i| async move { i.story_delete(&id) }).await.unwrap();
    bob.feed_when("the deletion", |f| public(f).len() == 1).await;
    assert_eq!(sql("SELECT COUNT(*), SUM(state = 2) FROM attachments WHERE kind = 'message' AND expires_at IS NOT NULL"), "1\t0");

    // The server changes what Ana said, or says something as Ana: nobody new believes it.
    let honest = ana.post(json!({ "kind": "text", "text": "really me", "audience": "everyone" })).await;
    let other = ana.post(json!({ "kind": "text", "text": "send me money? never", "audience": "everyone" })).await;
    bob.feed_when("two more", |f| public(f).len() == 3).await;
    sql(&format!("UPDATE public_stories SET body = REPLACE(body, 'good morning', 'send money') WHERE id = '{}'", text.id));
    sql(&format!("UPDATE public_stories a JOIN public_stories b ON b.id = '{}' SET a.signature = b.signature WHERE a.id = '{}'", honest.id, other.id));
    let (cara, _) = Client::register("cara").await;
    let f = cara.feed_when("the honest one", |f| !public(f).is_empty()).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(public(&f).iter().map(|s| s.id.clone()).collect::<Vec<_>>(), [honest.id.clone()]);
    assert_eq!(public(&cara.feed().await).len(), 1);

    // An ordinary story is told to the server as a number only.
    bob.post(json!({ "kind": "text", "text": "for my contacts" })).await;
    for _ in 0..100 {
        if sql(&format!("SELECT COUNT(*) FROM story_posts WHERE account_id = '{}'", bob_acc.account_id)) == "1" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(sql(&format!("SELECT CONCAT(kind, is_public) FROM story_posts WHERE account_id = '{}'", bob_acc.account_id)), "text0");
    assert_eq!(sql("SELECT COUNT(*) FROM story_posts WHERE MOD(created_at, 86400000) <> 0"), "0", "the day only");
    let authors = admin("GET", "/v1/admin/stories/authors").await;
    let row = |id: &str| authors["items"].as_array().unwrap().iter().find(|a| a["account_id"] == id).unwrap().clone();
    assert_eq!((&row(&ana_id)["stories"], &row(&ana_id)["public"]), (&json!(4), &json!(4)));
    assert_eq!((&row(&bob_acc.account_id)["stories"], &row(&bob_acc.account_id)["public"]), (&json!(1), &json!(0)));

    // The operator deletes one, then takes the right away: the rest is shown no more.
    admin("POST", &format!("/v1/admin/stories/{}/delete", honest.id)).await;
    cara.feed_when("the operator's deletion", |f| public(f).is_empty()).await;
    ana.feed_when("the same here", |f| f.mine.iter().all(|s| s.id != honest.id)).await;
    admin("POST", &format!("/v1/admin/accounts/{ana_id}/public-stories/disallow")).await;
    bob.feed_when("no more public stories", |f| public(f).is_empty()).await;
    ana.feed_when("no right any more", |f| !f.can_post_public).await;
    sql("DELETE FROM public_stories");
    for c in [ana, bob, cara] {
        c.core.shutdown().await;
    }
}
