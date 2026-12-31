//! The connection loop against a small server on 127.0.0.1 that can go silent: its sockets stay
//! open and nothing comes over them, as when a phone loses its networks.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Instant;

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::*;
use crate::engine::backup::test_support::{core, sign_in, Events};
use crate::engine::Core;
use crate::model::AccountInfo;

#[derive(Default)]
struct Server {
    /// Answers nothing anymore, neither pings nor requests; the connections stay.
    silent: AtomicBool,
    /// WebSockets opened so far.
    sockets: AtomicUsize,
    /// Pings that arrived.
    pings: AtomicUsize,
    /// The answer to the next ping arrives in pieces, slowly.
    slow: AtomicBool,
}

/// While `slow`, writes 4 bytes every 100 ms.
struct Slow {
    sock: tokio::net::TcpStream,
    slow: Arc<AtomicBool>,
    wait: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl AsyncRead for Slow {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.sock).poll_read(cx, buf)
    }
}

impl AsyncWrite for Slow {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        if !self.slow.load(Ordering::SeqCst) {
            return Pin::new(&mut self.sock).poll_write(cx, data);
        }
        let wait = self.wait.get_or_insert_with(|| Box::pin(tokio::time::sleep(Duration::from_millis(100))));
        std::task::ready!(wait.as_mut().poll(cx));
        self.wait = None;
        Pin::new(&mut self.sock).poll_write(cx, &data[..data.len().min(4)])
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.sock).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.sock).poll_shutdown(cx)
    }
}

async fn serve(server: Arc<Server>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            let server = server.clone();
            tokio::spawn(async move {
                let mut head = [0u8; 64];
                let n = sock.peek(&mut head).await.unwrap_or(0);
                if !head[..n].starts_with(b"GET /v1/ws") || server.silent.load(Ordering::SeqCst) {
                    // Requests are never answered.
                    return std::future::pending().await;
                }
                let slow = Arc::new(AtomicBool::new(false));
                let mut ws = tokio_tungstenite::accept_async(Slow { sock, slow: slow.clone(), wait: None }).await.unwrap();
                server.sockets.fetch_add(1, Ordering::SeqCst);
                ws.send(WsMessage::Text(json!({ "type": "queue_empty" }).to_string().into())).await.unwrap();
                while let Some(Ok(m)) = ws.next().await {
                    if !m.to_text().is_ok_and(|t| t.contains("\"ping\"")) {
                        continue;
                    }
                    server.pings.fetch_add(1, Ordering::SeqCst);
                    slow.store(server.slow.load(Ordering::SeqCst), Ordering::SeqCst);
                    if !server.silent.load(Ordering::SeqCst) {
                        ws.send(WsMessage::Text(json!({ "type": "pong" }).to_string().into())).await.unwrap();
                    }
                }
            });
        }
    });
    url
}

struct Client {
    core: Core,
    events: Arc<Events>,
    server: Arc<Server>,
    _dir: tempfile::TempDir,
}

impl Client {
    async fn start(timing: Timing) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(Server::default());
        let url = serve(server.clone()).await;
        let (core, events) = core(dir.path());
        core.run(move |i| async move {
            sign_in(&i)?;
            let account: AccountInfo = i.db.borrow().kv_get_json("account")?.unwrap();
            i.db.borrow().kv_set_json("account", &AccountInfo { server_url: url, ..account })?;
            i.load_session()?;
            i.net_timing.set(timing);
            crate::platform::rt::spawn_local(i.clone().connection_loop());
            Ok(())
        })
        .await
        .unwrap();
        let c = Self { core, events, server, _dir: dir };
        c.reaches("online", Duration::from_secs(5)).await;
        c
    }

    async fn network(&self, available: bool) {
        self.core.run(move |i| async move { i.set_network_available(available); Ok(()) }).await.unwrap();
    }

    fn state(&self) -> String {
        self.events.named("connection").last().and_then(Value::as_str).unwrap_or_default().to_string()
    }

    /// How long it took until the state was `state`.
    async fn reaches(&self, state: &str, within: Duration) -> Duration {
        let from = Instant::now();
        while self.state() != state {
            assert!(from.elapsed() < within, "still {:?} after {within:?}", self.state());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        from.elapsed()
    }
}

/// Short enough for a test, in the order of the real ones.
fn timing(ping: u64, pong: u64) -> Timing {
    let ms = Duration::from_millis;
    Timing { ping: ms(ping), pong: ms(pong), probe: ms(300), token_check: ms(300), no_network: Duration::from_secs(60) }
}

const SOON: Duration = Duration::from_secs(3);
/// What must not take a moment is given this much on a busy machine.
const AT_ONCE: Duration = Duration::from_millis(250);

