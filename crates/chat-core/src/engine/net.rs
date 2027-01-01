//! WebSocket connection, reconnection, presence and server events.

use std::cell::Cell;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::time::Duration;

use futures_util::{FutureExt, SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{mpsc, watch};
#[cfg(target_arch = "wasm32")]
use crate::platform::web::ws::WsMessage;
#[cfg(not(target_arch = "wasm32"))]
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
#[cfg(not(target_arch = "wasm32"))]
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::Inner;
use crate::api::Envelope;
use crate::crypto::b64;
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::Presence;
use crate::proxy::Cut;
#[cfg(not(target_arch = "wasm32"))]
use crate::proxy::{connect_ws, WsError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnState {
    Connecting,
    Online,
    Offline,
    /// The user's proxy is on (crate::proxy) and does not answer, does not accept the user name
    /// and password, or does not get through to the server. The names are those of the errors.
    #[serde(rename = "proxy_unreachable")]
    ProxyUnreachable,
    #[serde(rename = "proxy_auth_failed")]
    ProxyAuthFailed,
    #[serde(rename = "proxy_server_unreachable")]
    ProxyServerUnreachable,
}

impl ConnState {
    /// The state after a connection failed with `e`.
    fn after(e: &CoreError) -> Self {
        match e.code {
            ErrorCode::ProxyUnreachable => Self::ProxyUnreachable,
            ErrorCode::ProxyAuthFailed => Self::ProxyAuthFailed,
            ErrorCode::ProxyServerUnreachable => Self::ProxyServerUnreachable,
            _ => Self::Offline,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ServerFrame {
    Envelope { envelope: Envelope },
    QueueEmpty,
    Presence { account_id: String, online: bool, last_seen: Option<i64> },
    Event { event: ServerEvent },
    Pong,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ServerEvent {
    DevicesChanged,
    /// A password login waits for approval (or one was answered on another device).
    LoginRequest,
    KeysLow,
    GroupUpdated { group_id: String, revision: i64 },
    AccountDeleted,
    /// The operator published a notice for us or for everyone (engine/operator.rs).
    OperatorNotice,
    /// The public stories changed, or who may post them (engine/public_stories.rs).
    PublicStories,
    /// The chat with a bot was started or stopped on another of our devices (engine/bots.rs).
    BotChat { bot_id: String, state: String },
    /// A bot we talked to was deleted.
    BotDeleted { bot_id: String },
    /// Our phone number was confirmed by the code we sent from it (engine/phone_confirm.rs).
    PhoneConfirmed { phone: String },
    /// Our phone number was confirmed by another account (engine/security.rs).
    PhoneMoved,
    #[serde(other)]
    Unknown,
}

/// How long the socket stays open after the app goes to the background (a quick app switch
/// keeps it), after a push, and after the last message received in the background.
const BG_GRACE: Duration = Duration::from_secs(30);
const BG_PUSH_WINDOW: Duration = Duration::from_secs(20);
const BG_MESSAGE_WINDOW: Duration = Duration::from_secs(10);
/// While connected, how often the server is asked what it offers: an operator's change (stories
/// turned on or off, the attachment limit) reaches a running app within this time.
const SERVER_INFO_EVERY_MS: i64 = 15 * 60 * 1000;
/// The same after an attempt that failed.
const SERVER_INFO_RETRY_MS: i64 = 60 * 1000;
/// Bound on the WebSocket handshake (TCP connect, TLS and upgrade together).
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// How a connection that died without a word is noticed. A phone that loses its networks gets
/// no error on an open socket: only an answer that does not come tells. Tests shorten these.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timing {
    /// Between two pings.
    ping: Duration,
    /// How long after a ping something must have arrived. A packet lost on a poor mobile network
    /// is sent again after about 1, 3 and 7 s: three losses in a row still make it in time.
    pong: Duration,
    /// The same when there is a reason to doubt the socket (a push, back from the background, a
    /// change of network).
    probe: Duration,
    /// How long the server is asked whether the token still counts after a socket ended.
    token_check: Duration,
    /// How often connecting is tried while the system says that there is no network: it may be
    /// wrong, and a try without a network fails at once.
    no_network: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            ping: Duration::from_secs(25),
            pong: Duration::from_secs(15),
            probe: Duration::from_secs(5),
            token_check: Duration::from_secs(10),
            no_network: Duration::from_secs(60),
        }
    }
}

/// What the system says about the phone's networks (`set_network_available`).
pub(crate) struct Network {
    /// There is none.
    down: Cell<bool>,
    /// Counts the times it went away or came back.
    changes: watch::Sender<u64>,
}

impl Default for Network {
    fn default() -> Self {
        Self { down: Cell::new(false), changes: watch::channel(0).0 }
    }
}

enum SocketEnd {
    Closed,
    /// Closed on purpose: the app is in the background (no reconnect until a push or resume).
    Suspended,
    /// The proxy setting changed: connect again, the new way.
    Rerouted,
    /// The phone's networks went away or came back.
    NetworkChanged,
    Unauthorized,
    AccountDeleted,
}

/// What a desktop app tells the server about its system on the delivery socket (`?os=`):
/// one of three words, for the operator's statistics per platform. Nothing on a phone (its
/// platform already says Android or iOS) and nothing on a system outside the list.
fn desktop_os(platform: &str) -> Option<&'static str> {
    desktop_os_of(platform, std::env::consts::OS)
}

fn desktop_os_of(platform: &str, os: &str) -> Option<&'static str> {
    if platform != "desktop" {
        return None;
    }
    ["windows", "macos", "linux"].into_iter().find(|k| *k == os)
}

impl Inner {
    pub fn set_conn_state(&self, state: ConnState) {
        if self.conn_state.get() != state {
            self.conn_state.set(state);
            self.emit("connection", &state);
            self.nearby_connection_changed();
        }
    }

    /// A push arrived (mobile): connect now if offline, or make sure the open socket still
    /// works, so the waiting envelopes are fetched promptly.
    pub fn push_wake(&self) {
        self.extend_background(BG_PUSH_WINDOW);
        self.net_wake.notify_one();
    }

    /// Mobile: the app went to the background without a call in progress (true) or came back
    /// (false). In the background the socket (and its ping every 25 s, which keeps the phone's
    /// radio awake) closes after BG_GRACE; pushes then bring the waiting messages.
    pub fn set_background(&self, background: bool) {
        if background {
            if self.bg_deadline.get().is_none() {
                self.bg_deadline.set(Some(crate::platform::rt::Instant::now() + BG_GRACE));
            }
        } else {
            self.bg_deadline.set(None);
            self.net_wake.notify_one();
        }
        self.bg_changed.notify_one();
    }

    /// The system says whether the phone has a network. Without one the socket is dropped and the
    /// state is offline at once; when one is back, connecting starts right away. `true` while
    /// there already was one: another network took over, so the open socket is checked.
    pub fn set_network_available(&self, available: bool) {
        if self.network.down.replace(!available) == available {
            self.network.changes.send_modify(|n| *n += 1);
            if !available {
                // Not left to the connection loop: it may be busy with an envelope.
                self.set_conn_state(ConnState::Offline);
            }
        } else if available {
            self.net_wake.notify_one();
        }
    }

    /// The user is at this device (`true`: input on the desktop, app in the foreground on a
    /// phone) or away since `since` (ms; now when absent). The server shows the account online
    /// only while one of its devices is active; reconnecting while away stays away.
    pub fn set_presence_active(&self, active: bool, since: Option<i64>) {
        let away = (!active).then(|| since.unwrap_or_else(crate::util::now_ms));
        if self.away_since.get().is_some() == away.is_some() {
            return;
        }
        self.away_since.set(away);
        self.ws_send(json!({ "type": "presence_state", "active": active, "since": away }));
    }

    /// In the background, keeps the socket open at least `window` from now.
    fn extend_background(&self, window: Duration) {
        if let Some(d) = self.bg_deadline.get() {
            self.bg_deadline.set(Some(d.max(crate::platform::rt::Instant::now() + window)));
            self.bg_changed.notify_one();
        }
    }

    /// True while in the background past the deadline: the socket must stay closed.
    fn suspended(&self) -> bool {
        self.bg_deadline.get().is_some_and(|d| crate::platform::rt::Instant::now() >= d)
    }

    /// Sends a JSON frame on the socket if connected. Returns false when offline.
    pub fn ws_send(&self, frame: serde_json::Value) -> bool {
        match self.ws_out.borrow().as_ref() {
            Some(tx) => tx.send(frame.to_string()).is_ok(),
            None => false,
        }
    }

    pub(super) async fn connection_loop(self: Rc<Self>) {
        let mut backoff = Duration::from_secs(1);
        loop {
            if self.suspended() {
                // Background: stay offline until a push (net_wake) or the app comes back.
                *self.ws_out.borrow_mut() = None;
                self.set_conn_state(ConnState::Offline);
                tokio::select! {
                    _ = self.net_wake.notified() => {}
                    _ = self.bg_changed.notified() => {}
                }
                backoff = Duration::from_secs(1);
                continue;
            }
            let mut network = self.network.changes.subscribe();
            // Without a network a try is only made in case the system is wrong: still offline.
            if !self.network.down.get() {
                self.set_conn_state(ConnState::Connecting);
            }
            let started = crate::platform::rt::Instant::now();
            let cut = Cut::new();
            let mut after = ConnState::Offline;
            match self.clone().run_socket(&cut, &mut network).await {
                Ok(SocketEnd::Closed) => {}
                Ok(SocketEnd::Rerouted) => {
                    backoff = Duration::from_secs(1);
                    continue;
                }
                Ok(SocketEnd::NetworkChanged) => {
                    backoff = Duration::from_secs(1);
                    if !self.network.down.get() {
                        continue;
                    }
                }
                Ok(SocketEnd::Suspended) => continue,
                Ok(SocketEnd::AccountDeleted) => {
                    let _ = self.wipe_local("account_deleted");
                    return;
                }
                Ok(SocketEnd::Unauthorized) => {
                    // The token was revoked: this device was unlinked (or the account deleted).
                    let _ = self.wipe_local("device_removed");
                    return;
                }
                Err(e) => {
                    log::warn!("websocket: {e}");
                    after = ConnState::after(&e);
                }
            }
            *self.ws_out.borrow_mut() = None;
            let down = self.network.down.get();
            self.set_conn_state(if down { ConnState::Offline } else { after });
            if started.elapsed() > Duration::from_secs(30) {
                backoff = Duration::from_secs(1);
            }
            tokio::select! {
                _ = crate::platform::rt::sleep(if down { self.net_timing.get().no_network } else { backoff }) => {
                    backoff = (backoff * 2).min(Duration::from_secs(60));
                }
                // A push arrived: messages wait on the server, try right away.
                _ = self.net_wake.notified() => backoff = Duration::from_secs(1),
                _ = self.bg_changed.notified(), if self.suspended() => {}
                _ = cut.changed() => backoff = Duration::from_secs(1),
                _ = network.changed() => backoff = Duration::from_secs(1),
            }
        }
    }

    /// Whether the server says that our token no longer counts; no answer in time is a no
    /// (connecting again tells as well).
    async fn token_revoked(&self) -> bool {
        let Ok(s) = self.session() else { return false };
        let asked = crate::platform::rt::timeout(self.net_timing.get().token_check, s.api.get::<serde_json::Value>("/v1/account")).await;
        matches!(asked, Ok(Err(e)) if e.code == ErrorCode::Unauthorized)
    }

    async fn run_socket(self: Rc<Self>, cut: &Cut, network: &mut watch::Receiver<u64>) -> Result<SocketEnd> {
        let s = self.session()?;
        let mut url = s.api.ws_url();
        if self.away_since.get().is_some() {
            // Connecting while away: the server does not show the account online meanwhile.
            url.push_str("?active=0");
        }
        if let Some(os) = desktop_os(&self.platform) {
            // The operator's statistics per platform: mobile devices are told apart by their
            // platform, a desktop adds which system it runs on. Just the word, no version.
            url.push_str(if url.contains('?') { "&os=" } else { "?os=" });
            url.push_str(os);
        }
        #[cfg(not(target_arch = "wasm32"))]
        let (mut sink, mut stream, read) = {
            let mut req = url
                .into_client_request()
                .map_err(|e| CoreError::network(e.to_string()))?;
            let token = s.api.token().unwrap_or_default().to_string();
            req.headers_mut().insert(
                "Authorization",
                format!("Bearer {token}").parse().map_err(|_| CoreError::internal("bad token"))?,
            );
            let (ws, read) = tokio::select! {
                _ = cut.changed() => return Ok(SocketEnd::Rerouted),
                _ = network.changed() => return Ok(SocketEnd::NetworkChanged),
                r = connect_ws(req, WS_CONNECT_TIMEOUT) => match r {
                    Ok(ws) => ws,
                    Err(WsError::Status(401)) => return Ok(SocketEnd::Unauthorized),
                    Err(WsError::Status(n)) => return Err(CoreError::network(format!("HTTP error: {n}"))),
                    Err(WsError::Failed(e)) => return Err(e),
                },
            };
            let (sink, stream) = ws.split();
            (sink, stream, read)
        };
        // The bytes that arrived so far; a browser only tells of whole frames.
        #[cfg(not(target_arch = "wasm32"))]
        let read = move || read.load(std::sync::atomic::Ordering::Relaxed);
        #[cfg(target_arch = "wasm32")]
        let read = || 0u64;
        // A browser cannot set headers on a WebSocket: the token goes in the query (accepted
        // on /v1/ws only), and a failure says nothing about why (platform/web/ws.rs).
        #[cfg(target_arch = "wasm32")]
        let (mut sink, mut stream) = {
            let token: String = url::form_urlencoded::byte_serialize(s.api.token().unwrap_or_default().as_bytes()).collect();
            let url = format!("{url}{}token={token}", if url.contains('?') { "&" } else { "?" });
            match crate::platform::web::ws::connect(&url, WS_CONNECT_TIMEOUT).await {
                Ok(halves) => halves,
                Err(e) => {
                    if self.token_revoked().await {
                        return Ok(SocketEnd::Unauthorized);
                    }
                    return Err(CoreError::network(e));
                }
            }
        };
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        *self.ws_out.borrow_mut() = Some(tx.clone());

        let writer = crate::platform::rt::spawn_local(async move {
            while let Some(frame) = rx.recv().await {
                if sink.send(WsMessage::Text(frame.into())).await.is_err() {
                    break;
                }
            }
            // The loop below learns that nothing can be sent anymore (closing may hang).
            drop(rx);
            let _ = sink.close().await;
        });
        let server_info = crate::platform::rt::spawn_local(self.clone().server_info_loop());
        self.send_presence_subscription();

        let mut end = SocketEnd::Closed;
        let timing = self.net_timing.get();
        let now = crate::platform::rt::Instant::now;
        let ping = json!({ "type": "ping" }).to_string();
        let mut ping_at = now() + timing.ping;
        // Something must arrive by then, or the socket is dead: set by a ping, cleared by whatever
        // arrives. A moment in time, so that nothing else that wakes this loop puts it off. After
        // the phone slept a ping goes out first: the time asleep does not count as silence.
        let mut answer_by: Option<crate::platform::rt::Instant> = None;
        let mut writable = true;
        // The bytes that had arrived when the wait began.
        let mut read_before = 0;
        loop {
            let limit = answer_by.map_or(Duration::MAX, |d| d.saturating_duration_since(now()));
            let bg_close = self.bg_deadline.get();
            let next = tokio::select! {
                n = async {
                    if limit == Duration::MAX { Ok(stream.next().await) } else { crate::platform::rt::timeout(limit, stream.next()).await }
                } => n,
                _ = crate::platform::rt::sleep_until(ping_at) => {
                    ping_at = now() + timing.ping;
                    let _ = tx.send(ping.clone());
                    if answer_by.is_none() {
                        answer_by = Some(now() + timing.pong);
                        read_before = read();
                    }
                    continue;
                }
                // Writing failed. What the server still had to say (why it closed) is read first.
                _ = tx.closed(), if writable => {
                    writable = false;
                    answer_by = Some(answer_by.map_or(now() + timing.probe, |d| d.min(now() + timing.probe)));
                    continue;
                }
                _ = network.changed() => {
                    end = SocketEnd::NetworkChanged;
                    break;
                }
                // Background deadline reached (it may move: pushes and messages extend it).
                _ = async { crate::platform::rt::sleep_until(bg_close.unwrap()).await }, if bg_close.is_some() => {
                    if self.suspended() {
                        end = SocketEnd::Suspended;
                        break;
                    }
                    continue;
                }
                _ = self.bg_changed.notified() => continue,
                _ = cut.changed() => {
                    end = SocketEnd::Rerouted;
                    break;
                }
                _ = self.net_wake.notified() => {
                    // The server pushed because it could not reach this socket: a phone that
                    // slept may hold a dead connection. Without an answer soon, reconnect.
                    let by = now() + timing.probe;
                    if answer_by.is_none_or(|d| d > by) {
                        let _ = tx.send(ping.clone());
                        answer_by = Some(by);
                        read_before = read();
                    }
                    continue;
                }
            };
            // A large envelope is still arriving over a slow network: not silence.
            if next.is_err() && writable && read() != read_before {
                read_before = read();
                answer_by = Some(now() + timing.pong);
                continue;
            }
            if writable {
                answer_by = None;
            }
            let msg = match next {
                Ok(Some(Ok(m))) => m,
                Ok(Some(Err(e))) => {
                    log::info!("websocket read error: {e}");
                    break;
                }
                Ok(None) => break,
                Err(_) => {
                    log::info!("websocket: the server went silent");
                    break;
                }
            };
            let text = match msg {
                WsMessage::Text(t) => t.to_string(),
                WsMessage::Close(_) => break,
                _ => continue,
            };
            let frame: ServerFrame = match serde_json::from_str(&text) {
                Ok(f) => f,
                Err(e) => {
                    log::warn!("unknown frame: {e}");
                    continue;
                }
            };
            match frame {
                ServerFrame::Envelope { envelope } => {
                    self.extend_background(BG_MESSAGE_WINDOW);
                    let id = envelope.id.clone();
                    // A panic while handling one envelope must not end this loop (it is started
                    // once per session): the envelope is dropped and acknowledged, so the same
                    // bytes cannot take the connection down again at every start.
                    let handled = AssertUnwindSafe(self.clone().handle_envelope(envelope)).catch_unwind().await;
                    match handled {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => {
                            log::warn!("envelope {id}: {e}");
                            if e.is_network() {
                                // Keep it queued on the server; it will be redelivered.
                                continue;
                            }
                        }
                        Err(_) => log::error!("envelope {id}: panic while handling it; dropped"),
                    }
                    self.ws_send(json!({ "type": "ack", "id": id }));
                }
                ServerFrame::QueueEmpty => {
                    if network.has_changed().unwrap_or(false) {
                        end = SocketEnd::NetworkChanged;
                        break;
                    }
                    // Connected although the system says that there is no network: it is wrong.
                    self.network.down.set(false);
                    self.set_conn_state(ConnState::Online);
                    self.wake_no_device_jobs(None);
                    self.outbox_notify.notify_one();
                    self.resume_downloads();
                    self.vault_notify.notify_one();
                    // Devices added or logins waiting while we were offline.
                    self.spawn_device_check();
                    self.spawn_login_requests_refresh();
                    // Notices published while we were offline, and those read meanwhile.
                    self.notice_reads_refused.set(false);
                    self.spawn_notices_fetch();
                    self.spawn_public_stories_refresh();
                    // Bots started or stopped on our other devices meanwhile.
                    self.spawn_bot_chats_sync();
                    let me = self.clone();
                    crate::platform::rt::spawn_local(async move {
                        // How the server wants calls: relayed or not, and the operator's rules.
                        if let Err(e) = me.refresh_server_call_settings().await {
                            log::warn!("call settings of the server: {e}");
                        }
                        if let Err(e) = me.refresh_keys().await {
                            log::warn!("key refresh: {e}");
                        }
                        me.nearby_keep_certificate();
                        me.sync_all_groups().await;
                    });
                }
                ServerFrame::Presence { account_id, online, last_seen } => {
                    if online {
                        // A peer we could not reach (no device) may be back.
                        self.wake_no_device_jobs(Some(&account_id));
                    }
                    self.emit("presence", &Presence { account_id, online, last_seen });
                }
                ServerFrame::Event { event } => match event {
                    ServerEvent::DevicesChanged => {
                        self.no_other_devices.set(false);
                        self.wake_no_device_jobs(None);
                        self.emit("devices_changed", &serde_json::Value::Null);
                        self.spawn_device_check();
                    }
                    ServerEvent::LoginRequest => self.spawn_login_requests_refresh(),
                    ServerEvent::KeysLow => {
                        let me = self.clone();
                        crate::platform::rt::spawn_local(async move {
                            let _ = me.refresh_keys().await;
                        });
                    }
                    ServerEvent::GroupUpdated { group_id, revision } => {
                        let me = self.clone();
                        crate::platform::rt::spawn_local(async move {
                            if let Err(e) = me.sync_group(&group_id, Some(revision)).await {
                                log::warn!("group sync {group_id}: {e}");
                            }
                        });
                    }
                    ServerEvent::OperatorNotice => self.spawn_notices_fetch(),
                    ServerEvent::PublicStories => self.public_stories_announced(),
                    ServerEvent::BotChat { bot_id, state } => self.on_bot_chat_event(bot_id, state),
                    ServerEvent::BotDeleted { bot_id } => self.on_bot_deleted_event(&bot_id),
                    ServerEvent::PhoneMoved => self.spawn_device_check(),
                    ServerEvent::PhoneConfirmed { phone } => self.emit("phone_confirmed", &serde_json::json!({ "phone": phone })),
                    ServerEvent::AccountDeleted => {
                        end = SocketEnd::AccountDeleted;
                        break;
                    }
                    ServerEvent::Unknown => {}
                },
                ServerFrame::Pong => {}
            }
        }
        server_info.abort();
        *self.ws_out.borrow_mut() = None;
        writer.abort();
        if matches!(end, SocketEnd::Closed) {
            // Said before the question below, which without a network waits for its whole time.
            self.set_conn_state(ConnState::Offline);
            // Distinguish a revoked token from a network drop.
            tokio::select! {
                revoked = self.token_revoked() => if revoked {
                    return Ok(SocketEnd::Unauthorized);
                },
                _ = network.changed() => return Ok(SocketEnd::NetworkChanged),
            }
        }
        Ok(end)
    }

    /// Asks the server what it offers and keeps what the engine goes by.
    pub(super) async fn read_server_info(&self) -> Result<crate::api::ServerInfoDto> {
        let info = self.session()?.api.info().await?;
        {
            let db = self.db.borrow();
            db.kv_set_json("max_attachment_bytes", &info.max_attachment_bytes)?;
            db.kv_set_json("attachment_resumable", &info.attachment_resumable)?;
            db.kv_set_json("call_stats_version", &info.call_stats_version)?;
        }
        self.note_server_call_settings(&info)?;
        self.note_story_features(info.public_stories, info.story_reports)?;
        self.note_stories_supported(info.stories_enabled)?;
        self.server_info_at.set(crate::util::now_ms());
        Ok(info)
    }

    /// Runs while the socket is open: reads the server's info again when the last answer is old,
    /// right after connecting too. A phone that connects for every push does not ask each time.
    async fn server_info_loop(self: Rc<Self>) {
        loop {
            let mut wait = server_info_wait(self.server_info_at.get(), crate::util::now_ms());
            if wait == 0 {
                wait = match self.read_server_info().await {
                    Ok(_) => {
                        self.spawn_public_stories_refresh();
                        SERVER_INFO_EVERY_MS
                    }
                    Err(e) => {
                        log::info!("server info: {e}");
                        SERVER_INFO_RETRY_MS
                    }
                };
            }
            crate::platform::rt::sleep(Duration::from_millis(wait as u64)).await;
        }
    }

    /// (Re)subscribes to presence of accepted direct-chat peers (not message requests) plus
    /// explicitly watched accounts. The server shows an account's presence only to holders of
    /// its access key, derived from the profile key it shares with accepted chats only (see
    /// engine/requests.rs): accounts whose key we do not have are left out.
    pub fn send_presence_subscription(&self) {
        let peers: Vec<String> = self
            .db
            .borrow()
            .conn
            .prepare("SELECT peer_account_id FROM conversations WHERE peer_account_id IS NOT NULL ORDER BY updated_at DESC LIMIT 900")
            .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
            .unwrap_or_default();
        let mut ids: Vec<String> = peers.into_iter().filter(|p| self.trusts_account(p) && !self.is_bot(p)).collect();
        for id in self.presence_watch.borrow().iter() {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        ids.truncate(1000);
        let subscriptions: Vec<serde_json::Value> = ids
            .iter()
            .filter_map(|id| self.peer_access_key(id).map(|k| json!({ "account_id": id, "access_key": b64(k) })))
            .collect();
        self.ws_send(json!({ "type": "presence_subscribe", "subscriptions": subscriptions }));
    }

    pub fn watch_presence(&self, ids: Vec<String>) {
        {
            let mut w = self.presence_watch.borrow_mut();
            for id in ids {
                w.insert(id);
            }
        }
        self.send_presence_subscription();
    }

    pub(super) async fn maintenance_loop(self: Rc<Self>) {
        loop {
            self.nearby_prune();
            crate::platform::rt::sleep(Duration::from_secs(6 * 3600)).await;
            self.nearby_keep_certificate();
            if let Err(e) = self.refresh_keys().await {
                log::warn!("key refresh: {e}");
            }
            self.refresh_stale_profiles().await;
        }
    }
}

/// How long until the server's info is asked for again (ms). A clock set back since asks now.
fn server_info_wait(read_at: i64, now: i64) -> i64 {
    match now - read_at {
        age if (0..SERVER_INFO_EVERY_MS).contains(&age) => SERVER_INFO_EVERY_MS - age,
        _ => 0,
    }
}

#[cfg(test)]
#[path = "net_tests.rs"]
mod tests;

#[cfg(test)]
mod os_tests {
    use super::*;

    #[test]
    fn the_servers_info_is_read_again_when_old() {
        let now = 1_700_000_000_000;
        assert_eq!(server_info_wait(0, now), 0, "never read");
        assert_eq!(server_info_wait(now, now), SERVER_INFO_EVERY_MS);
        assert_eq!(server_info_wait(now - 60_000, now), SERVER_INFO_EVERY_MS - 60_000);
        assert_eq!(server_info_wait(now - SERVER_INFO_EVERY_MS, now), 0);
        assert_eq!(server_info_wait(now + 5, now), 0, "the clock went back");
    }

    #[test]
    fn only_a_desktop_names_its_system_and_only_in_one_word() {
        assert_eq!(desktop_os_of("desktop", "linux"), Some("linux"));
        assert_eq!(desktop_os_of("desktop", "macos"), Some("macos"));
        assert_eq!(desktop_os_of("desktop", "windows"), Some("windows"));
        assert_eq!(desktop_os_of("desktop", "freebsd"), None);
        for platform in ["android", "ios", "web", "cli", "test"] {
            assert_eq!(desktop_os_of(platform, "linux"), None, "{platform}");
        }
    }
}
