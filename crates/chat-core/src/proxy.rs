//! The user's own SOCKS5 proxy: off by default, and when it is on, everything the core sends
//! goes through it (platform::http::client_builder for HTTP, [`connect_ws`] for the WebSocket).
//!
//! - **One setting per device**, not per account: it has to work before anyone is logged in.
//!   It is kept next to the list of profiles ([`FILE`], [`crate::profiles`]), outside the
//!   databases locked with the account password, so the proxy's own password is readable to
//!   whoever can read the app's data; the apps say so next to the field.
//! - **Only the local user sets it**: through the profile commands `proxy_get`, `proxy_set` and
//!   `proxy_test`. Nothing the server, a message or a link brings reaches them, and nothing
//!   about the proxy is sent to the server.
//! - **Fail closed**: with the proxy on there is no direct connection, whatever happens to the
//!   proxy. A setting that cannot be read blocks every connection ([`Route::Blocked`]) until
//!   the user saves it again or turns it off.
//! - **Names are resolved by the proxy** (`socks5h`): the server's host name goes to the proxy
//!   as it is and is never looked up here. Only the proxy's own host name is.
//! - **TLS is unchanged**, end to end with the real server, inside the tunnel.
//! - **A change applies at once**: [`Cut`] breaks what is on its way over the old route.
//!
//! A browser gives a page no say in how it connects: there the setting does not exist.

use std::path::Path;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::error::{CoreError, ErrorCode, Result};

/// In the app's base directory, next to `profiles.json`.
pub const FILE: &str = "proxy.json";
/// Longest user name and password SOCKS5 has room for (RFC 1929), in bytes.
const MAX_CREDENTIAL: usize = 255;

/// A SOCKS5 proxy, checked by [`Proxy::new`].
#[derive(Clone, PartialEq, Eq)]
pub struct Proxy {
    /// A host name or an IP address (IPv6 without brackets).
    host: String,
    port: u16,
    auth: Option<(String, String)>,
}

/// Without the password (nor the user name): this ends up in logs.
impl std::fmt::Debug for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Proxy").field("host", &self.host).field("port", &self.port).field("auth", &self.auth.is_some()).finish()
    }
}

/// The host as it is kept: a bare host name or IP address. `socks5://` in front of it is
/// accepted (that is how proxies are often written); any other scheme, a port, a user name or
/// a path is not.
fn clean_host(input: &str) -> Option<String> {
    let mut h = input.trim();
    if let Some((scheme, rest)) = h.split_once("://") {
        if !["socks5", "socks5h"].iter().any(|s| scheme.eq_ignore_ascii_case(s)) {
            return None;
        }
        h = rest.trim_end_matches('/');
    }
    let v6 = h.strip_prefix('[').and_then(|r| r.strip_suffix(']')).unwrap_or(h);
    if let Ok(ip) = v6.parse::<std::net::Ipv6Addr>() {
        return Some(ip.to_string());
    }
    if h.is_empty() || h.len() > 253 || h.contains(['%', ':', '[', ']']) {
        return None;
    }
    match url::Host::parse(h).ok()? {
        url::Host::Domain(d) if !d.is_empty() => Some(d),
        url::Host::Ipv4(ip) => Some(ip.to_string()),
        _ => None,
    }
}

impl Proxy {
    pub fn new(host: &str, port: u32, username: &str, password: &str) -> Result<Self> {
        let host = clean_host(host).ok_or_else(|| CoreError::invalid("the proxy address must be a host name or an IP address"))?;
        let port = u16::try_from(port).ok().filter(|p| *p > 0).ok_or_else(|| CoreError::invalid("the proxy port must be between 1 and 65535"))?;
        if username.len() > MAX_CREDENTIAL || password.len() > MAX_CREDENTIAL {
            return Err(CoreError::invalid("the proxy user name or password is too long"));
        }
        if username.is_empty() && !password.is_empty() {
            return Err(CoreError::invalid("the proxy password needs a user name"));
        }
        let auth = (!username.is_empty()).then(|| (username.to_string(), password.to_string()));
        Ok(Self { host, port, auth })
    }

    /// `socks5h://host:port`: the proxy resolves the names. Without the credentials.
    pub fn url(&self) -> String {
        if self.host.contains(':') {
            format!("socks5h://[{}]:{}", self.host, self.port)
        } else {
            format!("socks5h://{}:{}", self.host, self.port)
        }
    }

