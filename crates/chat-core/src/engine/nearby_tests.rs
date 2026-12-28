//! Two cores joined by a link that exists only here: what one says to send, the other gets, in
//! pieces. The server is a small one on 127.0.0.1 that keeps what it is given.

use std::sync::{Arc, Mutex};

use libsignal_protocol::{IdentityKeyPair, KeyPair, SenderCertificate, ServerCertificate, Timestamp};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::api::Envelope;
use crate::content::ReactionAction;
use crate::engine::backup::test_support::{core, uuid, Events};
use crate::engine::Core;
use crate::model::{AccountInfo, SendMessageRequest};

const ALICE: &str = "0a000000-0000-4000-8000-00000000000a";
const BOB: &str = "0b000000-0000-4000-8000-00000000000b";
const EVE: &str = "0e000000-0000-4000-8000-00000000000e";

struct Phone {
    id: &'static str,
    core: Core,
    events: Arc<Events>,
    /// Events already looked at by the air.
    read: usize,
    /// What the server was given by this phone: (account it is for, body).
    posted: Arc<Mutex<Vec<(String, Value)>>>,
    more: Arc<Mutex<More>>,
    _dir: tempfile::TempDir,
}

/// What a test changes about the server.
#[derive(Default)]
struct More {
    /// Closes every connection without an answer.
    down: bool,
    /// The answer to a request for a certificate.
    certificate: Option<Value>,
}

const DAY: i64 = 24 * 3600 * 1000;

/// The trust root and the key it certified, the same for all phones here.
fn issuer() -> &'static (KeyPair, KeyPair) {
    static KEYS: std::sync::OnceLock<(KeyPair, KeyPair)> = std::sync::OnceLock::new();
    KEYS.get_or_init(|| (KeyPair::generate(&mut rand::rng()), KeyPair::generate(&mut rand::rng())))
}

fn certificate_by(root: &KeyPair, account: &str, device: u32, key: PublicKey, expires: i64) -> Vec<u8> {
    let (mut rng, server) = (rand::rng(), &issuer().1);
    let by = ServerCertificate::new(1, server.public_key, &root.private_key, &mut rng).unwrap();
    let device = DeviceId::new(device as u8).unwrap();
    let ends = Timestamp::from_epoch_millis(expires as u64);
    let cert = SenderCertificate::new(account.to_string(), None, key, device, ends, by, &server.private_key, &mut rng).unwrap();
    cert.serialized().unwrap().to_vec()
}

fn certificate(account: &str, device: u32, key: PublicKey, expires: i64) -> Vec<u8> {
    certificate_by(&issuer().0, account, device, key, expires)
}

