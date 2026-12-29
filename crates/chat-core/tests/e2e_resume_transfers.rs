//! Attachments that go on after a broken connection (engine/attachment_transfer.rs, the
//! server's api/attachment_uploads.rs), against a real server:
//! - what the server accepts for an upload in pieces: from whom, which bytes, how many, for how
//!   long, and that the whole is what the client meant;
//! - a file sent and received through a connection that is cut in the middle of both.
//!
//! Needs the server, and its database for what depends on time: run with scripts/test-e2e.sh
//! (`--test e2e_resume_transfers`).

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use chat_core::{Core, CoreConfig, EventSink};
use reqwest::{Method, Response};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const KB: usize = 1024;
const MB: usize = 1024 * KB;
const PASSWORD: &str = "correct horse battery";

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);

impl EventSink for Events {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

struct Client {
    core: Core,
    events: Arc<Events>,
    dir: tempfile::TempDir,
}

impl Client {
    fn new() -> Self {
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
        Self { core, events, dir }
    }

    async fn wait(&self, what: &str, pred: impl Fn(&str, &Value) -> bool) -> Value {
        for _ in 0..900 {
            if let Some((_, v)) = self.events.0.lock().unwrap().iter().find(|(n, v)| pred(n, v)) {
                return v.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for {what}");
    }

    /// Registers at `url`; returns (account id, number).
    async fn register(&self, url: &str) -> (String, String) {
        let u = url.to_string();
        let r = self.core.run(move |i| async move { i.register(&u, PASSWORD, "test").await }).await.unwrap();
        self.wait("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
        (r.account.account_id, r.account.number)
    }

    async fn token(&self) -> String {
        self.core.run(|i| async move { Ok(i.session()?.api.token().unwrap().to_string()) }).await.unwrap()
    }

    async fn rpc(&self, method: &str, params: Value) -> Value {
        chat_core::rpc::dispatch(&self.core, method, params).await.unwrap()
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn skip() -> bool {
    let skip = server().is_empty() || std::env::var("CHATAPP_E2E_MYSQL").is_err();
    if skip {
        eprintln!("CHATAPP_E2E_SERVER / CHATAPP_E2E_MYSQL not set, skipping");
    }
    skip
}

fn sql(query: &str) -> String {
    let args = std::env::var("CHATAPP_E2E_MYSQL").expect("CHATAPP_E2E_MYSQL");
    let out = std::process::Command::new("mysql").args(args.split_whitespace()).args(["-N", "-B", "-e", query]).output().expect("run mysql");
    assert!(out.status.success(), "mysql: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn sample(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 13 % 241) as u8).collect()
}

/// Requests of one device, written by hand.
struct Http {
    http: reqwest::Client,
    token: String,
}

impl Http {
    async fn send(&self, method: Method, path: &str, body: Vec<u8>) -> Response {
        self.http.request(method, format!("{}{path}", server())).bearer_auth(&self.token).body(body).send().await.unwrap()
    }

    async fn json(&self, method: Method, path: &str, body: Vec<u8>) -> (u16, Value) {
        let r = self.send(method, path, body).await;
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }

    /// Opens an upload; returns its path.
    async fn open(&self, size: usize) -> String {
        let (status, v) = self.json(Method::POST, "/v1/attachments", json!({"size": size, "kind": "message", "resumable": true}).to_string().into()).await;
        assert_eq!(status, 200, "{v}");
        assert!(v["upload"]["piece_min"].as_i64() == Some(256 * KB as i64) && v["upload"]["expires_at"].is_i64(), "{v}");
        format!("/v1/attachments/{}", v["id"].as_str().unwrap())
    }

    /// (status, error, received)
    async fn piece(&self, path: &str, offset: usize, data: &[u8]) -> (u16, String, i64) {
        let (status, v) = self.json(Method::PUT, &format!("{path}/upload?offset={offset}"), data.to_vec()).await;
        (status, v["error"].as_str().unwrap_or("").to_string(), v["received"].as_i64().unwrap_or(-1))
    }

    async fn complete(&self, path: &str, data: &[u8]) -> (u16, Value) {
        let digest = Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect::<String>();
        self.json(Method::POST, &format!("{path}/upload/complete"), json!({"sha256": digest}).to_string().into()).await
    }
}

fn id_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap()
}

/// Whether the object store has the pieces of an upload (or, once, had: their ids).
fn piece_ids(path: &str) -> Vec<String> {
    sql(&format!("SELECT id FROM attachment_pieces WHERE attachment_id = '{}'", id_of(path))).lines().map(str::to_string).collect()
}

/// The pieces are gone, from the database and from the store.
async fn assert_pieces_removed(path: &str, ids: &[String]) {
    assert!(!ids.is_empty());
    for _ in 0..100 {
        if piece_ids(path).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(piece_ids(path).is_empty());
    if let Ok(dir) = std::env::var("CHATAPP_E2E_MINIO_DIR") {
        for id in ids {
            assert!(!in_store(Path::new(&dir), id), "piece {id} left in the store");
        }
    }
}

fn in_store(dir: &Path, name: &str) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| e.file_name().to_string_lossy() == name || (e.path().is_dir() && !e.file_name().to_string_lossy().starts_with(".minio") && in_store(&e.path(), name)))
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_rules_of_an_upload_in_pieces() {
    if skip() {
        return;
    }
    let (ana, laptop, eve) = (Client::new(), Client::new(), Client::new());
    let (ana_id, number) = ana.register(&server()).await;
    eve.register(&server()).await;
    laptop.core.run(move |i| async move { i.login(&server(), &number, PASSWORD, "laptop", None).await }).await.unwrap();
    let http = |token| Http { http: reqwest::Client::new(), token };
    let (a, other_device, e) = (http(ana.token().await), http(laptop.token().await), http(eve.token().await));
    let data = sample(2 * MB + 100);

    // Only the device that opened it; nobody without an account.
    let up = a.open(data.len()).await;
    for x in [&other_device, &e] {
        assert_eq!(x.json(Method::GET, &format!("{up}/upload"), vec![]).await.0, 403);
        assert_eq!(x.piece(&up, 0, &data[..MB]).await.0, 403);
        assert_eq!(x.complete(&up, &data).await.0, 403);
        assert_eq!(x.json(Method::DELETE, &format!("{up}/upload"), vec![]).await.0, 403);
    }
    // (Without reading the body: a small one, so that the answer is not lost.)
    assert_eq!(http("nobody".into()).piece(&up, 0, &data[..KB]).await.0, 401);
    assert_eq!(a.piece("/v1/attachments/00000000000000000000000000000000", 0, &data[..MB]).await.0, 404);

    // Bytes only where the upload is: no gap, no overlap, nothing twice.
    assert_eq!(a.piece(&up, MB, &data[MB..2 * MB]).await, (409, "offset_mismatch".into(), 0));
    assert_eq!(a.piece(&up, 0, &data[..MB]).await, (200, "".into(), MB as i64));
    assert_eq!(a.piece(&up, 0, &vec![9; MB]).await, (409, "offset_mismatch".into(), MB as i64));
    assert_eq!(a.piece(&up, MB - 1, &vec![9; MB]).await, (409, "offset_mismatch".into(), MB as i64));
    assert_eq!(a.piece(&up, MB, &data[MB..MB + 1000]).await.0, 400, "too small");
    // Not past the size announced, nor complete before it is all there, nor sent whole.
    assert_eq!(a.piece(&up, MB, &vec![9; MB + 101]).await.0, 413);
    assert_eq!(a.complete(&up, &data).await.0, 409);
    // (Refused before the body is read: the answer may be lost with the connection, which the
    // server then closes. On a client of its own, so that no later request goes out on it.)
    let whole = reqwest::Client::new().put(format!("{}{up}", server())).bearer_auth(&a.token).body(data.clone()).send().await;
    assert!(whole.is_err() || whole.is_ok_and(|r| r.status() == 409));
    assert_eq!(a.send(Method::GET, &up, vec![]).await.status(), 404, "not served before it is complete");
    // The same piece twice at once: it counts once.
    let (x, y) = tokio::join!(a.piece(&up, MB, &data[MB..2 * MB]), a.piece(&up, MB, &data[MB..2 * MB]));
    let mut codes = [x.0, y.0];
    codes.sort();
    assert_eq!(codes, [200, 409]);
    let (_, s) = a.json(Method::GET, &format!("{up}/upload"), vec![]).await;
    assert_eq!((&s["received"], &s["size"], &s["complete"]), (&json!(2 * MB), &json!(data.len()), &json!(false)));
    assert_eq!(a.piece(&up, 2 * MB, &data[2 * MB..]).await.2, data.len() as i64);

    let pieces = piece_ids(&up);
    assert_eq!(a.complete(&up, &data).await.0, 204);
    assert_eq!(a.complete(&up, &data).await.0, 204, "the answer may have been lost");
    assert_eq!(a.piece(&up, data.len(), b"x").await.0, 409);
    assert_pieces_removed(&up, &pieces).await;
    assert!(a.send(Method::GET, &up, vec![]).await.bytes().await.unwrap() == data);

    // Downloads: a part, checked against the object it is of.
    let get = |range: &str, if_range: Option<String>| {
        let mut r = a.http.get(format!("{}{up}", server())).bearer_auth(&a.token).header("Range", range);
        if let Some(v) = if_range {
            r = r.header("If-Range", v);
        }
        r.send()
    };
    let r = get("bytes=2000000-", None).await.unwrap();
    let etag = r.headers()["etag"].to_str().unwrap().to_string();
    assert_eq!(r.status(), 206);
    assert_eq!(r.headers()["content-range"].to_str().unwrap(), format!("bytes 2000000-{}/{}", data.len() - 1, data.len()));
    assert!(r.bytes().await.unwrap() == data[2_000_000..]);
    assert_eq!(get("bytes=2000000-", Some(etag)).await.unwrap().status(), 206);
    assert_eq!(get("bytes=2000000-", Some("\"other\"".into())).await.unwrap().status(), 200);
    assert_eq!(get("bytes=9000000-", None).await.unwrap().status(), 416);

    // Not the bytes that were meant: refused, and over.
    let up = a.open(MB).await;
    a.piece(&up, 0, &data[..MB]).await;
    let pieces = piece_ids(&up);
    let (status, v) = a.complete(&up, b"something else").await;
    assert_eq!((status, v["error"].as_str()), (400, Some("digest_mismatch")));
    assert_eq!(a.complete(&up, &data[..MB]).await.0, 410);
    assert_eq!(a.send(Method::GET, &up, vec![]).await.status(), 404);
    assert_pieces_removed(&up, &pieces).await;

    // Given up: the pieces go, what it took of the daily quota stays taken.
    let taken = || sql(&format!("SELECT SUM(size) FROM attachments WHERE owner_id = '{ana_id}'"));
    let up = a.open(3 * MB).await;
    a.piece(&up, 0, &data[..MB]).await;
    let (pieces, before) = (piece_ids(&up), taken());
    assert_eq!(a.json(Method::DELETE, &format!("{up}/upload"), vec![]).await.0, 204);
    assert_eq!(a.piece(&up, MB, &data[..MB]).await.0, 410);
    assert_pieces_removed(&up, &pieces).await;
    assert_eq!(taken(), before);

    // It ends by itself, whatever is still sent, and is removed with its pieces.
    let up = a.open(3 * MB).await;
    a.piece(&up, 0, &data[..MB]).await;
    let pieces = piece_ids(&up);
    let older = |hours: i64| sql(&format!("UPDATE attachments SET created_at = created_at - {} WHERE id = '{}'", hours * 3_600_000, id_of(&up)));
    older(23);
    assert_eq!(a.json(Method::GET, &format!("{up}/upload"), vec![]).await.0, 410);
    assert_eq!(a.piece(&up, MB, &data[..MB]).await.0, 410);
    assert_eq!(a.complete(&up, &data).await.0, 410);
    older(2);
    assert_pieces_removed(&up, &pieces).await;
    assert_eq!(a.json(Method::GET, &format!("{up}/upload"), vec![]).await.0, 404);

    // The size cap is the same as ever.
    let (status, _) = a.json(Method::POST, "/v1/attachments", json!({"size": 101 * MB, "kind": "message", "resumable": true}).to_string().into()).await;
    assert_eq!(status, 413);
    // An app that knows nothing of pieces.
    let (_, v) = a.json(Method::POST, "/v1/attachments", json!({"size": 1000, "kind": "message"}).to_string().into()).await;
    assert_eq!(v.as_object().unwrap().len(), 1, "{v}");
    let whole = format!("/v1/attachments/{}", v["id"].as_str().unwrap());
    assert_eq!(a.piece(&whole, 0, &data[..1000]).await.0, 409);
    assert_eq!(a.send(Method::PUT, &whole, data[..1000].to_vec()).await.status(), 204);
    assert!(a.send(Method::GET, &whole, vec![]).await.bytes().await.unwrap() == data[..1000]);

    // The account goes, and so do the pieces of what it did not finish.
    let up = e.open(3 * MB).await;
    e.piece(&up, 0, &data[..MB]).await;
    let pieces = piece_ids(&up);
    eve.rpc("delete_account", json!({"password": PASSWORD})).await;
    assert_pieces_removed(&up, &pieces).await;
}

/// The way to the server: cut when the bytes left in one direction are used up, and closed for a
/// while after that.
struct Line {
    url: String,
    up: AtomicI64,
    down: AtomicI64,
    closed: AtomicBool,
    cuts: AtomicI64,
    /// Bytes that went through, either way.
    passed: AtomicI64,
}

impl Line {
    async fn open() -> Arc<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let line = Arc::new(Line {
            url: format!("http://{}", listener.local_addr().unwrap()),
            up: AtomicI64::new(i64::MAX),
            down: AtomicI64::new(i64::MAX),
            closed: AtomicBool::new(false),
            cuts: AtomicI64::new(0),
            passed: AtomicI64::new(0),
        });
        let l = line.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                if l.closed.load(Ordering::SeqCst) {
                    continue;
                }
                let l = l.clone();
                tokio::spawn(async move {
                    let server = tokio::net::TcpStream::connect(server().strip_prefix("http://").unwrap().to_string()).await.unwrap();
                    let ((cr, cw), (sr, sw)) = (client.into_split(), server.into_split());
                    let ended = async {
                        while !l.closed.load(Ordering::SeqCst) {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    };
                    tokio::select! {
                        _ = l.pass(cr, sw, &l.up) => {}
                        _ = l.pass(sr, cw, &l.down) => {}
                        _ = ended => {}
                    }
                });
            }
        });
        line
    }

    async fn pass(&self, mut from: impl AsyncReadExt + Unpin, mut to: impl AsyncWriteExt + Unpin, left: &AtomicI64) {
        let mut buf = vec![0u8; 16 * KB];
        while let Ok(n @ 1..) = from.read(&mut buf).await {
            if left.fetch_sub(n as i64, Ordering::SeqCst) < n as i64 {
                left.store(i64::MAX, Ordering::SeqCst);
                self.cuts.fetch_add(1, Ordering::SeqCst);
                self.closed.store(true, Ordering::SeqCst);
                return;
            }
            self.passed.fetch_add(n as i64, Ordering::SeqCst);
            if to.write_all(&buf[..n]).await.is_err() {
                return;
            }
        }
    }

    /// Waits for the cut, keeps the line closed a little, and opens it again.
    async fn cut_and_mended(&self) {
        let before = self.cuts.load(Ordering::SeqCst);
        for _ in 0..600 {
            if self.closed.load(Ordering::SeqCst) || self.cuts.load(Ordering::SeqCst) > before {
                tokio::time::sleep(Duration::from_secs(3)).await;
                self.closed.store(false, Ordering::SeqCst);
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the line was never used up");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_arrives_over_a_line_that_breaks() {
    if skip() {
        return;
    }
    let _ = env_logger::builder().try_init();
    let (ana_line, bob_line) = (Line::open().await, Line::open().await);
    let (ana, bob) = (Client::new(), Client::new());
    ana.register(&ana_line.url).await;
    let (bob_id, bob_number) = bob.register(&bob_line.url).await;
    ana.core.run(move |i| async move { i.add_contact_by_number(&bob_number, Some("Bob".into())).await }).await.unwrap();
    let conv = ana.core.run(move |i| async move { i.open_direct_conversation(&bob_id).await }).await.unwrap().id;
    // What the server can do is asked just after the connection is there.
    for _ in 0..100 {
        let known = ana.core.run(|i| async move { i.db.borrow().kv_get_json::<bool>("attachment_resumable") }).await.unwrap();
        if known == Some(true) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let plain = sample(20 * MB);
    let file = ana.dir.path().join("report.pdf");
    std::fs::write(&file, &plain).unwrap();
    ana_line.up.store(9 * MB as i64, Ordering::SeqCst);
    ana_line.passed.store(0, Ordering::SeqCst);
    let sent = ana
        .rpc("send_message", json!({"conversation_id": conv, "text": "the report", "attachments": [{"path": file, "file_name": "report.pdf", "mime": "application/pdf", "kind": "file"}]}))
        .await;
    let id = sent["id"].as_str().unwrap().to_string();
    ana_line.cut_and_mended().await;
    let is = |id: &str, v: &Value| v["message"]["id"] == id;
    let got = bob.wait("the message", |n, v| n == "message" && is(&id, v)).await["message"].clone();
    let through = ana_line.passed.load(Ordering::SeqCst) as usize;
    assert!(through < plain.len() + 7 * MB, "sent from the beginning again: {through} bytes for one of {}", plain.len());
    assert_eq!(sql("SELECT COUNT(*) FROM attachments WHERE size > 20000000 AND kind = 'message'"), "1", "one upload");
    assert_eq!(ana_line.cuts.load(Ordering::SeqCst), 1);
    let errors: Vec<Value> = ana.events.0.lock().unwrap().iter().filter(|(n, v)| n == "message_send_error" && v["final"] == true).map(|(_, v)| v.clone()).collect();
    assert!(errors.is_empty(), "{errors:?}");

    // Bob's line breaks on the way down; the download goes on by itself.
    let att = got["attachments"][0]["id"].as_str().unwrap().to_string();
    bob_line.down.store(12 * MB as i64, Ordering::SeqCst);
    bob_line.passed.store(0, Ordering::SeqCst);
    let (mid, aid) = (id.clone(), att.clone());
    let download = bob.core.run(move |i| async move { i.download_attachment(&mid, &aid).await });
    let (_, _) = tokio::join!(download, bob_line.cut_and_mended());
    let done = bob
        .wait("the file", |n, v| n == "message" && is(&id, v) && v["message"]["attachments"][0]["download_state"] == "done")
        .await["message"]
        .clone();
    let through = bob_line.passed.load(Ordering::SeqCst) as usize;
    assert!(through < plain.len() + 5 * MB, "received from the beginning again: {through} bytes");
    let path = done["attachments"][0]["local_path"].as_str().unwrap().to_string();
    let content = bob.core.run(move |i| async move { i.read_media_base64(&path).await }).await.unwrap();
    assert!(base64::engine::general_purpose::STANDARD.decode(content).unwrap() == plain);
    let shown: Vec<f64> = bob
        .events
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, v)| n == "message" && is(&id, v))
        .filter_map(|(_, v)| v["message"]["attachments"][0]["progress"].as_f64())
        .collect();
    assert!(shown.len() > 5 && shown.windows(2).all(|w| w[0] <= w[1]) && shown.iter().all(|p| *p <= 1.0), "{shown:?}");
    let left: Vec<_> = std::fs::read_dir(bob.dir.path().join("media")).unwrap().flatten().map(|e| e.file_name()).filter(|n| n.to_string_lossy().ends_with(".part")).collect();
    assert!(left.is_empty(), "{left:?}");

    // With a server that does not offer it: whole, in one request encrypted while it is sent.
    ana.core.run(|i| async move { i.db.borrow().kv_set_json("attachment_resumable", &false) }).await.unwrap();
    let plain = &plain[..5 * MB + 3];
    std::fs::write(&file, plain).unwrap();
    let sent = ana
        .rpc("send_message", json!({"conversation_id": conv, "attachments": [{"path": file, "file_name": "report.pdf", "mime": "application/pdf", "kind": "file"}]}))
        .await;
    let id = sent["id"].as_str().unwrap().to_string();
    let got = bob.wait("the second message", |n, v| n == "message" && is(&id, v)).await["message"].clone();
    let att = got["attachments"][0]["id"].clone();
    assert_eq!(sql("SELECT COUNT(*) FROM attachments WHERE size BETWEEN 5000000 AND 6000000 AND upload_device IS NULL AND state = 2"), "1");
    bob.rpc("download_attachment", json!({"message_id": id, "attachment_id": att})).await;
    let done = bob.core.run(move |i| async move { i.get_message(&id) }).await.unwrap();
    let path = done.attachments[0].local_path.clone().unwrap();
    let content = bob.core.run(move |i| async move { i.read_media_base64(&path).await }).await.unwrap();
    assert!(base64::engine::general_purpose::STANDARD.decode(content).unwrap() == plain);
}
