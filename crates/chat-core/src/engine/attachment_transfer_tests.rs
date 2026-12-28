//! Interrupted transfers against a small HTTP server on 127.0.0.1 that breaks off where a test
//! says. The rules of the real server are in tests/e2e_resume_transfers.rs.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::engine::backup::test_support::{add_chat, core, message, sign_in, uuid, Events};
use crate::engine::net::ConnState;
use crate::engine::Core;
use crate::model::{AccountInfo, StoredAttachment};

const PEER: &str = "11111111-1111-4111-8111-111111111111";

/// What the server does with the next request, instead of answering it.
#[derive(Clone, PartialEq)]
enum Fault {
    /// Sends this much of the body, then closes.
    CutAt(usize),
    /// Does what is asked, then closes without an answer.
    NoAnswer,
    /// Closes before it does anything.
    Refuse,
    /// Forgets the upload first.
    Forget,
    /// This object is served from now on, under another ETag.
    Swap(Vec<u8>),
    None,
}

#[derive(Default)]
struct State {
    /// An older server: no ranges, no uploads in pieces.
    old: bool,
    etag: u32,
    object: Vec<u8>,
    /// Uploads in pieces, by id: declared size and bytes held.
    uploads: HashMap<String, (usize, Vec<u8>)>,
    /// Finished uploads.
    stored: HashMap<String, Vec<u8>>,
    cancelled: Vec<String>,
    faults: VecDeque<Fault>,
    /// "METHOD path range"
    log: Vec<String>,
    next_id: u32,
}

type Shared = Arc<Mutex<State>>;

/// (status, headers, body) for a request.
fn answer(s: &mut State, method: &str, path: &str, range: Option<usize>, body: &[u8]) -> (u16, String, Vec<u8>) {
    let json = |status, v: Value| (status, String::new(), v.to_string().into_bytes());
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let parts: Vec<&str> = path.trim_start_matches("/v1/attachments").trim_matches('/').split('/').collect();
    let id = parts[0].to_string();
    match (method, parts.len()) {
        ("POST", 1) => {
            let req: Value = serde_json::from_slice(body).unwrap();
            s.next_id += 1;
            let id = format!("up{}", s.next_id);
            if req["resumable"] == true && !s.old {
                s.uploads.insert(id.clone(), (req["size"].as_u64().unwrap() as usize, vec![]));
                return json(200, json!({ "id": id, "upload": {} }));
            }
            json(200, json!({ "id": id }))
        }
        ("PUT", 1) => {
            s.stored.insert(id, body.to_vec());
            (204, String::new(), vec![])
        }
        ("GET", 1) => {
            let etag = format!("ETag: \"{}\"\r\n", s.etag);
            match range.filter(|_| !s.old) {
                Some(from) if from >= s.object.len() => (416, String::new(), vec![]),
                Some(from) => {
                    let size = s.object.len();
                    (206, format!("{etag}Content-Range: bytes {from}-{}/{size}\r\n", size - 1), s.object[from..].to_vec())
                }
                None => (200, etag, s.object.clone()),
            }
        }
        (_, _) if !s.uploads.contains_key(&id) => json(404, json!({ "error": "not_found" })),
        ("GET", 2) => {
            let received = s.uploads[&id].1.len();
            json(200, json!({ "received": received, "complete": s.stored.contains_key(&id), "piece_min": 262144, "piece_max": 4194304 }))
        }
        ("PUT", 2) => {
            let offset: usize = query.strip_prefix("offset=").unwrap().parse().unwrap();
            let (size, held) = s.uploads.get_mut(&id).unwrap();
            if offset != held.len() {
                return json(409, json!({ "error": "offset_mismatch", "received": held.len() }));
            }
            assert!(held.len() + body.len() <= *size);
            assert!(body.len() >= 262144 || held.len() + body.len() == *size, "a piece too small");
            held.extend_from_slice(body);
            json(200, json!({ "received": held.len() }))
        }
        ("DELETE", 2) => {
            s.uploads.remove(&id);
            s.cancelled.push(id);
            (204, String::new(), vec![])
        }
        ("POST", 3) => {
            let req: Value = serde_json::from_slice(body).unwrap();
            let (size, held) = &s.uploads[&id];
            assert_eq!(held.len(), *size);
            if req["sha256"] != hex::encode(crypto::sha256(held)) {
                s.uploads.remove(&id);
                return json(400, json!({ "error": "digest_mismatch" }));
            }
            s.stored.insert(id.clone(), held.clone());
            (204, String::new(), vec![])
        }
        _ => json(404, json!({ "error": "not_found" })),
    }
}