/// Accepts every request and keeps the messages.
async fn server(posted: Arc<Mutex<Vec<(String, Value)>>>, more: Arc<Mutex<More>>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let (posted, more) = (posted.clone(), more.clone());
            if more.lock().unwrap().down {
                continue;
            }
            tokio::spawn(async move {
                let mut data = Vec::new();
                let (head, len) = loop {
                    if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        let text = String::from_utf8_lossy(&data[..i]).to_ascii_lowercase();
                        let len = text.lines().find_map(|l| l.strip_prefix("content-length:")).map_or(0, |v| v.trim().parse().unwrap());
                        break (i + 4, len);
                    }
                    if sock.read_buf(&mut data).await.unwrap_or(0) == 0 {
                        return;
                    }
                };
                while data.len() < head + len {
                    if sock.read_buf(&mut data).await.unwrap_or(0) == 0 {
                        return;
                    }
                }
                let line = String::from_utf8_lossy(&data[..head]).lines().next().unwrap().to_string();
                let put = line.strip_prefix("PUT /v1/messages/").or(line.strip_prefix("PUT /v1/sealed/messages/"));
                if let Some(rest) = put {
                    let to = rest.split(' ').next().unwrap().to_string();
                    posted.lock().unwrap().push((to, serde_json::from_slice(&data[head..head + len]).unwrap()));
                }
                let certificate = more.lock().unwrap().certificate.clone().filter(|_| line.contains("/v1/certificate/delivery"));
                let body = certificate.unwrap_or(json!({})).to_string();
                let answer = format!("HTTP/1.1 200 X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = sock.write_all(answer.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    url
}

fn secret(id: &str) -> [u8; 32] {
    [id.as_bytes()[1]; 32]
}

async fn phone(id: &'static str) -> Phone {
    let dir = tempfile::tempdir().unwrap();
    let (core, events) = core(dir.path());
    let posted = Arc::new(Mutex::new(Vec::new()));
    let more = Arc::new(Mutex::new(More::default()));
    let url = server(posted.clone(), more.clone()).await;
    core.run(move |i| async move {
        {
            let db = i.db.borrow();
            let account = AccountInfo { account_id: id.into(), number: "1234567812345678".into(), device_id: 1, server_url: url };
            db.kv_set_json("account", &account)?;
            db.kv_set_json("token", &"t")?;
            db.kv_set("account_secret", &secret(id))?;
            db.kv_set_json("registration_id", &(id.as_bytes()[1] as u32))?;
        }
        i.load_session()?;
        i.new_signed_prekey()?;
        i.new_kyber_prekey(true)?;
        i.nearby.timing.set(Timing {
            handshake: Duration::from_secs(5),
            stranger: Duration::from_secs(5),
            ack: Duration::from_millis(600),
            idle: Duration::from_secs(5),
            ping: Duration::from_millis(400),
            stalled: Duration::from_secs(5),
        });
        i.db.borrow().kv_set("sealed_trust_root", &issuer().0.public_key.serialize())?;
        spawn_local(i.clone().outbox_loop());
        Ok(())
    })
    .await
    .unwrap();
    let p = Phone { id, core, events, read: 0, posted, more, _dir: dir };
    p.certified(now_ms() + DAY).await;
    p
}

impl Phone {
    /// Runs `f` on the core; `T` crosses threads.
    async fn with<T: Send + 'static>(&self, f: impl FnOnce(&Rc<Inner>) -> Result<T> + Send + 'static) -> T {
        self.core.run(move |i| async move { f(&i) }).await.unwrap()
    }

    async fn identity(&self) -> IdentityKeyPair {
        self.with(|i| Ok(i.session()?.keys.identity)).await
    }

    /// The certificate this phone last got from the server ends then.
    async fn certified(&self, expires: i64) {
        let cert = certificate(self.id, 1, *self.identity().await.public_key(), expires);
        self.with(move |i| i.db.borrow().kv_set_json("sender_certificate", &json!({ "certificate": b64(cert), "expires": expires }))).await;
    }

    async fn timing(&self, f: impl FnOnce(&mut Timing) + Send + 'static) {
        self.with(move |i| {
            let mut t = i.nearby.timing.get();
            f(&mut t);
            i.nearby.timing.set(t);
            Ok(())
        })
        .await
    }

    /// Starts a session with the other one, as from the server's keys.
    async fn session_with(&self, other: &Phone) {
        let (k, key, id) = (other.with(|i| Ok(i.nearby_own_keys()?.unwrap())).await, *other.identity().await.identity_key(), other.id);
        let dto = |k: SignedKey| SignedKeyDto { id: k.id, public_key: b64(k.public_key), signature: b64(k.signature) };
        let bundle = DeviceBundleDto {
            device_id: 1,
            registration_id: k.registration_id,
            signed_prekey: dto(k.signed_prekey),
            kyber_prekey: dto(k.kyber_prekey),
            prekey: None,
        };
        self.core.run(move |i| async move { Ok(i.start_session(id, key, &bundle).await??) }).await.unwrap();
    }

    /// The other one is a contact, with the identity key pinned and a chat "c".
    async fn knows(&self, other: &Phone) {
        self.knows_in(other, "c").await
    }

    async fn knows_in(&self, other: &Phone, chat: &'static str) {
        let key = other.with(|i| Ok(i.session()?.keys.identity.identity_key().serialize().to_vec())).await;
        let id = other.id;
        self.with(move |i| {
            let db = i.db.borrow();
            db.conn.execute("INSERT INTO identities (account_id, identity_key, first_seen) VALUES (?1, ?2, 0)", params![id, key])?;
            db.conn.execute("INSERT INTO contacts (account_id, number, is_contact, updated_at) VALUES (?1, '1234567812345678', 1, 0)", [id])?;
            db.conn.execute(
                "INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES (?2, 'direct', ?1, 0, 0, 1)",
                [id, chat],
            )?;
            Ok(())
        })
        .await
    }

    async fn settings(&self, enabled: bool, visibility: NearbyVisibility) {
        self.with(move |i| i.set_nearby_settings(NearbySettingsPatch { enabled: Some(enabled), visibility: Some(visibility) })).await;
    }

    async fn online(&self, online: bool) {
        self.with(move |i| {
            *i.ws_out.borrow_mut() = online.then(|| tokio::sync::mpsc::unbounded_channel().0);
            i.set_conn_state(if online { ConnState::Online } else { ConnState::Offline });
            i.outbox_notify.notify_one();
            Ok(())
        })
        .await
    }

    async fn send(&self, text: &str) -> String {
        self.send_in("c", text).await
    }

    async fn send_in(&self, chat: &str, text: &str) -> String {
        let req: SendMessageRequest = serde_json::from_value(json!({ "conversation_id": chat, "text": text })).unwrap();
        self.core.run(move |i| async move { Ok(i.send_message(req).await?.id) }).await.unwrap()
    }

    /// (status, nearby, text) of a message.
    async fn message(&self, id: &str) -> (String, bool, String) {
        let id = id.to_string();
        self.with(move |i| {
            let m = serde_json::to_value(i.get_message(&id)?)?;
            Ok((m["status"].as_str().unwrap().into(), m["nearby"].as_bool().unwrap(), m["text"].as_str().unwrap_or_default().into()))
        })
        .await
    }

    async fn count(&self, table: &'static str) -> i64 {
        self.with(move |i| Ok(i.db.borrow().conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))?)).await
    }

    async fn peers(&self) -> Vec<(String, bool, bool)> {
        self.with(|i| Ok(i.get_nearby_peers().into_iter().map(|p| (p.account_id, p.linked, p.active)).collect())).await
    }

    async fn links(&self) -> Vec<String> {
        self.with(|i| Ok(i.nearby.links.borrow().keys().cloned().collect())).await
    }

    fn new_messages(&self) -> usize {
        self.events.named("message").iter().filter(|v| v["is_new_incoming"] == true).count()
    }

    fn closed_for(&self, link: &str) -> Vec<String> {
        let all = self.events.named("nearby_link_close");
        all.iter().filter(|v| v["link_id"] == link).map(|v| v["reason"].as_str().unwrap().to_string()).collect()
    }

    /// The server hands `to` what this phone gave it.
    async fn server_delivers(&self, to: &Phone) -> usize {
        let mine: Vec<Value> = self.posted.lock().unwrap().drain(..).filter(|(a, _)| a == to.id).map(|(_, v)| v).collect();
        let n = mine.len();
        for (k, body) in mine.into_iter().enumerate() {
            for m in body["messages"].as_array().unwrap() {
                let env = Envelope {
                    id: format!("e{k}"),
                    kind: m["type"].as_u64().unwrap() as u8,
                    source_account: self.id.into(),
                    source_device: 1,
                    destination_device: 1,
                    group_id: None,
                    timestamp: body["timestamp"].as_i64().unwrap(),
                    server_timestamp: now_ms(),
                    content: m["content"].as_str().unwrap().into(),
                };
                to.core.run(move |i| i.handle_envelope(env)).await.unwrap();
            }
        }
        n
    }
}

/// Two phones and what is between them.
struct Air {
    a: Phone,
    b: Phone,
    /// What this side sends is lost, and nobody is told.
    lost_from_a: bool,
    lost_from_b: bool,
}

/// The same link on the other phone.
fn other_end(link: &str) -> String {
    let (side, n) = link.split_at(1);
    format!("{}{n}", if side == "a" { "b" } else { "a" })
}

impl Air {
    /// Alice and Bob, contacts of each other, both with nearby mode on and no server.
    async fn new() -> Self {
        let (a, b) = (phone(ALICE).await, phone(BOB).await);
        a.knows(&b).await;
        b.knows(&a).await;
        a.settings(true, NearbyVisibility::Contacts).await;
        b.settings(true, NearbyVisibility::Contacts).await;
        Self { a, b, lost_from_a: false, lost_from_b: false }
    }

    /// Link `n` opens; `by_a`: Alice's phone connected to Bob's.
    async fn open(&self, n: u32, by_a: bool) -> (bool, bool) {
        let open = |p: &Phone, side: &str, outgoing: bool| {
            let req = LinkOpenedReq { link_id: format!("{side}{n}"), outgoing };
            let core = p.core.clone();
            async move { core.run(move |i| async move { Ok(i.nearby_link_opened(req)?.accepted) }).await.unwrap() }
        };
        (open(&self.a, "a", by_a).await, open(&self.b, "b", !by_a).await)
    }

