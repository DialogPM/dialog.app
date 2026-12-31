//! Confirming a phone number by a code sent from it (engine/phone_confirm.rs): a real client and
//! a real server, with the provider's call to the webhook made here and its side of the reply too.
//!
//! `scripts/test-e2e.sh --test e2e_phone_confirm` (the script turns the feature on, with the
//! secrets below).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::{Core, CoreConfig, EventSink};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const OUR_NUMBER: &str = "+40700000000";
const APP_SECRET: &[u8] = b"e2e-app-secret-e2e-app-secret";

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);

impl EventSink for Events {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

impl Events {
    async fn wait(&self, name: &str, ok: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..300 {
            if let Some((_, v)) = self.0.lock().unwrap().iter().find(|(n, v)| n == name && ok(v)) {
                return v.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for {name}");
    }
}

/// The provider tells the server about a text it got; returns the status of the answer.
async fn deliver(server: &str, from: &str, text: &str, secret: &[u8]) -> u16 {
    let body = json!({ "entry": [{ "changes": [{ "field": "messages", "value": {
        "metadata": { "display_phone_number": &OUR_NUMBER[1..], "phone_number_id": "1" },
        "messages": [{ "from": from, "id": "x", "type": "text", "text": { "body": text } }],
    } }] }] })
    .to_string();
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret).unwrap();
    mac.update(body.as_bytes());
    let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
    let req = reqwest::Client::new().post(format!("{server}/v1/phone-confirm/webhook")).header("x-hub-signature-256", signature).body(body);
    req.send().await.unwrap().status().as_u16()
}

/// What the server sent to the provider: the first line, the authorization and the body.
type Sent = tokio::sync::mpsc::UnboundedReceiver<(String, String, Value)>;

/// The provider's side of the replies, at the address the server was given.
async fn provider() -> Sent {
    let addr = std::env::var("CHATAPP_E2E_PHONE_PROVIDER").expect("CHATAPP_E2E_PHONE_PROVIDER");
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut got = Vec::new();
            let (head, body) = loop {
                assert!(s.read_buf(&mut got).await.unwrap() > 0, "the request ended early");
                let text = String::from_utf8_lossy(&got).into_owned();
                let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
                if let Ok(body) = serde_json::from_str(body) {
                    break (head.to_string(), body);
                }
            };
            let auth = head.lines().find(|l| l.to_ascii_lowercase().starts_with("authorization:")).unwrap_or_default();
            let auth = auth.split_once(": ").map_or("", |(_, v)| v).to_string();
            tx.send((head.lines().next().unwrap().to_string(), auth, body)).unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}").await.unwrap();
        }
    });
    rx
}