async fn serve(state: Shared) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let state = state.clone();
            tokio::spawn(async move {
                let mut data = Vec::new();
                let head = loop {
                    if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    if sock.read_buf(&mut data).await.unwrap_or(0) == 0 {
                        return;
                    }
                };
                let text = String::from_utf8_lossy(&data[..head]).to_string();
                let header = |name: &str| {
                    text.lines().filter_map(|l| l.split_once(':')).find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string())
                };
                assert!(header("transfer-encoding").is_none(), "the server wants a length");
                let len: usize = header("content-length").map_or(0, |v| v.parse().unwrap());
                while data.len() < head + len {
                    if sock.read_buf(&mut data).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let mut first = text.lines().next().unwrap().split(' ');
                let (method, path) = (first.next().unwrap(), first.next().unwrap());
                let range = header("range").map(|r| r.strip_prefix("bytes=").unwrap().strip_suffix('-').unwrap().parse().unwrap());
                let (fault, (status, headers, body)) = {
                    let mut s = state.lock().unwrap();
                    s.log.push(format!("{method} {path} {}", range.map_or("-".into(), |r: usize| r.to_string())));
                    let fault = s.faults.pop_front().unwrap_or(Fault::None);
                    match &fault {
                        Fault::Refuse => return,
                        Fault::Forget => s.uploads.clear(),
                        Fault::Swap(object) => {
                            s.object = object.clone();
                            s.etag += 1;
                        }
                        _ => {}
                    }
                    let a = answer(&mut s, method, path, range, &data[head..head + len]);
                    (fault, a)
                };
                if fault == Fault::NoAnswer {
                    return;
                }
                let length = if status == 204 { String::new() } else { format!("Content-Length: {}\r\n", body.len()) };
                let answer = format!("HTTP/1.1 {status} X\r\n{headers}{length}Connection: close\r\n\r\n");
                let _ = sock.write_all(answer.as_bytes()).await;
                let send = if let Fault::CutAt(n) = fault { &body[..n] } else { &body[..] };
                let _ = sock.write_all(send).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    url
}

/// A signed-in core with a chat "a", talking to the server above.
async fn client(dir: &Path, state: &Shared) -> (Core, Arc<Events>) {
    let url = serve(state.clone()).await;
    let (core, events) = core(dir);
    core.run(move |i| async move {
        sign_in(&i)?;
        connect(&i, &url)?;
        add_chat(&i, PEER, "a")
    })
    .await
    .unwrap();
    (core, events)
}

fn connect(i: &Inner, url: &str) -> Result<()> {
    let account: AccountInfo = i.db.borrow().kv_get_json("account")?.unwrap();
    i.db.borrow().kv_set_json("account", &AccountInfo { server_url: url.into(), ..account })?;
    i.db.borrow().kv_set_json("attachment_resumable", &true)?;
    i.conn_state.set(ConnState::Online);
    i.load_session()
}

fn sample(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 17 % 249) as u8).collect()
}

/// A received file of `plain`, encrypted as a sender would, waiting to be downloaded.
fn receive(i: &Inner, n: u32, plain: &[u8]) -> Result<(String, String, Vec<u8>)> {
    let enc = crypto::encrypt_attachment_padded(plain, 100 << 20);
    let id = uuid(n);
    let a = StoredAttachment {
        id: format!("{id}-0"),
        mime: "application/pdf".into(),
        file_name: "report.pdf".into(),
        size: plain.len() as i64,
        kind: "file".into(),
        download_state: "pending".into(),
        cdn_id: Some("abc123".into()),
        key: Some(b64(enc.key)),
        digest: Some(b64(enc.digest)),
        ..Default::default()
    };
    let att = a.id.clone();
    i.insert_message(message(&id, "a", PEER, "", vec![a]))?;
    Ok((id, att, enc.ciphertext))
}

