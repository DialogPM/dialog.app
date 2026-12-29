//! WebSocket connection, reconnection, presence and server events.

use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::time::Duration;

use futures_util::{FutureExt, SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::mpsc;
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

enum SocketEnd {
    Closed,
    /// Closed on purpose: the app is in the background (no reconnect until a push or resume).
    Suspended,
    /// The proxy setting changed: connect again, the new way.
    Rerouted,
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
            self.set_conn_state(ConnState::Connecting);
            let started = crate::platform::rt::Instant::now();
            let cut = Cut::new();
            let mut after = ConnState::Offline;
            match self.clone().run_socket(&cut).await {
                Ok(SocketEnd::Closed) => {}
                Ok(SocketEnd::Rerouted) => {
                    backoff = Duration::from_secs(1);
                    continue;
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
            self.set_conn_state(after);
            if started.elapsed() > Duration::from_secs(30) {
                backoff = Duration::from_secs(1);
            }
            tokio::select! {
                _ = crate::platform::rt::sleep(backoff) => {
                    backoff = (backoff * 2).min(Duration::from_secs(60));
                }
                // A push arrived: messages wait on the server, try right away.
                _ = self.net_wake.notified() => backoff = Duration::from_secs(1),
                _ = self.bg_changed.notified(), if self.suspended() => {}
                _ = cut.changed() => backoff = Duration::from_secs(1),
            }
        }
    }

    async fn run_socket(self: Rc<Self>, cut: &Cut) -> Result<SocketEnd> {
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
        let (mut sink, mut stream) = {
            let mut req = url
                .into_client_request()
                .map_err(|e| CoreError::network(e.to_string()))?;
            let token = s.api.token().unwrap_or_default().to_string();
            req.headers_mut().insert(
                "Authorization",
                format!("Bearer {token}").parse().map_err(|_| CoreError::internal("bad token"))?,
            );
            let ws = tokio::select! {
                _ = cut.changed() => return Ok(SocketEnd::Rerouted),
                r = connect_ws(req, WS_CONNECT_TIMEOUT) => match r {
                    Ok(ws) => ws,
                    Err(WsError::Status(401)) => return Ok(SocketEnd::Unauthorized),
                    Err(WsError::Status(n)) => return Err(CoreError::network(format!("HTTP error: {n}"))),
                    Err(WsError::Failed(e)) => return Err(e),
                },
            };
            ws.split()
        };
        // A browser cannot set headers on a WebSocket: the token goes in the query (accepted
        // on /v1/ws only), and a failure says nothing about why (platform/web/ws.rs).
        #[cfg(target_arch = "wasm32")]
        let (mut sink, mut stream) = {
            let token: String = url::form_urlencoded::byte_serialize(s.api.token().unwrap_or_default().as_bytes()).collect();
            let url = format!("{url}{}token={token}", if url.contains('?') { "&" } else { "?" });
            match crate::platform::web::ws::connect(&url, WS_CONNECT_TIMEOUT).await {
                Ok(halves) => halves,
                Err(e) => {
                    if let Err(e) = s.api.get::<serde_json::Value>("/v1/account").await {
                        if e.code == ErrorCode::Unauthorized {
                            return Ok(SocketEnd::Unauthorized);
                        }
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
            let _ = sink.close().await;
        });
        let pinger = {
            let tx = tx.clone();
            crate::platform::rt::spawn_local(async move {
                loop {
                    crate::platform::rt::sleep(Duration::from_secs(25)).await;
                    if tx.send(json!({ "type": "ping" }).to_string()).is_err() {
                        break;
                    }
                }
            })
        };
        let server_info = crate::platform::rt::spawn_local(self.clone().server_info_loop());
        self.send_presence_subscription();

        let mut end = SocketEnd::Closed;
        // Set while checking that the socket still lives after a push (see push_wake).
        let mut probe: Option<crate::platform::rt::Instant> = None;
        loop {
            // A server that stops talking (no pong for 60 s) is treated as dead.
            let limit = probe.map_or(Duration::from_secs(60), |d| d.saturating_duration_since(crate::platform::rt::Instant::now()));
            let bg_close = self.bg_deadline.get();
            let next = tokio::select! {
                n = crate::platform::rt::timeout(limit, stream.next()) => n,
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
                    // slept may hold a dead connection. Without an answer within 5 s, reconnect.
                    if probe.is_none() && tx.send(json!({ "type": "ping" }).to_string()).is_ok() {
                        probe = Some(crate::platform::rt::Instant::now() + Duration::from_secs(5));
                    }
                    continue;
                }
            };
            probe = None;
            let msg = match next {
                Ok(Some(Ok(m))) => m,
                Ok(Some(Err(e))) => {
                    log::info!("websocket read error: {e}");
                    break;
                }
                Ok(None) | Err(_) => break,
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
                        // Whether the server wants the calls with non-contacts relayed.
                        if let Err(e) = me.refresh_relay_strangers().await {
                            log::warn!("call relay setting: {e}");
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
        pinger.abort();
        server_info.abort();
        *self.ws_out.borrow_mut() = None;
        writer.abort();
        if matches!(end, SocketEnd::Closed) {
            // Distinguish a revoked token from a network drop.
            if let Ok(s) = self.session() {
                if let Err(e) = s.api.get::<serde_json::Value>("/v1/account").await {
                    if e.code == ErrorCode::Unauthorized {
                        return Ok(SocketEnd::Unauthorized);
                    }
                }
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
        }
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