    /// Carries bytes and closes until nobody has said anything for a while.
    async fn settle(&mut self) {
        let mut quiet = 0;
        while quiet < 8 {
            let mut moved = false;
            for from_a in [true, false] {
                let (from, to, lost) =
                    if from_a { (&mut self.a, &self.b, self.lost_from_a) } else { (&mut self.b, &self.a, self.lost_from_b) };
                let new: Vec<(String, Value)> = from.events.0.lock().unwrap()[from.read..].to_vec();
                from.read += new.len();
                for (name, v) in new {
                    let Some(link_id) = v["link_id"].as_str().filter(|_| !lost).map(other_end) else { continue };
                    if name == "nearby_link_send" {
                        moved = true;
                        let data = unb64(v["data"].as_str().unwrap()).unwrap();
                        for piece in data.chunks(182) {
                            let req = LinkDataReq { link_id: link_id.clone(), data: b64(piece) };
                            to.with(move |i| i.nearby_link_data(req)).await;
                        }
                    } else if name == "nearby_link_close" {
                        moved = true;
                        to.with(move |i| i.nearby_link_closed(LinkIdReq { link_id })).await;
                    }
                }
            }
            quiet = if moved { 0 } else { quiet + 1 };
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }

    async fn linked(&mut self) {
        assert_eq!(self.open(1, true).await, (true, true));
        self.settle().await;
        assert_eq!(self.a.peers().await, vec![(BOB.to_string(), true, true)]);
        assert_eq!(self.b.peers().await, vec![(ALICE.to_string(), true, true)]);
    }
}

#[tokio::test]
async fn off_until_it_is_turned_on() {
    let p = phone(ALICE).await;
    assert_eq!(p.with(|i| Ok(i.get_nearby_settings())).await, NearbySettings { enabled: false, visibility: NearbyVisibility::Contacts });
    let accepted = p.with(|i| Ok(i.nearby_link_opened(LinkOpenedReq { link_id: "x".into(), outgoing: true })?.accepted)).await;
    assert!(!accepted);
    assert!(p.events.named("nearby_link_send").is_empty());
}

/// The whole way: a message, its receipts, a reaction and an edit go over the link while there
/// is no server; then the server comes back and nothing is there twice.
#[tokio::test]
async fn messages_go_over_the_link_and_the_server_adds_nothing() {
    let mut air = Air::new().await;
    // Written before they met.
    let first = air.a.send("before").await;
    assert_eq!(air.a.message(&first).await.0, "pending");
    air.linked().await;
    let second = air.a.send("hello").await;
    air.settle().await;
    for (id, text) in [(&first, "before"), (&second, "hello")] {
        assert_eq!(air.a.message(id).await, ("delivered".into(), true, text.into()));
        assert_eq!(air.b.message(id).await, ("delivered".into(), true, text.into()));
    }
    assert_eq!(air.b.new_messages(), 2);

    let id = second.clone();
    air.b.with(move |i| i.react(&id, Some("👍".into())).map(|_| ())).await;
    air.b.with(|i| i.mark_read("c")).await;
    let id = second.clone();
    air.a.with(move |i| i.edit_message(&id, "hello again", &[]).map(|_| ())).await;
    let id = first.clone();
    air.a.with(move |i| i.delete_message(&id, true)).await;
    air.a.core.run(|i| async move { i.send_typing_status("c", true, None).await }).await.unwrap();
    air.settle().await;
    assert_eq!(air.b.message(&second).await.2, "hello again");
    assert_eq!(air.a.message(&second).await.0, "read");
    assert_eq!(air.a.count("reactions").await, 1);
    assert_eq!(air.b.events.named("typing").len(), 1);
    assert_eq!(air.b.message(&first).await.2, "");
    let back = air.b.send("and back").await;
    air.settle().await;
    assert_eq!(air.a.message(&back).await, ("delivered".into(), true, "and back".into()));
    assert!(air.a.posted.lock().unwrap().is_empty() && air.b.posted.lock().unwrap().is_empty());

    // The server is back: all of it goes there too, for the other devices.
    let (messages, new) = (air.b.count("messages").await, air.b.new_messages());
    air.a.online(true).await;
    air.b.online(true).await;
    air.settle().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(air.a.count("outbox").await, 0);
    assert_eq!(air.b.count("outbox").await, 0);
    assert!(air.a.server_delivers(&air.b).await >= 3);
    assert!(air.b.server_delivers(&air.a).await >= 3);
    air.settle().await;
    for (p, reactions) in [(&air.a, 1), (&air.b, 1)] {
        assert_eq!(p.count("messages").await, messages);
        assert_eq!(p.count("reactions").await, reactions);
        assert!(p.events.named("message_send_error").is_empty());
        // Nothing to ask again, no receipt for a second copy.
        assert_eq!(p.count("outbox").await, 0);
    }
    assert_eq!(air.b.new_messages(), new);
    assert_eq!(air.b.message(&second).await, ("delivered".into(), true, "hello again".into()));

    // Both have the server: the link is not used.
    let third = air.a.send("by the server").await;
    air.settle().await;
    assert_eq!(air.a.message(&third).await.1, false);
    assert_eq!(air.b.count("messages").await, messages);
    assert_eq!(air.a.server_delivers(&air.b).await, 1);
    assert_eq!(air.b.message(&third).await, ("delivered".into(), false, "by the server".into()));
}

/// Only the other phone is without the server: it gets the message here, and it goes to the
/// server at once as well.
#[tokio::test]
async fn a_contact_without_the_server_is_reached_by_one_who_has_it() {
    let mut air = Air::new().await;
    air.a.session_with(&air.b).await;
    air.a.online(true).await;
    air.linked().await;
    let id = air.a.send("hi").await;
    air.settle().await;
    assert_eq!(air.b.message(&id).await, ("delivered".into(), true, "hi".into()));
    assert_eq!(air.a.count("outbox").await, 0);
    assert_eq!(air.a.server_delivers(&air.b).await, 1);
    assert_eq!((air.b.count("messages").await, air.b.new_messages()), (1, 1));
}

/// The link carries a message but not its answer, then dies without a word; on the next link
/// the message goes again and is there once.
#[tokio::test]
async fn a_lost_answer_does_not_make_a_second_message() {
    let mut air = Air::new().await;
    air.linked().await;
    air.a.send("the session starts").await;
    air.settle().await;
    air.lost_from_b = true;
    let id = air.a.send("once").await;
    air.settle().await;
    assert_eq!(air.b.new_messages(), 2);
    assert_eq!(air.a.message(&id).await, ("pending".into(), false, "once".into()));
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert_eq!(air.a.closed_for("a1"), vec!["timeout"]);
    air.settle().await;
    air.lost_from_b = false;
    assert_eq!(air.open(2, false).await, (true, true));
    air.settle().await;
    assert_eq!(air.a.message(&id).await, ("delivered".into(), true, "once".into()));
    assert_eq!((air.b.count("messages").await, air.b.new_messages()), (2, 2));
}

/// A link that breaks in the middle of a message: half a frame is nothing.
#[tokio::test]
async fn a_link_cut_in_a_message_leaves_nothing() {
    let mut air = Air::new().await;
    air.linked().await;
    air.lost_from_a = true;
    let id = air.a.send("half").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let sent = air.a.events.named("nearby_link_send").pop().unwrap();
    let data = unb64(sent["data"].as_str().unwrap()).unwrap();
    let half = LinkDataReq { link_id: "b1".into(), data: b64(&data[..data.len() / 2]) };
    air.b.with(move |i| i.nearby_link_data(half)).await;
    for (p, l) in [(&air.a, "a1"), (&air.b, "b1")] {
        p.with(move |i| i.nearby_link_closed(LinkIdReq { link_id: l.into() })).await;
    }
    air.settle().await;
    air.lost_from_a = false;
    assert_eq!(air.b.count("messages").await, 0);
    assert_eq!(air.a.message(&id).await.0, "pending");
    air.open(2, true).await;
    air.settle().await;
    assert_eq!(air.b.message(&id).await.2, "half");
}

/// Both phones connected to each other: one link stays, the same one on both sides.
#[tokio::test]
async fn of_two_links_both_sides_keep_the_same() {
    for _ in 0..4 {
        let mut air = Air::new().await;
        air.open(1, true).await;
        air.open(2, false).await;
        air.settle().await;
        let (a, b) = (air.a.links().await, air.b.links().await);
        assert_eq!(a.len(), 1);
        assert_eq!(b, vec![other_end(&a[0])]);
        let id = air.a.send("on the one left").await;
        air.settle().await;
        assert_eq!(air.b.message(&id).await.1, true);
    }
}

/// The other app went away and came back, and nothing told us that the old link is dead: it
/// gives way to the new one whichever has the lower hash.
#[tokio::test]
async fn a_dead_link_gives_way() {
    for _ in 0..4 {
        let mut air = Air::new().await;
        air.linked().await;
        air.b.with(|i| i.nearby_link_closed(LinkIdReq { link_id: "b1".into() })).await;
        air.settle().await;
        air.open(2, true).await;
        air.settle().await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        air.settle().await;
        assert_eq!(air.a.links().await, vec!["a2"]);
        assert_eq!(air.b.links().await, vec!["b2"]);
    }
}

/// Silence is asked about; no answer closes the link.
#[tokio::test]
async fn a_silent_link_is_closed() {
    let mut air = Air::new().await;
    for p in [&air.a, &air.b] {
        p.timing(|t| t.idle = Duration::from_millis(300)).await;
    }
    air.linked().await;
    // Alive: asked and answered, for several rounds.
    for _ in 0..8 {
        air.settle().await;
    }
    assert_eq!(air.a.links().await, vec!["a1"]);
    air.lost_from_b = true;
    air.settle().await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(air.a.closed_for("a1"), vec!["silent"]);
}

#[tokio::test]
async fn whoever_closes_says_so() {
    let mut air = Air::new().await;
    air.linked().await;
    air.b.settings(false, NearbyVisibility::Contacts).await;
    assert_eq!(air.b.closed_for("b1"), vec!["settings"]);
    air.settle().await;
    assert_eq!(air.a.closed_for("a1"), vec!["bye"]);
    assert!(air.a.peers().await.is_empty());
}

/// Bob lost his side of the session: the message goes again in a new one, on the same link.
#[tokio::test]
async fn a_session_out_of_step_starts_again() {
    let mut air = Air::new().await;
    air.linked().await;
    air.a.send("one").await;
    air.settle().await;
    air.b.send("two").await;
    air.settle().await;
    air.b.with(|i| i.delete_session(ALICE, 1)).await;
    let id = air.a.send("three").await;
    air.settle().await;
    assert_eq!(air.a.message(&id).await.0, "delivered");
    assert_eq!(air.b.message(&id).await.2, "three");
    // No resend was asked of the server for it.
    let jobs = air.b.with(|i| Ok(i.db.borrow().conn.query_row("SELECT COALESCE(group_concat(job), '') FROM outbox", [], |r| r.get::<_, String>(0))?)).await;
    assert!(!jobs.contains("resend"), "{jobs}");
}

#[tokio::test]
async fn a_blocked_contact_gets_nothing() {
    let mut air = Air::new().await;
    air.linked().await;
    air.b.with(|i| i.set_blocked(ALICE, true).map(|_| ())).await;
    assert_eq!(air.b.closed_for("b1"), vec!["contact"]);
    air.settle().await;
    // On a new link Alice sees what a stranger sees, and so does Bob.
    air.open(2, true).await;
    let id = air.a.send("are you there").await;
    air.settle().await;
    assert!(air.a.peers().await.is_empty() && air.b.peers().await.is_empty());
    assert_eq!(air.a.message(&id).await.0, "pending");
    assert_eq!(air.b.count("messages").await, 0);
}

#[tokio::test]
async fn visible_to_nobody_until_something_is_written() {
    let mut air = Air::new().await;
    air.a.settings(true, NearbyVisibility::Nobody).await;
    air.open(1, false).await;
    air.settle().await;
    assert_eq!(air.a.peers().await, vec![(BOB.to_string(), false, true)]);
    assert!(air.b.peers().await.is_empty());
    let from_bob = air.b.send("anyone?").await;
    air.settle().await;
    assert_eq!(air.b.message(&from_bob).await.0, "pending");
    // Alice writes: now Bob learns that she is here, and his message comes too.
    let id = air.a.send("me").await;
    air.settle().await;
    assert_eq!(air.b.message(&id).await.2, "me");
    assert_eq!(air.b.peers().await, vec![(ALICE.to_string(), true, true)]);
    assert_eq!(air.a.message(&from_bob).await.2, "anyone?");

    // Two who hide do not find each other.
    air.b.settings(true, NearbyVisibility::Nobody).await;
    air.open(2, true).await;
    air.settle().await;
    assert!(air.a.peers().await.is_empty() && air.b.peers().await.is_empty());
}

/// Someone with the app who is not a contact (Bob does not know them; they know Bob).
#[tokio::test]
async fn a_stranger_is_not_listened_to() {
    let (eve, bob) = (phone(EVE).await, phone(BOB).await);
    eve.knows(&bob).await;
    for p in [&eve, &bob] {
        p.settings(true, NearbyVisibility::Contacts).await;
    }
    let mut air = Air { a: eve, b: bob, lost_from_a: false, lost_from_b: false };
    air.open(1, true).await;
    let id = air.a.send("let me in").await;
    air.settle().await;
    assert!(air.a.peers().await.is_empty() && air.b.peers().await.is_empty());
    assert_eq!(air.a.message(&id).await.0, "pending");

    // With an app of their own that speaks anyway: the link ends, nothing was touched.
    let hello = Hello::new(Role::Initiator);
    let open = air.b.with(|i| Ok(i.nearby_link_opened(LinkOpenedReq { link_id: "raw".into(), outgoing: false })?.accepted)).await;
    assert!(open);
    let theirs = |v: Vec<Value>| -> Vec<u8> {
        v.iter().filter(|v| v["link_id"] == "raw").flat_map(|v| unb64(v["data"].as_str().unwrap()).unwrap()).collect()
    };
    let bytes = theirs(air.b.events.named("nearby_link_send"));
    let mut say = wire::frame(&hello.body());
    let mut crypto = hello.finish(&bytes[4..]).unwrap();
    say.extend(crypto.announce(vec![]).unwrap());
    say.extend(crypto.wrap(&[7; 300]).unwrap());
    air.b.with(move |i| i.nearby_link_data(LinkDataReq { link_id: "raw".into(), data: b64(say) })).await;
    air.settle().await;
    assert_eq!(air.b.closed_for("raw"), vec!["protocol"]);
    for table in ["messages", "sessions", "nearby_seen", "contacts", "identities", "outbox"] {
        assert_eq!(air.b.count(table).await, 0, "{table}");
    }
}

/// The server brings an older change after a newer one came over a link.
#[tokio::test]
async fn an_older_change_does_not_undo_a_newer_one() {
    let mut air = Air::new().await;
    air.linked().await;
    let id = air.b.send("react to this").await;
    air.settle().await;
    let react = |n: u32, emoji: Option<&str>, sent_at: i64| DataMessage {
        id: uuid(n),
        reaction: Some(ReactionAction { target_id: id.clone(), emoji: emoji.map(Into::into) }),
        sent_at,
        ..Default::default()
    };
    let (new, old, newest) = (react(1, Some("🎉"), 2000), react(2, Some("👍"), 1000), react(3, None, 3000));
    let reactions = air
        .b
        .core
        .run(move |i| async move {
            let emoji = |i: &Inner| -> Result<Option<String>> {
                Ok(i.db.borrow().conn.query_row("SELECT emoji FROM reactions", [], |r| r.get(0)).optional()?)
            };
            let taken = i.nearby_content(ALICE, 1, Content::Data(new), 0).await?;
            assert_eq!(taken, Verdict::Taken);
            i.handle_data(ALICE, 1, old, false, 1).await?;
            let after_old = emoji(&i)?;
            i.handle_data(ALICE, 1, newest, false, 1).await?;
            Ok((after_old, emoji(&i)?))
        })
        .await
        .unwrap();
    assert_eq!(reactions, (Some("🎉".into()), None));
    // A change to a message that is not here is left to the server, and still applies then.
    let missing = DataMessage {
        reaction: Some(ReactionAction { target_id: uuid(77), emoji: Some("👍".into()) }),
        ..react(4, None, 4000)
    };
    let seen = air
        .b
        .core
        .run(move |i| async move {
            assert_eq!(i.nearby_content(ALICE, 1, Content::Data(missing.clone()), 0).await?, Verdict::Later);
            i.nearby_seen(ALICE, &missing)
        })
        .await
        .unwrap();
    assert!(!seen);
}

/// With a key log, a contact whose key was never found in it does not count: we cannot ask here.
#[tokio::test]
async fn a_key_the_log_did_not_confirm_does_not_count() {
    let mut air = Air::new().await;
    air.b.with(|i| i.db.borrow().kv_set_json("kt_public_key", &b64([1u8; 32]))).await;
    air.open(1, true).await;
    air.settle().await;
    assert!(air.a.peers().await.is_empty() && air.b.peers().await.is_empty());
}

/// Someone with an app of their own, at the other end of a link to `phone`.
struct Raw<'a> {
    phone: &'a Phone,
    link: String,
    reader: FrameReader,
    read: usize,
    crypto: LinkCrypto,
    channel: Option<Channel>,
}