async fn assert_downloaded(i: &Inner, id: &str, plain: &[u8]) {
    let a = i.message_row(id).unwrap().unwrap().attachments[0].clone();
    assert_eq!(a.download_state, "done");
    let path = a.local_path.unwrap();
    assert!(i.read_media_file(Path::new(&path)).await.unwrap() == plain, "the content");
    // Nothing else is left: neither the ciphertext nor a file half written.
    let names: Vec<PathBuf> = std::fs::read_dir(i.media_dir()).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(names, vec![PathBuf::from(path)]);
}

/// The progress shown for a message: never back, never above 1.
fn assert_progress(events: &Events) -> Vec<f64> {
    let shown: Vec<f64> = events.named("message").iter().filter_map(|v| v["message"]["attachments"][0]["progress"].as_f64()).collect();
    assert!(shown.windows(2).all(|w| w[0] <= w[1]) && shown.iter().all(|p| (0.0..=1.0).contains(p)), "{shown:?}");
    shown
}

fn gets(state: &Shared) -> Vec<String> {
    state.lock().unwrap().log.iter().map(|l| l.rsplit(' ').next().unwrap().to_string()).collect()
}

#[tokio::test]
async fn a_download_goes_on_where_it_broke_off() {
    let (dir, state) = (tempfile::tempdir().unwrap(), Shared::default());
    let (core, events) = client(dir.path(), &state).await;
    let s = state.clone();
    core.run(move |i| async move {
        let plain = sample(3_000_000);
        let (id, att, sealed) = receive(&i, 1, &plain)?;
        {
            let mut s = s.lock().unwrap();
            s.object = sealed;
            s.faults = [Fault::CutAt(1_000_000), Fault::Refuse, Fault::CutAt(700_000)].into();
        }
        i.download_attachment(&id, &att).await?;
        assert_eq!(gets(&s), ["-", "1000000", "1000000", "1700000"]);
        assert_downloaded(&i, &id, &plain).await;
        Ok(())
    })
    .await
    .unwrap();
    assert!(assert_progress(&events).len() > 5);
}

#[tokio::test]
async fn a_download_goes_on_after_the_app_was_closed() {
    let (dir, state) = (tempfile::tempdir().unwrap(), Shared::default());
    let (core, events) = client(dir.path(), &state).await;
    let s = state.clone();
    core.run(move |i| async move {
        let plain = sample(3_000_000);
        let (id, att, sealed) = receive(&i, 1, &plain)?;
        {
            let mut s = s.lock().unwrap();
            s.object = sealed.clone();
            s.faults = [Fault::CutAt(2_000_000)].into();
            s.faults.extend(std::iter::repeat_n(Fault::Refuse, MAX_IDLE_TRIES as usize));
        }
        // Stopped in the middle, as when the app is closed: the row still says "downloading".
        let _ = tokio::time::timeout(Duration::from_millis(1500), i.download_attachment(&id, &att)).await;
        assert_eq!(i.message_row(&id)?.unwrap().attachments[0].download_state, "downloading");
        assert!(i.download_progress(&att).is_none(), "not running any more");
        let partial = i.partial_path(&att);
        let kept = std::fs::read(&partial)?;
        assert!(kept[PARTIAL_HEADER as usize..] == sealed[..2_000_000], "only what the server sent");
        assert!(!kept.windows(6).any(|w| w == b"abc123"), "not whose it is");

        // The checks leave it alone while it can be used, and no longer than that.
        let old = |days: u64| std::fs::File::options().write(true).open(&partial).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(days * 86_400));
        old(6)?;
        assert_eq!((i.run_media_check().await?.removed, i.sweep_orphan_media()?), (0, 0));
        old(8)?;
        assert!(i.referenced_partials()?.is_empty());
        old(0)?;

        // The next start, and the connection is back.
        s.lock().unwrap().faults.clear();
        s.lock().unwrap().log.clear();
        i.reset_stuck_downloads()?;
        assert_eq!(i.message_row(&id)?.unwrap().attachments[0].download_state, "pending");
        i.resume_downloads();
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if !i.transfers.resuming.get() {
                break;
            }
        }
        assert_eq!(gets(&s), ["2000000"]);
        assert_downloaded(&i, &id, &plain).await;
        Ok(())
    })
    .await
    .unwrap();
    assert_progress(&events);
}