/// The reply that says the number is confirmed, now or already, in `text`'s language.
async fn told(sent: &mut Sent, phone: &str, text: &str) {
    let (line, auth, body) = tokio::time::timeout(Duration::from_secs(15), sent.recv()).await.expect("no reply was sent").unwrap();
    assert_eq!((line.as_str(), auth.as_str()), ("POST /v1/1/messages HTTP/1.1", "Bearer e2e-access-token"));
    assert_eq!(body, json!({ "messaging_product": "whatsapp", "to": &phone[1..], "type": "text", "text": { "body": text } }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_number_confirmed_by_the_code_it_sends() {
    let server = std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default();
    if server.is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let mut sent = provider().await;
    let dir = tempfile::tempdir().unwrap();
    let start = |dir: &tempfile::TempDir| {
        let events = Arc::new(Events::default());
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: server.clone(),
            platform: "cli".into(),
            events: events.clone(),
        })
        .unwrap();
        (core, events)
    };
    let (core, events) = start(&dir);
    let u = server.clone();
    let info = core.run(move |i| async move { i.check_server(&u).await }).await.unwrap();
    assert_eq!((info.phone_confirm_enabled, info.phone_confirm_number.as_deref(), info.stories_enabled), (true, Some(OUR_NUMBER), true));
    let u = server.clone();
    core.run(move |i| async move { i.register(&u, "phone confirm test password", "test").await }).await.unwrap();
    events.wait("connection", |v| v.as_str() == Some("online")).await;
    let info = core.run(|i| async move { i.phone_confirm_available().await }).await.unwrap();
    assert_eq!((info.enabled, info.our_number.as_deref()), (true, Some(OUR_NUMBER)));

    // A number of its own for this run.
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() % 10_000_000;
    let (phone, other) = (format!("+4072{n:07}"), format!("4073{n:07}"));
    let p = phone.clone();
    let c = core.run(move |i| async move { i.phone_confirm_start(&p, Some("ro")).await }).await.unwrap();
    assert_eq!((c.code.len(), c.our_number.as_str()), (8, OUR_NUMBER));
    let status = || core.run(|i| async move { i.phone_confirm_status().await });
    let s = status().await.unwrap();
    assert_eq!((s.pending, s.phone.as_deref(), s.problem, s.verified_phone), (true, Some(phone.as_str()), None, None));

    // Not signed by the provider; from another number.
    assert_eq!(deliver(&server, &phone[1..], &c.code, b"another secret").await, 403);
    assert!(status().await.unwrap().pending);
    assert_eq!(deliver(&server, &other, &c.code, APP_SECRET).await, 200);
    let s = status().await.unwrap();
    assert_eq!((s.pending, s.problem.as_deref(), s.verified_phone), (true, Some("other_number"), None));

    // From the number itself, in a sentence. Of these only it is answered, in the app's language.
    assert_eq!(deliver(&server, &phone[1..], "Hello!", APP_SECRET).await, 200);
    assert!(sent.try_recv().is_err());
    assert_eq!(deliver(&server, &phone[1..], &format!("My code: {}", c.code), APP_SECRET).await, 200);
    let v = events.wait("phone_confirmed", |_| true).await;
    assert_eq!(v, json!({ "phone": phone }));
    told(&mut sent, &phone, "Numărul tău de telefon este acum confirmat în Dialog.").await;
    let s = status().await.unwrap();
    assert_eq!((s.pending, s.verified_phone.as_deref()), (false, Some(phone.as_str())));
    let d = core.run(|i| async move { i.account_details().await }).await.unwrap();
    assert_eq!((d.phone.as_deref(), d.phone_verified), (Some(phone.as_str()), true));
    assert!(d.discoverable_by_phone, "confirming by message makes the account findable by its number");

    // The used code again: told that the number is already confirmed, once.
    assert_eq!(deliver(&server, &phone[1..], &c.code, APP_SECRET).await, 200);
    told(&mut sent, &phone, "Numărul tău de telefon este deja confirmat în Dialog.").await;
    assert_eq!(deliver(&server, &phone[1..], &c.code, APP_SECRET).await, 200);
    assert_eq!(deliver(&server, &other, &c.code, APP_SECRET).await, 200);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(sent.try_recv().is_err(), "once an hour, and only to a confirmed number");

    // Given up: nothing waits. The confirmed number stays.
    let p = phone.clone();
    core.run(move |i| async move {
        i.phone_confirm_start(&p, None).await?;
        i.phone_confirm_cancel().await
    })
    .await
    .unwrap();
    let s = status().await.unwrap();
    assert!(!s.pending && s.verified_phone.is_some());

    // Another account confirms the same number: this one is told that it lost it, until the user
    // has seen it.
    assert!(!core.run(|i| async move { i.phone_moved() }).await.unwrap());
    let dir2 = tempfile::tempdir().unwrap();
    let (second, second_events) = start(&dir2);
    let (u, p) = (server.clone(), phone.clone());
    let c = second
        .run(move |i| async move {
            i.register(&u, "phone confirm test password", "test").await?;
            i.phone_confirm_start(&p, None).await
        })
        .await
        .unwrap();
    second_events.wait("connection", |v| v.as_str() == Some("online")).await;
    assert_eq!(deliver(&server, &phone[1..], &c.code, APP_SECRET).await, 200);
    second_events.wait("phone_confirmed", |_| true).await;
    // This app did not say its language.
    told(&mut sent, &phone, "Your phone number is now confirmed in Dialog.").await;
    events.wait("phone_moved", |v| *v == json!(true)).await;
    assert_eq!(status().await.unwrap().verified_phone, None);
    core.run(|i| async move { i.dismiss_phone_moved() }).await.unwrap();
    assert!(!core.run(|i| async move { i.phone_moved() }).await.unwrap());
    assert!(!second.run(|i| async move { i.phone_moved() }).await.unwrap());
    assert!(sent.try_recv().is_err(), "one reply for each confirmation");
    second.shutdown().await;
    core.shutdown().await;
}