impl<'a> Raw<'a> {
    async fn open(phone: &'a Phone, link: &str) -> Raw<'a> {
        let id = link.to_string();
        let read = phone.events.0.lock().unwrap().len();
        assert!(phone.with(move |i| Ok(i.nearby_link_opened(LinkOpenedReq { link_id: id, outgoing: false })?.accepted)).await);
        let hello = Hello::new(Role::Initiator);
        let mine = wire::frame(&hello.body());
        let sent = phone.events.named("nearby_link_send").into_iter().find(|v| v["link_id"] == link).unwrap();
        let theirs = unb64(sent["data"].as_str().unwrap()).unwrap();
        let mut raw =
            Raw { phone, link: link.into(), reader: FrameReader::default(), read, crypto: hello.finish(&theirs[4..]).unwrap(), channel: None };
        raw.say(mine).await;
        assert_eq!(raw.frame().await.unwrap().len(), theirs.len() - 4);
        assert!(matches!(raw.hear().await, Some(LinkMessage::Announce(_))));
        raw
    }

    async fn say(&self, bytes: Vec<u8>) {
        let req = LinkDataReq { link_id: self.link.clone(), data: b64(bytes) };
        self.phone.with(move |i| i.nearby_link_data(req)).await;
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    async fn frame(&mut self) -> Option<Vec<u8>> {
        for (name, v) in self.phone.events.0.lock().unwrap()[self.read..].iter() {
            self.read += 1;
            if name == "nearby_link_send" && v["link_id"] == self.link {
                self.reader.push(&unb64(v["data"].as_str().unwrap()).unwrap());
            }
        }
        self.reader.next(wire::MAX_FRAME).unwrap()
    }

    async fn hear(&mut self) -> Option<LinkMessage> {
        let body = self.frame().await?;
        Some(self.crypto.open(&body).unwrap())
    }

    /// Announces the owner of `me` to the phone, and opens the channel as `account`.
    async fn announce(&mut self, me: &IdentityKeyPair, account: &str) {
        let theirs = *self.phone.identity().await.public_key();
        let secret = wire::pair_secret(me.private_key(), &theirs).unwrap();
        let tag = self.crypto.our_tag(&secret, me.public_key());
        let f = self.crypto.announce(vec![tag]).unwrap();
        self.say(f).await;
        self.channel = Some(self.crypto.pair_channel(me.private_key(), account, &theirs, self.phone.id).unwrap());
    }

    async fn tell(&mut self, m: PairMessage) {
        let sealed = self.channel.as_mut().unwrap().seal(&m.encode()).unwrap();
        let f = self.crypto.wrap(&sealed).unwrap();
        self.say(f).await;
    }

    async fn told(&mut self) -> Option<PairMessage> {
        match self.hear().await? {
            LinkMessage::Pair(sealed) => Some(PairMessage::decode(&self.channel.as_mut().unwrap().open(&sealed).unwrap()).unwrap()),
            m => panic!("{m:?}"),
        }
    }

    fn closed(&self) -> Vec<String> {
        self.phone.closed_for(&self.link)
    }
}

/// A removed or stolen device of Alice's still has her identity key. Without the server's word
/// for that very device it is not listened to.
#[tokio::test]
async fn an_identity_key_is_not_enough() {
    let (alice, bob) = (phone(ALICE).await, phone(BOB).await);
    bob.knows(&alice).await;
    bob.settings(true, NearbyVisibility::Contacts).await;
    let me = alice.identity().await;
    let key = *me.public_key();
    let (now, other_root) = (now_ms(), KeyPair::generate(&mut rand::rng()));
    let refused = [
        ("nothing", 1, vec![]),
        ("noise", 1, vec![7; 200]),
        ("another device's", 2, certificate(ALICE, 1, key, now + DAY)),
        ("another account's", 1, certificate(EVE, 1, key, now + DAY)),
        ("another key's", 1, certificate(ALICE, 1, other_root.public_key, now + DAY)),
        ("another server's", 1, certificate_by(&other_root, ALICE, 1, key, now + DAY)),
        ("an old one", 1, certificate(ALICE, 1, key, now - 6 * DAY - 60_000)),
    ];
    for (n, (what, device, certificate)) in refused.into_iter().enumerate() {
        let mut raw = Raw::open(&bob, &format!("r{n}")).await;
        raw.announce(&me, ALICE).await;
        assert!(matches!(raw.told().await, Some(PairMessage::State { device: 1, .. })));
        raw.tell(PairMessage::State { device, online: false, certificate }).await;
        assert_eq!(raw.closed(), vec!["contact"], "{what}");
    }
    // Asking before showing one.
    let mut raw = Raw::open(&bob, "early").await;
    raw.announce(&me, ALICE).await;
    raw.tell(PairMessage::NeedKeys).await;
    assert_eq!(raw.closed(), vec!["protocol"]);
    assert_eq!(bob.count("sessions").await, 0);

    // Nearly a week without the server.
    let mut raw = Raw::open(&bob, "good").await;
    raw.announce(&me, ALICE).await;
    raw.told().await;
    raw.tell(PairMessage::State { device: 2, online: false, certificate: certificate(ALICE, 2, key, now - 6 * DAY + 60_000) }).await;
    assert_eq!(bob.peers().await, vec![(ALICE.to_string(), true, true)]);
    raw.tell(PairMessage::NeedKeys).await;
    assert!(matches!(raw.told().await, Some(PairMessage::Keys(Some(_)))));
}

/// A phone that has no certificate, or only an old one, tells nobody who it is.
#[tokio::test]
async fn without_a_certificate_no_link() {
    let mut air = Air::new().await;
    air.a.certified(now_ms() - 7 * DAY).await;
    let id = air.a.send("wait").await;
    air.open(1, true).await;
    air.settle().await;
    assert!(air.b.peers().await.is_empty());
    assert_eq!(air.a.peers().await, vec![(BOB.to_string(), false, true)]);
    assert_eq!(air.a.message(&id).await.0, "pending");
    air.a.certified(now_ms() - 5 * DAY).await;
    air.open(2, true).await;
    air.settle().await;
    assert_eq!(air.a.message(&id).await.0, "delivered");
}

/// With nearby mode on, a certificate that would do for the server is renewed early.
#[tokio::test]
async fn the_certificate_is_kept_fresh() {
    let p = phone(ALICE).await;
    let expires = now_ms() + DAY;
    let new = json!({ "certificate": b64(certificate(ALICE, 1, *p.identity().await.public_key(), expires)), "expires": expires });
    p.more.lock().unwrap().certificate = Some(new.clone());
    p.certified(now_ms() + DAY / 2).await;
    p.online(true).await;
    let cached = || p.with(|i| Ok(i.db.borrow().kv_get_json::<Value>("sender_certificate")?.unwrap()["certificate"].clone()));
    p.core.run(|i| async move { Ok(i.nearby_keep_certificate()) }).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_ne!(cached().await, new["certificate"], "nearby mode is off");
    p.settings(true, NearbyVisibility::Contacts).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(cached().await, new["certificate"]);
}

/// Bob is visible to nobody. Alice, with an app of her own, tries everything that ends a
/// stranger's link: it ends in the same way, and what Bob sends her is the same.
#[tokio::test]
async fn hidden_from_a_contact_who_probes() {
    let (alice, bob) = (phone(ALICE).await, phone(BOB).await);
    bob.knows(&alice).await;
    bob.settings(true, NearbyVisibility::Nobody).await;
    bob.timing(|t| t.stranger = Duration::from_millis(1500)).await;
    let (alice, eve) = (alice.identity().await, IdentityKeyPair::generate(&mut rand::rng()));
    for (who, me, seen) in [("alice", alice, 1), ("eve", eve, 0)] {
        let open = async |n: u32| {
            let mut raw = Raw::open(&bob, &format!("{who}{n}")).await;
            raw.announce(&me, ALICE).await;
            assert_eq!(bob.peers().await.iter().filter(|p| !p.1).count(), seen);
            assert!(raw.frame().await.is_none(), "{who} is told something");
            raw
        };
        // A frame larger than a stranger's.
        let raw = open(1).await;
        raw.say(((wire::MAX_FRAME_STRANGER + 1) as u32).to_be_bytes().to_vec()).await;
        assert_eq!(raw.closed(), vec!["protocol"], "{who}");
        // More bytes at once.
        let raw = open(2).await;
        raw.say([&2000u32.to_be_bytes()[..], &[0; MAX_WAITING_STRANGER]].concat()).await;
        assert_eq!(raw.closed(), vec!["protocol"], "{who}");
        // Too many signs of life: as many are answered.
        let mut raw = open(3).await;
        let pings: Vec<u8> = (0..MAX_FRAMES_STRANGER).flat_map(|_| raw.crypto.ping().unwrap()).collect();
        raw.say(pings).await;
        assert_eq!(raw.closed(), vec!["protocol"], "{who}");
        let mut pongs = 0;
        while raw.hear().await == Some(LinkMessage::Pong) {
            pongs += 1;
        }
        assert_eq!(pongs, MAX_FRAMES_STRANGER - 2, "{who}");
        // The channel of a contact.
        let mut raw = open(4).await;
        raw.tell(PairMessage::NeedKeys).await;
        assert_eq!(raw.closed(), vec!["protocol"], "{who}");
        // Time.
        let raw = open(5).await;
        tokio::time::sleep(Duration::from_millis(1700)).await;
        assert_eq!(raw.closed(), vec!["stranger"], "{who}");
    }
    // Blocking her does not end a link just then.
    let mut raw = Raw::open(&bob, "last").await;
    raw.announce(&alice, ALICE).await;
    bob.with(|i| i.set_blocked(ALICE, true).map(|_| ())).await;
    assert!(raw.closed().is_empty() && raw.frame().await.is_none() && bob.peers().await.is_empty());
}

/// Alice is linked and never answers. What Bob writes to her and to others goes to the server
/// all the same, and so does what he writes over links to others.
#[tokio::test]
async fn a_contact_who_does_not_answer_holds_up_nobody() {
    let (alice, bob, eve) = (phone(ALICE).await, phone(BOB).await, phone(EVE).await);
    bob.knows(&alice).await;
    bob.knows_in(&eve, "e").await;
    bob.session_with(&alice).await;
    bob.session_with(&eve).await;
    bob.settings(true, NearbyVisibility::Contacts).await;
    bob.timing(|t| t.ack = Duration::from_secs(60)).await;
    bob.online(true).await;
    let me = alice.identity().await;
    let mut raw = Raw::open(&bob, "mute").await;
    raw.announce(&me, ALICE).await;
    raw.told().await;
    raw.tell(PairMessage::State { device: 1, online: false, certificate: certificate(ALICE, 1, *me.public_key(), now_ms() + DAY) }).await;
    bob.send("one").await;
    bob.send("two").await;
    bob.send_in("e", "three").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(matches!(raw.told().await, Some(PairMessage::Msg { .. })), "sent to her as well");
    assert!(raw.told().await.is_none(), "one at a time");
    let to: Vec<String> = bob.posted.lock().unwrap().iter().map(|(a, _)| a.clone()).filter(|a| a != BOB).collect();
    assert_eq!(to, vec![ALICE, ALICE, EVE]);
    assert_eq!(bob.count("outbox").await, 0);

    // No server for Bob either: Eve is next to him, and he does not wait for Alice.
    bob.online(false).await;
    let eves = eve.identity().await;
    let mut other = Raw::open(&bob, "eve").await;
    other.announce(&eves, EVE).await;
    other.told().await;
    other.tell(PairMessage::State { device: 1, online: false, certificate: certificate(EVE, 1, *eves.public_key(), now_ms() + DAY) }).await;
    bob.send("four").await;
    let five = bob.send_in("e", "five").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let Some(PairMessage::Msg { n, .. }) = other.told().await else { panic!("nothing for Eve") };
    other.tell(PairMessage::Ack { n }).await;
    assert_eq!(bob.message(&five).await, ("sent".into(), true, "five".into()));
}

/// The connection looks up, but the server does not answer.
#[tokio::test]
async fn a_server_that_fails_counts_as_none() {
    let mut air = Air::new().await;
    air.linked().await;
    air.a.send("a session").await;
    air.settle().await;
    air.a.online(true).await;
    air.a.more.lock().unwrap().down = true;
    air.b.online(true).await;
    air.settle().await;
    let id = air.a.send("still").await;
    air.settle().await;
    assert_eq!(air.b.message(&id).await, ("delivered".into(), true, "still".into()));
}

/// One contact with a key that agrees on nothing does not spoil it for the others.
#[tokio::test]
async fn an_unusable_key_of_one_contact_is_passed_over() {
    let mut air = Air::new().await;
    let mut key = vec![0u8; 33];
    key[0] = 5;
    for p in [&air.a, &air.b] {
        let key = key.clone();
        p.with(move |i| {
            assert!(i.pin_identity(EVE, &key).is_err());
            let db = i.db.borrow();
            db.conn.execute("INSERT INTO identities (account_id, identity_key, first_seen) VALUES (?1, ?2, 0)", params![EVE, key])?;
            db.conn.execute("INSERT INTO contacts (account_id, number, is_contact, updated_at) VALUES (?1, '1234567812345678', 1, 9)", [EVE])?;
            Ok(())
        })
        .await;
    }
    air.linked().await;
}

#[tokio::test]
async fn links_have_limits() {
    let p = phone(ALICE).await;
    p.settings(true, NearbyVisibility::Contacts).await;
    let open = |link: String, outgoing: bool| p.with(move |i| Ok(i.nearby_link_opened(LinkOpenedReq { link_id: link, outgoing })?.accepted));
    // One that said who it is, to no avail, and handshakes that go on.
    let mut done = Raw::open(&p, "done").await;
    let noise = done.crypto.announce(vec![]).unwrap();
    done.say(noise).await;
    for n in 1..MAX_INCOMING {
        assert!(open(format!("in{n}"), false).await);
    }
    assert!(open("in".into(), false).await);
    assert_eq!(done.closed(), vec!["limit"], "the one that is done goes, not the oldest handshake");
    assert!(!open("more".into(), false).await, "a handshake is not cut short");
    // There is room for ours whatever the others do.
    for n in MAX_INCOMING..MAX_LINKS {
        assert!(open(format!("out{n}"), true).await);
    }
    assert!(!open("full".into(), true).await);
    // Handshakes that take too long give way, ours not to theirs.
    p.with(|i| Ok(i.nearby_close_all("test"))).await;
    p.timing(|t| t.stalled = Duration::ZERO).await;
    assert!(open("ours".into(), true).await);
    let mut accepted = 0;
    for n in 0..2 * MAX_OPENED_PER_MINUTE {
        accepted += open(format!("flood{n}"), false).await as usize;
    }
    // Together with those above.
    assert_eq!(accepted + 1 + MAX_INCOMING, MAX_OPENED_PER_MINUTE);
    assert!(p.closed_for("ours").is_empty());
    assert!(open("ours too".into(), true).await, "their number does not count against ours");
    // Too much, or a length that is not allowed.
    for (link, data) in [("ours", vec![0; MAX_WAITING_STRANGER + 1]), ("ours too", vec![255; 4])] {
        p.with(move |i| i.nearby_link_data(LinkDataReq { link_id: link.into(), data: b64(data) })).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(p.closed_for(link), vec!["protocol"]);
    }
}

#[tokio::test]
async fn a_panic_on_a_link_closes_it() {
    let mut air = Air::new().await;
    air.linked().await;
    air.b.with(|i| Ok(i.nearby.panic_next.set(true))).await;
    air.a.send("boom").await;
    air.settle().await;
    assert_eq!(air.b.closed_for("b1"), vec!["protocol"]);
    assert!(air.b.links().await.is_empty());
    air.open(2, true).await;
    air.settle().await;
    assert_eq!(air.b.new_messages(), 1);
}

/// What is remembered of messages that came over a link.
#[tokio::test]
async fn what_is_remembered_is_bounded() {
    let mut air = Air::new().await;
    air.linked().await;
    let id = air.b.send("react to this").await;
    air.settle().await;
    let react = move |n: u32, emoji: &str, sent_at: i64| DataMessage {
        id: uuid(n),
        reaction: Some(ReactionAction { target_id: id.clone(), emoji: Some(emoji.into()) }),
        sent_at,
        ..Default::default()
    };
    air.b
        .core
        .run(move |i| async move {
            let text = |id: &str| DataMessage { id: id.into(), body: Some("x".into()), sent_at: now_ms(), ..Default::default() };
            let rows = |i: &Inner| -> Result<i64> { Ok(i.db.borrow().conn.query_row("SELECT COUNT(*) FROM nearby_seen", [], |r| r.get(0))?) };
            // Ids of any shape are left to the server's path, which drops them.
            for id in ["", "x", &"y".repeat(5000)] {
                assert_eq!(i.nearby_content(ALICE, 1, Content::Data(text(id)), 0).await?, Verdict::Later);
            }
            let mut odd = react(5, "👍", 1);
            odd.reaction.as_mut().unwrap().target_id = "z".repeat(5000);
            assert_eq!(i.nearby_content(ALICE, 1, Content::Data(odd), 0).await?, Verdict::Later);
            assert_eq!(rows(&i)?, 0);

            // A time far ahead holds for five minutes at most.
            let ahead = react(1, "🎉", i64::MAX);
            assert_eq!(i.nearby_content(ALICE, 1, Content::Data(ahead), 0).await?, Verdict::Taken);
            assert!(i.nearby_seen(ALICE, &react(2, "👍", now_ms()))?);
            assert!(!i.nearby_seen(ALICE, &react(3, "👍", now_ms() + MAX_AHEAD_MS + 1000))?);

            // No id of a message is kept, and nothing for longer than the server could bring it.
            let (seen, target): (Vec<u8>, Vec<u8>) =
                i.db.borrow().conn.query_row("SELECT id, target FROM nearby_seen", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
            assert_eq!((seen.len(), target.len()), (32, 32));
            assert_eq!(seen, seen_hash(&uuid(1)));
            i.nearby_prune();
            assert_eq!(rows(&i)?, 1);
            i.db.borrow().conn.execute("UPDATE nearby_seen SET at = ?1", [now_ms() - SEEN_MS - 1000])?;
            i.nearby_prune();
            assert_eq!(rows(&i)?, 0);
            Ok(())
        })
        .await
        .unwrap();
}

/// The server's copy of a message that is here already does not decrypt; the notice about it
/// goes when the copy comes again.
#[tokio::test]
async fn the_notice_of_a_copy_that_failed_goes_away() {
    let mut air = Air::new().await;
    air.linked().await;
    let id = air.a.send("here").await;
    air.settle().await;
    let sent_at = air.a.with(move |i| Ok(i.message_row(&id)?.unwrap())).await;
    air.b
        .core
        .run(move |i| async move {
            let env = Envelope {
                id: "e".into(),
                kind: 2,
                source_account: ALICE.into(),
                source_device: 1,
                destination_device: 1,
                group_id: None,
                timestamp: sent_at.sent_at,
                server_timestamp: now_ms(),
                content: b64([1u8; 60]),
            };
            i.clone().handle_envelope(env).await?;
            let count = |i: &Inner| -> Result<i64> { Ok(i.db.borrow().conn.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))?) };
            assert_eq!(count(&i)?, 2);
            let again = DataMessage { id: sent_at.id, body: Some("here".into()), sent_at: sent_at.sent_at, ..Default::default() };
            i.handle_data(ALICE, 1, again, false, 1).await?;
            assert_eq!(count(&i)?, 1);
            Ok(())
        })
        .await
        .unwrap();
}

/// Visible to nobody: what the app does by itself, or because the contact asked, does not show
/// us; what the user does does.
#[tokio::test]
async fn only_the_user_shows_us() {
    let mut air = Air::new().await;
    air.linked().await;
    let old = air.a.send("before").await;
    air.settle().await;
    air.a.settings(true, NearbyVisibility::Nobody).await;
    air.settle().await;
    air.open(2, false).await;
    air.settle().await;
    let data = |f: fn(&mut DataMessage)| {
        let mut dm = DataMessage { id: uuid(9), sent_at: now_ms(), ..Default::default() };
        f(&mut dm);
        Job::Data { conversation_id: "c".into(), data: dm }
    };
    let id = old.clone();
    let quiet = [
        // A resend, which the contact can ask for: the message was sent before.
        Job::Message { message_id: old.clone() },
        Job::Account { account_id: BOB.into(), content: Content::Receipt { kind: crate::content::ReceiptKind::Read, ids: vec![id] } },
        data(|d| d.screen_capture = Some("screenshot".into())),
        data(|d| d.live_update = Some(crate::content::LiveUpdate { target_id: uuid(1), lat: Some(1.0), lng: Some(1.0), ..Default::default() })),
    ];
    air.a
        .with(move |i| {
            for job in &quiet {
                i.enqueue(job)?;
            }
            i.assistant_send("c", "from the assistant", "reply", None).map(|_| ())
        })
        .await;
    air.settle().await;
    assert!(air.b.peers().await.is_empty());
    assert_eq!(air.a.peers().await, vec![(BOB.to_string(), false, true)]);
    air.a.with(move |i| i.react(&old, Some("👍".into())).map(|_| ())).await;
    air.settle().await;
    assert_eq!(air.b.peers().await, vec![(ALICE.to_string(), true, true)]);
    assert_eq!(air.b.count("reactions").await, 1);
}