    /// User name and password as `reqwest::Proxy::basic_auth` wants them: it puts them into the
    /// proxy's URL, escaping everything except `%`, and later unescapes them.
    pub fn url_credentials(&self) -> Option<(String, String)> {
        self.auth.as_ref().map(|(u, p)| (u.replace('%', "%25"), p.replace('%', "%25")))
    }
}

/// How connections leave this device.
///
/// The desktop shell puts the updater on it too (app/src-tauri/src/updater.rs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Direct,
    Socks(Proxy),
    /// The saved setting cannot be read: nothing connects, rather than connecting without the
    /// proxy the user may have asked for.
    Blocked,
}

/// A proxy address for [`Route::Blocked`]: nothing can listen on port 0, so every connection
/// fails.
pub const NOWHERE: &str = "socks5h://127.0.0.1:0";

/// The route in use, and how many times it changed.
static ROUTE: std::sync::LazyLock<watch::Sender<(u64, Route)>> = std::sync::LazyLock::new(|| watch::Sender::new((0, Route::Direct)));

pub fn current() -> Route {
    ROUTE.borrow().1.clone()
}

/// Set by [`start`]: before it, whether the user wants a proxy is not known.
static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this app may connect directly: for what does not go through the core and has no
/// proxy of its own (the desktop app's crash reports). False as long as the setting is not
/// read.
pub fn direct_allowed() -> bool {
    STARTED.load(std::sync::atomic::Ordering::SeqCst) && current() == Route::Direct
}

/// Changes with every [`apply`] that changes the route: a client built before belongs to the
/// old one.
pub(crate) fn generation() -> u64 {
    ROUTE.borrow().0
}

/// Sets the route of the whole process. What is on its way over the old one is broken off.
pub fn apply(route: Route) {
    ROUTE.send_if_modified(|(n, r)| {
        let changed = *r != route;
        if changed {
            *n += 1;
            *r = route;
        }
        changed
    });
}

/// Taken before a request is made; breaks it off when the route changes meanwhile, so that
/// nothing goes on over a connection the user no longer wants.
pub struct Cut {
    since: u64,
    changes: watch::Receiver<(u64, Route)>,
}

impl Default for Cut {
    fn default() -> Self {
        let changes = ROUTE.subscribe();
        let since = changes.borrow().0;
        Self { since, changes }
    }
}

impl Cut {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns once the route is not the one it was.
    pub async fn changed(&self) {
        let mut changes = self.changes.clone();
        // The sender is a static: it is never gone.
        let _ = changes.wait_for(|(n, _)| *n != self.since).await;
    }

    pub async fn run<T>(&self, work: impl std::future::Future<Output = T>) -> Result<T> {
        tokio::select! {
            biased;
            _ = self.changed() => Err(CoreError::network("the proxy setting changed")),
            v = work => Ok(v),
        }
    }
}

// ---------------------------------------------------------------------------
// The setting
// ---------------------------------------------------------------------------

/// The setting as it is on disk. Turned off, the address stays for the next time.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    pub enabled: bool,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u32,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
}

/// The setting as the apps show it: whether a password is saved, never the password.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProxySettings {
    /// False in the browser: there is nothing to set.
    pub supported: bool,
    pub enabled: bool,
    pub host: String,
    /// 0: not set.
    pub port: u32,
    pub username: String,
    pub has_password: bool,
    /// The saved setting cannot be read: nothing connects until it is saved again.
    pub broken: bool,
}

/// What the user entered.
#[derive(Deserialize)]
pub struct ProxyReq {
    pub enabled: bool,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u32,
    #[serde(default)]
    pub username: String,
    /// Absent: the saved one stays.
    #[serde(default)]
    pub password: Option<String>,
}

#[derive(Deserialize)]
pub struct ProxyTestReq {
    #[serde(flatten)]
    pub proxy: ProxyReq,
    /// The server to look for; absent: the one of the account in use, else the default one.
    #[serde(default)]
    pub server_url: Option<String>,
}

enum Loaded {
    None,
    Saved(Saved),
    Broken,
}