#[tokio::test]
async fn an_object_that_changed_is_downloaded_from_the_beginning() {
    let (dir, state) = (tempfile::tempdir().unwrap(), Shared::default());
    let (core, _) = client(dir.path(), &state).await;
    let s = state.clone();
    core.run(move |i| async move {
        let plain = sample(3_000_000);
        // Another ETag; another size; shorter than what was received; the same in everything
        // but its bytes, which only the digest tells.
        for (n, how) in ["etag", "size", "shorter", "bytes"].into_iter().enumerate() {
            let (id, att, sealed) = receive(&i, 1 + n as u32, &plain)?;
            let mut wrong = vec![7u8; sealed.len()];
            match how {
                "size" => wrong.push(1),
                "shorter" => wrong.truncate(2_500_000),
                _ => {}
            }
            {
                let mut s = s.lock().unwrap();
                s.log.clear();
                s.object = wrong;
                s.faults = [Fault::CutAt(2_600_000.min(s.object.len() - 1)), if how == "bytes" { Fault::None } else { Fault::Swap(sealed.clone()) }].into();
                if how == "bytes" {
                    s.faults.push_back(Fault::Swap(sealed.clone()));
                }
            }
            i.download_attachment(&id, &att).await?;
            let asked = gets(&s);
            assert_eq!((asked[0].as_str(), asked[1] != "-", asked.last().unwrap().as_str()), ("-", true, "-"), "{how}: {asked:?}");
            let a = i.message_row(&id)?.unwrap().attachments[0].clone();
            assert!(i.read_media_file(Path::new(&a.local_path.unwrap())).await? == plain, "{how}");
            assert!(!i.partial_path(&att).exists(), "{how}");
        }

        // Never right: refused, and nothing of it is kept or shown.
        let (id, att, sealed) = receive(&i, 9, &plain)?;
        s.lock().unwrap().object = vec![7u8; sealed.len()];
        assert!(i.download_attachment(&id, &att).await.is_err());
        let a = i.message_row(&id)?.unwrap().attachments[0].clone();
        assert_eq!((a.download_state.as_str(), a.local_path), ("pending", None));
        assert!(std::fs::read_dir(i.media_dir())?.all(|e| !e.unwrap().file_name().to_string_lossy().starts_with(&id)));
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_older_server_sends_it_all_again() {
    let (dir, state) = (tempfile::tempdir().unwrap(), Shared::default());
    let (core, events) = client(dir.path(), &state).await;
    let s = state.clone();
    core.run(move |i| async move {
        let plain = sample(3_000_000);
        let (id, att, sealed) = receive(&i, 1, &plain)?;
        {
            let mut s = s.lock().unwrap();
            (s.old, s.object) = (true, sealed);
            s.faults = [Fault::CutAt(2_000_000)].into();
        }
        i.download_attachment(&id, &att).await?;
        assert_eq!(gets(&s), ["-", "2000000"]);
        assert_downloaded(&i, &id, &plain).await;
        Ok(())
    })
    .await
    .unwrap();
    assert_progress(&events);
}

#[tokio::test]
async fn a_partial_download_goes_with_its_message() {
    let (dir, state) = (tempfile::tempdir().unwrap(), Shared::default());
    let (core, _) = client(dir.path(), &state).await;
    core.run(move |i| async move {
        let of = [1u8; 32];
        for (n, everyone) in [(1, false), (2, true)] {
            let (id, att, _) = receive(&i, n, b"x")?;
            Partial::create(&i.partial_path(&att), of, of, 100)?.write(b"some")?;
            assert_eq!(i.referenced_partials()?.len(), 1);
            if everyone { i.mark_deleted_for_everyone(&id)? } else { i.delete_message_local(&id)? }
            assert!(!i.partial_path(&att).exists());
        }
        // One whose message is not here belongs to nobody; one of another object is not used.
        let stray = i.partial_path(&format!("{}-0", uuid(7)));
        Partial::create(&stray, of, of, 100)?.write(b"some")?;
        assert!(i.referenced_partials()?.is_empty());
        assert!(Partial::find(&stray, [2u8; 32]).is_none());
        assert_eq!(Partial::find(&stray, of).unwrap().got, 4);
        std::fs::write(&stray, b"DLGPART1 cut")?;
        assert!(Partial::find(&stray, of).is_none());
        Ok(())
    })
    .await
    .unwrap();
}

/// A message with a file of ours, waiting to be sent.
async fn outgoing(i: &Rc<Inner>, plain: &[u8]) -> Result<(String, String)> {
    let m = i
        .send_message(serde_json::from_value(json!({ "conversation_id": "a",
            "attachments": [{ "data_base64": b64(plain), "file_name": "report.pdf", "mime": "application/pdf", "kind": "file" }] }))?)
        .await?;
    Ok((m.id.clone(), m.attachments[0].id.clone()))
}

/// What the server has under the pointer is the file, readable by any version of the app.
fn assert_uploaded(state: &Shared, p: &crate::content::AttachmentPointer, plain: &[u8]) {
    let s = state.lock().unwrap();
    let opened = crypto::decrypt_attachment(&unb64(&p.key).unwrap(), &unb64(&p.digest).unwrap(), &s.stored[&p.cdn_id]).unwrap();
    assert_eq!(p.size as usize, plain.len());
    assert!(opened[..plain.len()] == plain[..]);
}

#[tokio::test]
async fn an_upload_goes_on_where_it_broke_off() {
    let (dir, state) = (tempfile::tempdir().unwrap(), Shared::default());
    let (core, _) = client(dir.path(), &state).await;
    let s = state.clone();
    core.run(move |i| async move {
        let plain = sample(9_000_000);
        let (id, att) = outgoing(&i, &plain).await?;
        // Opened, asked for the sizes, one piece; the next arrives but its answer does not.
        s.lock().unwrap().faults = [Fault::None, Fault::None, Fault::None, Fault::NoAnswer].into();
        // The connection is lost with it: left to the outbox.
        i.conn_state.set(ConnState::Offline);
        assert!(i.upload_message_attachments(&id).await.unwrap_err().is_network());
        assert!(i.transfers.advanced.get(), "not a failed attempt");
        let held = s.lock().unwrap().uploads["up1"].1.len();
        assert_eq!(held, 3 << 20, "1 MiB, then 2");

        // The app is started again: only the database is left.
        i.transfers.clear();
        i.conn_state.set(ConnState::Online);
        s.lock().unwrap().log.clear();
        s.lock().unwrap().faults = [Fault::None, Fault::Refuse].into();
        let p = i.upload_message_attachments(&id).await?;
        {
            let s = s.lock().unwrap();
            assert_eq!(s.log[0], "GET /v1/attachments/up1/upload -");
            assert_eq!(s.log[1], format!("PUT /v1/attachments/up1/upload?offset={held} -"));
            assert_eq!(s.next_id, 1, "one upload");
        }
        assert_uploaded(&s, &p[0], &plain);
        assert!(!i.upload_begun(&att), "its key is kept with the message only");
        // Sent: not again.
        s.lock().unwrap().log.clear();
        i.upload_message_attachments(&id).await?;
        assert!(s.lock().unwrap().log.is_empty());
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_upload_the_server_lost_starts_again_with_another_key() {
    let (dir, state) = (tempfile::tempdir().unwrap(), Shared::default());
    let (core, _) = client(dir.path(), &state).await;
    let s = state.clone();
    core.run(move |i| async move {
        let plain = sample(3_000_000);
        let (id, att) = outgoing(&i, &plain).await?;
        s.lock().unwrap().faults = [Fault::None, Fault::None, Fault::Refuse].into();
        i.conn_state.set(ConnState::Offline);
        assert!(i.upload_message_attachments(&id).await.is_err());
        i.conn_state.set(ConnState::Online);
        let first = i.kept_upload(&att).unwrap();
        s.lock().unwrap().faults = [Fault::Forget].into();
        let p = i.upload_message_attachments(&id).await?;
        assert_eq!(p[0].cdn_id, "up2");
        assert_ne!(p[0].key, first.key);
        assert_uploaded(&s, &p[0], &plain);

        // The answer to the end of it was lost: asked again, not sent again.
        let (id, _) = outgoing(&i, &sample(1_100_000)).await?;
        s.lock().unwrap().faults = [Fault::None, Fault::None, Fault::None, Fault::None, Fault::NoAnswer].into();
        let p = i.upload_message_attachments(&id).await?;
        assert_eq!(p[0].cdn_id, "up3");
        assert_uploaded(&s, &p[0], &sample(1_100_000));
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_older_server_and_small_files_get_one_put() {
    let (dir, state) = (tempfile::tempdir().unwrap(), Shared::default());
    let (core, _) = client(dir.path(), &state).await;
    let s = state.clone();
    core.run(move |i| async move {
        // Small; one that says it can but cannot (just replaced by an older one); one that does
        // not say it can.
        for (size, old, says) in [(5000, false, true), (3_000_000, true, true), (3_000_000, false, false)] {
            s.lock().unwrap().old = old;
            s.lock().unwrap().log.clear();
            i.db.borrow().kv_set_json("attachment_resumable", &says)?;
            let plain = sample(size);
            let (id, att) = outgoing(&i, &plain).await?;
            let p = i.upload_message_attachments(&id).await?;
            assert_eq!(s.lock().unwrap().log, ["POST /v1/attachments -".to_string(), format!("PUT /v1/attachments/{} -", p[0].cdn_id)]);
            assert_uploaded(&s, &p[0], &plain);
            assert!(!i.upload_begun(&att));
        }
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_upload_ends_with_its_message() {
    let (dir, state) = (tempfile::tempdir().unwrap(), Shared::default());
    let (core, _) = client(dir.path(), &state).await;
    let s = state.clone();
    core.run(move |i| async move {
        let (id, att) = outgoing(&i, &sample(9_000_000)).await?;
        s.lock().unwrap().faults = [Fault::None, Fault::None, Fault::None, Fault::Refuse].into();
        // Deleted while the next try is waited for.
        let (sent, _) = tokio::join!(i.build_data_message(&id), async {
            tokio::time::sleep(Duration::from_millis(1000)).await;
            i.delete_message_local(&id).unwrap();
        });
        assert!(sent?.is_none(), "nothing to send");
        assert_eq!(s.lock().unwrap().cancelled, ["up1"]);
        assert!(!i.upload_begun(&att));

        // The key of an upload the server no longer has is forgotten, and in the temporary mode
        // it is never stored.
        let up = Upload { id: "x".into(), key: String::new(), iv: String::new(), len: 1, padded: 1, created_at: now_ms() - UPLOAD_KEEP_MS };
        i.keep_upload("m-0", &up)?;
        assert!(i.kept_upload("m-0").is_none());
        let stored = || i.db.borrow().kv_get(&format!("{UPLOAD_KEY}m-0")).unwrap().is_some();
        assert!(stored());
        i.forget_old_uploads(false)?;
        assert!(!stored());
        i.keep_upload("m-0", &up)?;
        i.set_temporary_mode(true)?;
        assert!(!stored());
        i.keep_upload("m-0", &up)?;
        assert!(!stored());
        Ok(())
    })
    .await
    .unwrap();
}