#[tokio::test]
async fn a_server_gone_silent_is_noticed() {
    let c = Client::start(Timing { token_check: Duration::from_secs(4), ..timing(300, 300) }).await;
    c.server.silent.store(true, Ordering::SeqCst);
    // The state does not wait for the question about the token, which nobody answers either.
    let took = c.reaches("offline", SOON).await;
    assert!(took >= Duration::from_millis(250), "{took:?}");
    c.server.silent.store(false, Ordering::SeqCst);
    c.reaches("online", Duration::from_secs(10)).await;
    assert!(c.server.sockets.load(Ordering::SeqCst) >= 2);
}

/// Other things that wake the loop used to start the wait for an answer again.
#[tokio::test]
async fn what_happens_meanwhile_does_not_put_the_end_off() {
    let c = Client::start(timing(300, 400)).await;
    c.server.silent.store(true, Ordering::SeqCst);
    let core = c.core.clone();
    let busy = tokio::spawn(async move {
        loop {
            core.run(|i| async move { i.set_background(true); i.bg_deadline.set(None); Ok(()) }).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    c.reaches("offline", SOON).await;
    busy.abort();
}

#[tokio::test]
async fn a_server_that_answers_stays_connected() {
    let c = Client::start(timing(50, 400)).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(c.state(), "online");
    assert_eq!(c.server.sockets.load(Ordering::SeqCst), 1);
    assert!(c.server.pings.load(Ordering::SeqCst) >= 5);
}

/// A frame that takes longer than the wait for an answer, but keeps arriving.
#[tokio::test]
async fn a_slow_answer_is_not_silence() {
    let c = Client::start(timing(600, 250)).await;
    c.server.slow.store(true, Ordering::SeqCst);
    // {"type":"pong"} and its header: 5 pieces, about 500 ms.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(c.state(), "online");
    assert_eq!(c.server.sockets.load(Ordering::SeqCst), 1);
    assert!(c.server.pings.load(Ordering::SeqCst) >= 2);
}

/// The real times: an answer is waited for long enough on a slow network, and a dead connection
/// is noticed within 40 s.
#[test]
fn the_times() {
    let t = Timing::default();
    assert!(t.pong >= Duration::from_secs(10) && t.pong < t.ping);
    assert!(t.ping + t.pong <= Duration::from_secs(40));
}

#[tokio::test]
async fn no_network_is_offline_at_once_and_its_return_connects_at_once() {
    let c = Client::start(timing(60_000, 60_000)).await;
    // The server still answers: only the system's word counts.
    c.network(false).await;
    assert_eq!(c.state(), "offline");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(c.state(), "offline");
    assert_eq!(c.server.sockets.load(Ordering::SeqCst), 1, "not tried again right away");
    assert!(!c.core.run(|i| async move { Ok(i.ws_send(json!({}))) }).await.unwrap(), "the socket is dropped");
    // Said twice: nothing new.
    c.network(false).await;
    c.network(true).await;
    c.reaches("online", AT_ONCE).await;
    assert_eq!(c.server.sockets.load(Ordering::SeqCst), 2);
}

/// Gone and back before the loop looked: the old socket may belong to the network that went.
#[tokio::test]
async fn a_network_gone_for_a_moment_makes_a_new_socket() {
    let c = Client::start(timing(60_000, 60_000)).await;
    c.core.run(|i| async move { i.set_network_available(false); i.set_network_available(true); Ok(()) }).await.unwrap();
    c.reaches("online", SOON).await;
    assert_eq!(c.server.sockets.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn another_network_checks_the_open_socket() {
    let c = Client::start(timing(60_000, 60_000)).await;
    c.network(true).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!((c.server.pings.load(Ordering::SeqCst), c.server.sockets.load(Ordering::SeqCst)), (1, 1), "it lives: kept");
    assert_eq!(c.state(), "online");
    c.server.silent.store(true, Ordering::SeqCst);
    c.network(true).await;
    c.reaches("offline", SOON).await;
}

/// The system may be wrong: a try that gets through counts.
#[tokio::test]
async fn a_connection_made_without_a_network_counts() {
    let c = Client::start(Timing { no_network: Duration::from_millis(200), ..timing(60_000, 60_000) }).await;
    let before = c.events.named("connection").len();
    c.network(false).await;
    c.reaches("online", SOON).await;
    // Offline until then, not "connecting" at every try.
    let states: Vec<_> = c.events.named("connection")[before..].iter().map(|v| v.as_str().unwrap().to_string()).collect();
    assert_eq!(states, ["offline", "online"]);
    assert!(!c.core.run(|i| async move { Ok(i.network.down.get()) }).await.unwrap());
}