fn load(base: &Path) -> Loaded {
    match crate::platform::fs::read(base.join(FILE)) {
        Ok(raw) => match serde_json::from_slice::<Saved>(&raw) {
            Ok(s) if !s.enabled || s.proxy().is_ok() => Loaded::Saved(s),
            _ => Loaded::Broken,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Loaded::None,
        Err(_) => Loaded::Broken,
    }
}

impl Saved {
    fn proxy(&self) -> Result<Proxy> {
        Proxy::new(&self.host, self.port, &self.username, &self.password)
    }

    fn route(&self) -> Result<Route> {
        Ok(if self.enabled { Route::Socks(self.proxy()?) } else { Route::Direct })
    }
}

/// `req` with the password the user did not touch taken from the saved setting.
fn merged(base: &Path, req: ProxyReq) -> Saved {
    let username = req.username.trim().to_string();
    let password = match (req.password, load(base)) {
        (Some(p), _) => p,
        // Without a user name there is no password either.
        (None, Loaded::Saved(old)) if !username.is_empty() => old.password,
        _ => String::new(),
    };
    Saved { enabled: req.enabled, host: req.host.trim().to_string(), port: req.port, username, password }
}

fn supported() -> bool {
    !cfg!(target_arch = "wasm32")
}

fn check_supported() -> Result<()> {
    if supported() {
        Ok(())
    } else {
        Err(CoreError::new(ErrorCode::NotSupported, "a browser does not let a page choose a proxy"))
    }
}

/// At the start of the app, before anything connects.
pub(crate) fn start(base: &Path) {
    if !supported() {
        return;
    }
    apply(match load(base) {
        Loaded::None => Route::Direct,
        Loaded::Saved(s) => s.route().unwrap_or(Route::Blocked),
        Loaded::Broken => {
            log::error!("the proxy setting cannot be read: nothing connects until it is set again");
            Route::Blocked
        }
    });
    STARTED.store(true, std::sync::atomic::Ordering::SeqCst);
}

pub(crate) fn settings(base: &Path) -> ProxySettings {
    let (s, broken) = match load(base) {
        Loaded::Saved(s) => (s, false),
        Loaded::None => (Saved::default(), false),
        Loaded::Broken => (Saved { enabled: true, ..Default::default() }, true),
    };
    ProxySettings {
        supported: supported(),
        enabled: s.enabled,
        host: s.host,
        port: s.port,
        username: s.username,
        has_password: !s.password.is_empty(),
        broken,
    }
}

/// Checks, saves and applies what the user entered.
pub(crate) fn set(base: &Path, req: ProxyReq) -> Result<ProxySettings> {
    check_supported()?;
    let mut s = merged(base, req);
    match s.proxy() {
        Ok(p) => s.host = p.host,
        Err(e) if s.enabled => return Err(e),
        // Off, and what is in the fields is not an address: nothing worth keeping.
        Err(_) => s = Saved::default(),
    }
    let route = s.route()?;
    let path = base.join(FILE);
    if s == Saved::default() {
        match crate::platform::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    } else {
        // Whole or not at all: a half-written setting would block every connection.
        let tmp = base.join(format!("{FILE}.tmp"));
        crate::platform::fs::write(&tmp, serde_json::to_vec(&s)?)?;
        crate::platform::fs::rename(&tmp, &path)?;
    }
    apply(route);
    Ok(settings(base))
}

/// Whether the Dialog server at `server` answers through the proxy the user entered, saved or
/// not. The error says what is wrong: `proxy_unreachable`, `proxy_auth_failed` or
/// `proxy_server_unreachable`.
pub(crate) async fn test(base: &Path, req: ProxyReq, server: &str) -> Result<()> {
    check_supported()?;
    let proxy = merged(base, req).proxy()?;
    let server = crate::util::normalize_server_url(server).ok_or_else(|| CoreError::invalid("invalid server URL"))?;
    #[cfg(not(target_arch = "wasm32"))]
    return native::test(proxy, &server).await;
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (proxy, server);
        Ok(())
    }
}

/// Why a request failed. With the proxy on, one that could not connect is looked into: the
/// HTTP library does not say whether it was the proxy or what is behind it.
pub(crate) async fn explain(e: reqwest::Error) -> CoreError {
    #[cfg(not(target_arch = "wasm32"))]
    if e.is_connect() {
        match current() {
            Route::Direct => {}
            Route::Blocked => return native::blocked(),
            Route::Socks(p) => {
                if let Some((host, port)) = e.url().and_then(|u| Some((u.host_str()?.to_string(), u.port_or_known_default()?))) {
                    if let Err(why) = native::probe(&p, &host, port).await {
                        return why;
                    }
                }
            }
        }
    }
    e.into()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native::{connect_ws, route_client, WsError};

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::io;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::task::{Context, Poll};
    use std::time::Duration;

    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
    use tokio::net::TcpStream;
    use tokio_tungstenite::tungstenite::{self, handshake::client::Request};
    use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

    use super::{current, Proxy, Route};
    use crate::error::{CoreError, ErrorCode, Result};

    /// Reaching the proxy, and its greeting and password check together. Shorter than what the
    /// callers give the whole connection, so that the error can say it was the proxy.
    const REACH_TIMEOUT: Duration = Duration::from_secs(8);
    const GREET_TIMEOUT: Duration = Duration::from_secs(6);
    /// The proxy resolving the server's name and connecting to it.
    const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
    const TEST_TIMEOUT: Duration = Duration::from_secs(20);
    /// Finding out why a request failed ([`super::explain`]).
    const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
    /// Connections through a proxy take longer than direct ones: an HTTP client gets at least
    /// this long to connect.
    const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

    pub(super) fn blocked() -> CoreError {
        unreachable("the proxy setting cannot be read")
    }

    fn unreachable(why: impl std::fmt::Display) -> CoreError {
        CoreError::new(ErrorCode::ProxyUnreachable, format!("cannot reach the proxy: {why}"))
    }

    fn refused(why: impl std::fmt::Display) -> CoreError {
        CoreError::new(ErrorCode::ProxyServerUnreachable, format!("the server cannot be reached through the proxy: {why}"))
    }

    fn denied(why: &str) -> CoreError {
        CoreError::new(ErrorCode::ProxyAuthFailed, format!("the proxy did not accept the user name and password: {why}"))
    }

    /// Routes an HTTP client. `loopback` leaves out addresses of this very device, which mean
    /// something else at the proxy (a local model or connector of the assistant).
    pub(crate) fn route_client(b: reqwest::ClientBuilder, route: &Route, loopback: bool) -> reqwest::ClientBuilder {
        let proxy = match route {
            Route::Direct => return b,
            Route::Socks(p) => {
                let proxy = reqwest::Proxy::all(p.url()).expect("a checked proxy address");
                match p.url_credentials() {
                    Some((user, password)) => proxy.basic_auth(&user, &password),
                    None => proxy,
                }
            }
            Route::Blocked => reqwest::Proxy::all(super::NOWHERE).expect("a valid address"),
        };
        b.connect_timeout(CONNECT_TIMEOUT).proxy(if loopback { proxy.no_proxy(reqwest::NoProxy::from_string("localhost,127.0.0.0/8,::1")) } else { proxy })
    }

    /// Asks the proxy for a connection to `host` (RFC 1928, RFC 1929). A name goes to the proxy
    /// as it is.
    pub(crate) async fn tunnel(proxy: &Proxy, host: &str, port: u16) -> Result<TcpStream> {
        let mut s = match tokio::time::timeout(REACH_TIMEOUT, TcpStream::connect((proxy.host.as_str(), proxy.port))).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => return Err(unreachable(e)),
            Err(_) => return Err(unreachable("no answer")),
        };
        match tokio::time::timeout(GREET_TIMEOUT, greet(&mut s, proxy)).await {
            Ok(r) => r?,
            Err(_) => return Err(unreachable("no answer")),
        }
        match tokio::time::timeout(OPEN_TIMEOUT, open(&mut s, host, port)).await {
            Ok(r) => r?,
            Err(_) => return Err(refused("no answer")),
        }
        Ok(s)
    }

    /// [`tunnel`], only to know whether it works, and quickly.
    pub(super) async fn probe(proxy: &Proxy, host: &str, port: u16) -> Result<()> {
        match tokio::time::timeout(PROBE_TIMEOUT, tunnel(proxy, host, port)).await {
            Ok(r) => r.map(drop),
            Err(_) => Err(refused("no answer")),
        }
    }

    async fn greet(s: &mut TcpStream, proxy: &Proxy) -> Result<()> {
        // With a user name only that way in is offered, as the HTTP library does: both kinds of
        // connection then work or fail alike.
        let method = if proxy.auth.is_some() { 2 } else { 0 };
        s.write_all(&[5, 1, method]).await.map_err(unreachable)?;
        let mut answer = [0u8; 2];
        s.read_exact(&mut answer).await.map_err(unreachable)?;
        if answer[0] != 5 {
            return Err(unreachable("it is not a SOCKS5 proxy"));
        }
        if answer[1] != method {
            return Err(denied(if proxy.auth.is_some() { "it does not take them" } else { "it asks for them" }));
        }
        if let Some((user, password)) = &proxy.auth {
            let mut m = zeroize::Zeroizing::new(Vec::with_capacity(3 + user.len() + password.len()));
            m.extend([1, user.len() as u8]);
            m.extend(user.as_bytes());
            m.push(password.len() as u8);
            m.extend(password.as_bytes());
            s.write_all(&m).await.map_err(unreachable)?;
            // Some proxies just hang up on a wrong password.
            s.read_exact(&mut answer).await.map_err(|_| denied("it closed the connection"))?;
            if answer[1] != 0 {
                return Err(denied("wrong user name or password"));
            }
        }
        Ok(())
    }

    async fn open(s: &mut TcpStream, host: &str, port: u16) -> Result<()> {
        let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
        let mut m = vec![5, 1, 0];
        match bare.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(ip)) => {
                m.push(1);
                m.extend(ip.octets());
            }
            Ok(std::net::IpAddr::V6(ip)) => {
                m.push(4);
                m.extend(ip.octets());
            }
            Err(_) => {
                let len = u8::try_from(bare.len()).map_err(|_| CoreError::invalid("the server name is too long"))?;
                m.extend([3, len]);
                m.extend(bare.as_bytes());
            }
        }
        m.extend(port.to_be_bytes());
        s.write_all(&m).await.map_err(refused)?;
        let mut head = [0u8; 4];
        s.read_exact(&mut head).await.map_err(refused)?;
        if head[0] != 5 {
            return Err(unreachable("it is not a SOCKS5 proxy"));
        }
        if head[1] != 0 {
            return Err(refused(match head[1] {
                2 => "the proxy does not allow it",
                3 => "network unreachable",
                4 => "host unreachable",
                5 => "connection refused",
                6 => "timed out",
                _ => "the proxy failed",
            }));
        }
        // The address the proxy connected from, which nobody needs, and its port.
        let len = match head[3] {
            1 => 4,
            4 => 16,
            3 => s.read_u8().await.map_err(refused)? as usize,
            _ => return Err(unreachable("it is not a SOCKS5 proxy")),
        };
        let mut rest = vec![0u8; len + 2];
        s.read_exact(&mut rest).await.map_err(refused)?;
        Ok(())
    }

    pub(crate) enum WsError {
        /// The server answered with something other than a WebSocket.
        Status(u16),
        Failed(CoreError),
    }

    /// Counts the bytes that arrive: a large frame on a slow network is not silence
    /// (engine/net.rs).
    pub(crate) struct Counted {
        stream: TcpStream,
        read: Arc<AtomicU64>,
    }

    impl AsyncRead for Counted {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
            let before = buf.filled().len();
            let done = Pin::new(&mut self.stream).poll_read(cx, buf);
            self.read.fetch_add((buf.filled().len() - before) as u64, Ordering::Relaxed);
            done
        }
    }

    impl AsyncWrite for Counted {
        fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.stream).poll_write(cx, data)
        }

        fn poll_write_vectored(mut self: Pin<&mut Self>, cx: &mut Context<'_>, data: &[io::IoSlice<'_>]) -> Poll<io::Result<usize>> {
            Pin::new(&mut self.stream).poll_write_vectored(cx, data)
        }

        fn is_write_vectored(&self) -> bool {
            self.stream.is_write_vectored()
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.stream).poll_flush(cx)
        }

        fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Pin::new(&mut self.stream).poll_shutdown(cx)
        }
    }

    /// The WebSocket, and the bytes that arrived on it so far.
    type Ws = (WebSocketStream<MaybeTlsStream<Counted>>, Arc<AtomicU64>);

    /// Opens the WebSocket on the current route, within `limit` (and the time the proxy needs).
    pub(crate) async fn connect_ws(req: Request, limit: Duration) -> std::result::Result<Ws, WsError> {
        connect_ws_on(current(), req, limit).await
    }

    pub(super) async fn connect_ws_on(route: Route, req: Request, limit: Duration) -> std::result::Result<Ws, WsError> {
        let connect = async {
            let host = req.uri().host().unwrap_or_default().to_string();
            let port = req.uri().port_u16().unwrap_or(if req.uri().scheme_str() == Some("wss") { 443 } else { 80 });
            let stream = match &route {
                // An IPv6 address keeps its brackets here.
                Route::Direct => {
                    TcpStream::connect(format!("{host}:{port}")).await.map_err(|e| WsError::Failed(CoreError::network(e.to_string())))?
                }
                Route::Blocked => return Err(WsError::Failed(blocked())),
                Route::Socks(p) => tunnel(p, &host, port).await.map_err(WsError::Failed)?,
            };
            let read = Arc::new(AtomicU64::new(0));
            let done = tokio_tungstenite::client_async_tls(req, Counted { stream, read: read.clone() }).await;
            done.map(|(ws, _)| (ws, read)).map_err(|e| match e {
                tungstenite::Error::Http(resp) => WsError::Status(resp.status().as_u16()),
                e => WsError::Failed(CoreError::network(e.to_string())),
            })
        };
        let limit = if route == Route::Direct { limit } else { limit + REACH_TIMEOUT + GREET_TIMEOUT };
        match tokio::time::timeout(limit, connect).await {
            Ok(r) => r,
            Err(_) if route != Route::Direct => Err(WsError::Failed(refused("no answer"))),
            Err(_) => Err(WsError::Failed(CoreError::network("websocket connect timed out"))),
        }
    }

    pub(super) async fn test(proxy: Proxy, server: &str) -> Result<()> {
        let url = url::Url::parse(server).map_err(|e| CoreError::invalid(e.to_string()))?;
        let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
            return Err(CoreError::invalid("invalid server URL"));
        };
        // First the way there, which tells the proxy's faults apart; then the server itself.
        drop(tunnel(&proxy, host, port).await?);
        let b = crate::platform::http::client_builder_on(&Route::Socks(proxy), REACH_TIMEOUT, TEST_TIMEOUT);
        let http = b.build().map_err(|e| CoreError::internal(format!("http client: {e}")))?;
        let resp = http.get(format!("{server}/v1/info")).send().await.map_err(refused)?;
        if !resp.status().is_success() {
            return Err(refused(format!("HTTP {}", resp.status().as_u16())));
        }
        // Another site behind the same address (a sign-in page of the network) is not it.
        let mut body = crate::platform::http::Chunks::new(resp);
        let mut buf = Vec::new();
        while let Some(chunk) = body.next().await.map_err(refused)? {
            buf.extend_from_slice(&chunk);
            if buf.len() > 256 * 1024 {
                break;
            }
        }
        serde_json::from_slice::<crate::api::ServerInfoDto>(&buf).map(|_| ()).map_err(|_| refused("the answer is not a Dialog server's"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(host: &str, port: u32) -> ProxyReq {
        ProxyReq { enabled: true, host: host.into(), port, username: String::new(), password: None }
    }

    #[test]
    fn addresses() {
        for (typed, kept) in [
            ("proxy.example.com", "proxy.example.com"),
            (" Proxy.Example.com ", "proxy.example.com"),
            ("socks5://10.0.0.1", "10.0.0.1"),
            ("SOCKS5H://proxy.example.com/", "proxy.example.com"),
            ("192.168.1.5", "192.168.1.5"),
            ("::1", "::1"),
            ("[2001:db8::1]", "2001:db8::1"),
            ("localhost", "localhost"),
        ] {
            assert_eq!(clean_host(typed).as_deref(), Some(kept), "{typed}");
        }
        for bad in
            ["", "  ", "http://proxy", "https://proxy", "socks4://proxy", "socks4a://proxy", "proxy:1080", "user@proxy", "user:pw@proxy", "proxy/path", "a b", "[::1", "fe80::1%en0", "socks5://", "a?b", "a#b"]
        {
            assert_eq!(clean_host(bad), None, "{bad}");
        }
        assert!(clean_host(&"a".repeat(254)).is_none());
    }

    #[test]
    fn ports_and_credentials() {
        for port in [1, 1080, 65535] {
            assert!(Proxy::new("p", port, "", "").is_ok());
        }
        for port in [0, 65536, u32::MAX] {
            assert_eq!(Proxy::new("p", port, "", "").unwrap_err().code, ErrorCode::InvalidInput);
        }
        assert!(Proxy::new("p", 1, &"u".repeat(255), &"p".repeat(255)).is_ok());
        assert!(Proxy::new("p", 1, &"u".repeat(256), "").is_err());
        assert!(Proxy::new("p", 1, "u", &"p".repeat(256)).is_err());
        assert!(Proxy::new("p", 1, "", "secret").is_err());
        assert_eq!(Proxy::new("::1", 1080, "", "").unwrap().url(), "socks5h://[::1]:1080");
        assert_eq!(Proxy::new("p", 1080, "u", "secret").unwrap().url(), "socks5h://p:1080");
    }

    /// wss:// through the proxy: the name goes to the proxy, and what follows is TLS with that
    /// name, for the server and not for the proxy.
    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn tls_stays_with_the_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut hello = [0u8; 3];
            s.read_exact(&mut hello).await.unwrap();
            assert_eq!(hello, [5, 1, 0]);
            s.write_all(&[5, 0]).await.unwrap();
            let mut head = [0u8; 5];
            s.read_exact(&mut head).await.unwrap();
            assert_eq!(head[..4], [5, 1, 0, 3], "a name, not an address");
            let mut rest = vec![0u8; head[4] as usize + 2];
            s.read_exact(&mut rest).await.unwrap();
            assert_eq!(rest, b"chat.nowhere.invalid\x01\xbb", "the name and port 443");
            s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            let mut tls = vec![0u8; 4096];
            let n = s.read(&mut tls).await.unwrap();
            tls.truncate(n);
            tls
        });
        let proxy = Proxy::new("127.0.0.1", port.into(), "", "").unwrap();
        let req = "wss://chat.nowhere.invalid/v1/ws".into_client_request().unwrap();
        assert!(native::connect_ws_on(Route::Socks(proxy), req, std::time::Duration::from_secs(5)).await.is_err());
        let tls = seen.await.unwrap();
        assert_eq!(tls[0], 0x16, "a TLS handshake");
        assert!(tls.windows(20).any(|w| w == b"chat.nowhere.invalid"), "for the server's name");
    }

    #[test]
    fn the_password_is_not_printed() {
        let p = Proxy::new("p", 1080, "someone", "secret").unwrap();
        let text = format!("{p:?} {:?}", Route::Socks(p.clone()));
        assert!(!text.contains("secret") && !text.contains("someone"), "{text}");
    }

    /// Without [`apply`]: the route is the whole process's, and other tests connect.
    #[test]
    fn what_is_read_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        assert!(matches!(load(base), Loaded::None));
        assert!(!settings(base).enabled);
        let write = |s: &str| std::fs::write(base.join(FILE), s).unwrap();
        write(r#"{"enabled":true,"host":"p","port":1080,"username":"u","password":"secret"}"#);
        let s = settings(base);
        assert!(s.enabled && s.has_password && !s.broken);
        assert!(!serde_json::to_string(&s).unwrap().contains("secret"));
        // The password stays when the user did not touch it, and goes with the user name.
        let same = merged(base, ProxyReq { username: "u".into(), ..req("p", 1080) });
        assert_eq!(same.password, "secret");
        assert_eq!(merged(base, req("p", 1080)).password, "");
        assert_eq!(merged(base, ProxyReq { username: "u".into(), password: Some(String::new()), ..req("p", 1080) }).password, "");
        // Unreadable, or on with an address that is none: blocked, not direct.
        for bad in ["", "{", r#"{"enabled":true}"#, r#"{"enabled":true,"host":"http://p","port":1}"#, r#"{"enabled":true,"host":"p","port":70000}"#] {
            write(bad);
            assert!(matches!(load(base), Loaded::Broken), "{bad}");
            assert!(settings(base).broken && settings(base).enabled, "{bad}");
        }
        write(r#"{"enabled":false}"#);
        assert!(matches!(load(base), Loaded::Saved(_)));
    }
}
