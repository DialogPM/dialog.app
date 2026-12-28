//! The user's SOCKS5 proxy (src/proxy.rs): with it on, HTTP and the WebSocket go through it and
//! nothing goes around it. Needs no server: a small one and a small proxy run in the test.
//!
//! The server is known to the clients only as `nowhere.local`, a name that exists nowhere but in
//! the test's proxy: a client that looked it up itself would not get anywhere.
//!
//! The route is the whole process's, so the tests take turns ([`turn`]).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chat_core::profiles::Profiles;
use chat_core::EventSink;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SERVER: &str = "http://nowhere.local";
const PASSWORD: &str = "Proxy-test-password-1";

async fn turn() -> tokio::sync::MutexGuard<'static, ()> {
    static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    TURN.lock().await
}

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);

impl EventSink for Events {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

impl Events {
    /// The connection state `state`, reported since the last [`Events::clear`].
    async fn connection(&self, state: &str) {
        for _ in 0..300 {
            if self.0.lock().unwrap().iter().any(|(n, v)| n == "connection" && v == state) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the connection was never {state}: {:?}", self.0.lock().unwrap().iter().filter(|(n, _)| n == "connection").collect::<Vec<_>>());
    }

    fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

/// A server that knows just enough to create an account and keep its socket open. Every
/// connection counts, whatever is asked on it.
struct Server {
    port: u16,
    paths: Arc<Mutex<Vec<String>>>,
}

impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let paths: Arc<Mutex<Vec<String>>> = Default::default();
        let seen = paths.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, seen.clone()));
            }
        });
        Self { port, paths }
    }

    fn asked(&self, path: &str) -> usize {
        self.paths.lock().unwrap().iter().filter(|p| p.starts_with(path)).count()
    }

    fn requests(&self) -> usize {
        self.paths.lock().unwrap().len()
    }
}

async fn serve(mut stream: TcpStream, seen: Arc<Mutex<Vec<String>>>) {
    loop {
        // Only looked at: a WebSocket handshake is left to the library.
        let mut buf = vec![0u8; 64 * 1024];
        let head = loop {
            let n = stream.peek(&mut buf).await.unwrap_or(0);
            if n == 0 {
                return;
            }
            if let Some(end) = buf[..n].windows(4).position(|w| w == b"\r\n\r\n") {
                break String::from_utf8_lossy(&buf[..end + 4]).to_string();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        };
        let path = head.split(' ').nth(1).unwrap_or_default().to_string();
        seen.lock().unwrap().push(path.clone());
        if path.starts_with("/v1/ws") {
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            ws.send(json!({ "type": "queue_empty" }).to_string().into()).await.unwrap();
            while let Some(Ok(_)) = ws.next().await {}
            return;
        }
        let length = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse().ok())).unwrap_or(0);
        let mut whole = vec![0u8; head.len() + length];
        if stream.read_exact(&mut whole).await.is_err() {
            return;
        }
        let (status, body) = match path.as_str() {
            "/v1/info" => ("200 OK", json!({ "name": "Test", "version": "1", "registration_enabled": true, "max_attachment_bytes": 1000, "max_devices": 5 }).to_string()),
            "/v1/accounts" => ("201 Created", json!({ "account_id": "6f1c1a52-7d0e-4f39-9d56-3a0c1c0f8f11", "number": "1234567812345678", "device_id": 1, "token": "t" }).to_string()),
            "/v1/keys" => ("204 No Content", String::new()),
            _ => ("404 Not Found", json!({ "error": "not_found" }).to_string()),
        };
        let answer = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        if stream.write_all(answer.as_bytes()).await.is_err() {
            return;
        }
    }
}

/// A SOCKS5 proxy (RFC 1928, RFC 1929) for which `nowhere.local` is the test's server.
struct Socks {
    port: u16,
    /// What the clients asked for: the kind of address (1 IPv4, 3 name, 4 IPv6), it, the port.
    asked: Arc<Mutex<Vec<(u8, String, u16)>>>,
    task: tokio::task::JoinHandle<()>,
    tunnels: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl Socks {
    async fn start(server: &Server, login: Option<(&'static str, &'static str)>) -> Self {
        Self::on(TcpListener::bind("127.0.0.1:0").await.unwrap(), server, login)
    }

    fn on(listener: TcpListener, server: &Server, login: Option<(&'static str, &'static str)>) -> Self {
        let port = listener.local_addr().unwrap().port();
        let (asked, tunnels): (Arc<Mutex<Vec<_>>>, Arc<Mutex<Vec<_>>>) = Default::default();
        let (seen, open, server) = (asked.clone(), tunnels.clone(), server.port);
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let seen = seen.clone();
                open.lock().unwrap().push(tokio::spawn(async move {
                    let _ = tunnel(client, server, login, seen).await;
                }));
            }
        });
        Self { port, asked, task, tunnels }
    }

    /// Gone, with every connection that went through it.
    async fn stop(self) -> u16 {
        self.task.abort();
        let _ = self.task.await;
        for t in std::mem::take(&mut *self.tunnels.lock().unwrap()) {
            t.abort();
        }
        self.port
    }
}

async fn tunnel(mut c: TcpStream, server: u16, login: Option<(&str, &str)>, seen: Arc<Mutex<Vec<(u8, String, u16)>>>) -> std::io::Result<()> {
    let ver = c.read_u8().await?;
    let mut methods = vec![0u8; c.read_u8().await? as usize];
    c.read_exact(&mut methods).await?;
    let method = if login.is_some() { 2 } else { 0 };
    if ver != 5 || !methods.contains(&method) {
        return c.write_all(&[5, 0xff]).await;
    }
    c.write_all(&[5, method]).await?;
    if let Some((user, password)) = login {
        assert_eq!(c.read_u8().await?, 1);
        let mut u = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut u).await?;
        let mut p = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut p).await?;
        if u != user.as_bytes() || p != password.as_bytes() {
            return c.write_all(&[1, 1]).await;
        }
        c.write_all(&[1, 0]).await?;
    }
    let mut head = [0u8; 4];
    c.read_exact(&mut head).await?;
    assert_eq!(head[..3], [5, 1, 0]);
    let name = match head[3] {
        1 => {
            let mut ip = [0u8; 4];
            c.read_exact(&mut ip).await?;
            std::net::Ipv4Addr::from(ip).to_string()
        }
        4 => {
            let mut ip = [0u8; 16];
            c.read_exact(&mut ip).await?;
            std::net::Ipv6Addr::from(ip).to_string()
        }
        _ => {
            let mut name = vec![0u8; c.read_u8().await? as usize];
            c.read_exact(&mut name).await?;
            String::from_utf8(name).unwrap()
        }
    };
    let port = c.read_u16().await?;
    seen.lock().unwrap().push((head[3], name.clone(), port));
    if name != "nowhere.local" {
        // Host unreachable.
        return c.write_all(&[5, 4, 0, 1, 0, 0, 0, 0, 0, 0]).await;
    }
    let mut s = TcpStream::connect(("127.0.0.1", server)).await?;
    c.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80]).await?;
    tokio::io::copy_bidirectional(&mut c, &mut s).await.map(|_| ())
}

fn app(dir: &std::path::Path, events: &Arc<Events>) -> Profiles {
    Profiles::start(dir.to_path_buf(), SERVER.into(), "desktop".into(), events.clone()).unwrap()
}

fn on(port: u16) -> Value {
    json!({ "enabled": true, "host": "127.0.0.1", "port": port })
}

fn on_as(port: u16, username: &str, password: &str) -> Value {
    json!({ "enabled": true, "host": "127.0.0.1", "port": port, "username": username, "password": password })
}

async fn turn_off(app: &Profiles) {
    app.invoke("proxy_set", json!({ "enabled": false })).await.unwrap();
}

/// Error code of `check_server`, a plain HTTP request before any login.
async fn check(app: &Profiles, url: &str) -> Result<(), String> {
    app.invoke("check_server", json!({ "url": url })).await.map(|_| ()).map_err(|e| e.split(':').next().unwrap().to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn everything_goes_through_the_proxy_and_nothing_around_it() {
    let _turn = turn().await;
    let _ = env_logger::builder().is_test(true).try_init();
    let dir = tempfile::tempdir().unwrap();
    let events = Arc::new(Events::default());
    let server = Server::start().await;
    let socks = Socks::start(&server, None).await;
    let app = app(dir.path(), &events);
    // Set before anyone is logged in.
    let set = app.invoke("proxy_set", on(socks.port)).await.unwrap();
    assert_eq!((&set["enabled"], &set["has_password"]), (&json!(true), &json!(false)));

    app.invoke("register", json!({ "server_url": SERVER, "password": PASSWORD, "device_name": "Test" })).await.unwrap();
    events.connection("online").await;
    assert!(server.asked("/v1/accounts") > 0 && server.asked("/v1/ws") == 1);
    let asked = socks.asked.lock().unwrap().clone();
    assert!(!asked.is_empty());
    assert!(asked.iter().all(|a| *a == (3, "nowhere.local".into(), 80)), "names are left to the proxy: {asked:?}");

    // The proxy goes away: the app says so, and keeps trying the proxy only.
    events.clear();
    let port = socks.stop().await;
    events.connection("proxy_unreachable").await;
    assert_eq!(check(&app, SERVER).await, Err("proxy_unreachable".into()));
    // Not even when the server could be reached directly.
    let before = server.requests();
    assert_eq!(check(&app, &format!("http://127.0.0.1:{}", server.port)).await, Err("proxy_unreachable".into()));
    assert_eq!(server.requests(), before, "nothing went around the proxy");

    // It comes back, now asking for a password.
    events.clear();
    let socks = Socks::on(TcpListener::bind(("127.0.0.1", port)).await.unwrap(), &server, Some(("ana", "p:a@s/s %41é")));
    events.connection("proxy_auth_failed").await;
    assert_eq!(check(&app, SERVER).await, Err("proxy_auth_failed".into()));
    events.clear();
    app.invoke("proxy_set", on_as(port, "ana", "wrong")).await.unwrap();
    events.connection("proxy_auth_failed").await;
    assert_eq!(check(&app, SERVER).await, Err("proxy_auth_failed".into()));
    assert_eq!(server.requests(), before);
    // The right one takes effect at once, on both kinds of connection.
    events.clear();
    app.invoke("proxy_set", on_as(port, "ana", "p:a@s/s %41é")).await.unwrap();
    events.connection("online").await;
    assert_eq!(check(&app, SERVER).await, Ok(()));

    // The proxy works but cannot find the server.
    assert_eq!(check(&app, "http://other.local").await, Err("proxy_server_unreachable".into()));
    assert!(socks.asked.lock().unwrap().contains(&(3, "other.local".into(), 80)));
    // Addresses go as addresses.
    let _ = check(&app, "http://[::1]:81").await;
    let _ = check(&app, "http://127.0.0.1:82").await;
    let asked = socks.asked.lock().unwrap().clone();
    assert!(asked.contains(&(4, "::1".into(), 81)) && asked.contains(&(1, "127.0.0.1".into(), 82)), "{asked:?}");

    turn_off(&app).await;
    app.exit().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn turning_it_on_leaves_no_direct_connection_open() {
    let _turn = turn().await;
    let dir = tempfile::tempdir().unwrap();
    let events = Arc::new(Events::default());
    let server = Server::start().await;
    let direct = format!("http://127.0.0.1:{}", server.port);
    let app = app(dir.path(), &events);
    app.invoke("register", json!({ "server_url": direct, "password": PASSWORD, "device_name": "Test" })).await.unwrap();
    events.connection("online").await;
    // A port nobody listens on.
    let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    events.clear();
    app.invoke("proxy_set", on(nobody)).await.unwrap();
    events.connection("proxy_unreachable").await;
    let before = server.requests();
    // The account's own client had an open connection to the server: it is not used again.
    assert!(app.invoke("list_devices", Value::Null).await.unwrap_err().starts_with("proxy_unreachable"));
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(server.requests(), before, "{:?}", server.paths.lock().unwrap());
    // Off again: connected again, without a restart.
    events.clear();
    turn_off(&app).await;
    events.connection("online").await;
    app.exit().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_on_its_way_is_broken_off() {
    let _turn = turn().await;
    let dir = tempfile::tempdir().unwrap();
    let app = Arc::new(app(dir.path(), &Default::default()));
    // Takes the request and never answers.
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", silent.local_addr().unwrap());
    let asking = {
        let (app, url) = (app.clone(), url.clone());
        tokio::spawn(async move { check(&app, &url).await })
    };
    let (mut open, _) = silent.accept().await.unwrap();
    let mut buf = [0u8; 1024];
    assert!(open.read(&mut buf).await.unwrap() > 0);
    app.invoke("proxy_set", on(1)).await.unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), asking).await.unwrap().unwrap(), Err("network".into()));
    let closed = tokio::time::timeout(Duration::from_secs(5), open.read(&mut buf)).await.unwrap();
    assert!(matches!(closed, Ok(0) | Err(_)));
    turn_off(&app).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_test_button_says_what_is_wrong() {
    let _turn = turn().await;
    let dir = tempfile::tempdir().unwrap();
    let server = Server::start().await;
    let app = app(dir.path(), &Default::default());
    let test = |req: Value| {
        let app = &app;
        async move { app.invoke("proxy_test", req).await.map(|_| ()).map_err(|e| e.split(':').next().unwrap().to_string()) }
    };
    let open = Socks::start(&server, None).await;
    assert_eq!(test(on(open.port)).await, Ok(()));
    assert_eq!(open.asked.lock().unwrap()[0], (3, "nowhere.local".into(), 80));
    let locked = Socks::start(&server, Some(("ana", "secret"))).await;
    assert_eq!(test(on(locked.port)).await, Err("proxy_auth_failed".into()));
    assert_eq!(test(on_as(locked.port, "ana", "nope")).await, Err("proxy_auth_failed".into()));
    assert_eq!(test(on_as(locked.port, "ana", "secret")).await, Ok(()));
    let mut elsewhere = on(open.port);
    elsewhere["server_url"] = json!("http://other.local");
    assert_eq!(test(elsewhere).await, Err("proxy_server_unreachable".into()));
    // Something that is not a proxy, and nothing at all.
    assert_eq!(test(on(server.port)).await, Err("proxy_unreachable".into()));
    let port = open.stop().await;
    assert_eq!(test(on(port)).await, Err("proxy_unreachable".into()));
    assert_eq!(test(json!({ "enabled": true, "host": "http://proxy", "port": 1 })).await, Err("invalid_input".into()));
    // Testing saves nothing.
    assert_eq!(app.invoke("proxy_get", Value::Null).await.unwrap()["enabled"], false);
    assert!(!dir.path().join(chat_core::proxy::FILE).exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_setting_is_kept_on_this_device() {
    let _turn = turn().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(chat_core::proxy::FILE);
    let server = Server::start().await;
    let first = app(dir.path(), &Default::default());
    for bad in [
        json!({ "enabled": true, "host": "", "port": 1080 }),
        json!({ "enabled": true, "host": "https://proxy", "port": 1080 }),
        json!({ "enabled": true, "host": "proxy", "port": 0 }),
        json!({ "enabled": true, "host": "proxy", "port": 65536 }),
    ] {
        assert!(first.invoke("proxy_set", bad).await.unwrap_err().starts_with("invalid_input"));
    }
    assert!(!file.exists());
    first.invoke("proxy_set", on_as(1, "ana", "secret")).await.unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
    first.exit().await;
    drop(first);
    // The next start of the app is on the proxy from its first connection.
    let direct = format!("http://127.0.0.1:{}", server.port);
    let next = app(dir.path(), &Default::default());
    let saved = next.invoke("proxy_get", Value::Null).await.unwrap();
    assert_eq!(saved, json!({ "supported": true, "enabled": true, "host": "127.0.0.1", "port": 1, "username": "ana", "has_password": true, "broken": false }));
    assert_eq!(check(&next, &direct).await, Err("proxy_unreachable".into()));
    drop(next);
    // A setting that cannot be read stops everything until the user decides.
    std::fs::write(&file, b"{").unwrap();
    let broken = app(dir.path(), &Default::default());
    assert_eq!(broken.invoke("proxy_get", Value::Null).await.unwrap()["broken"], true);
    assert_eq!(check(&broken, &direct).await, Err("proxy_unreachable".into()));
    assert_eq!(server.requests(), 0, "nothing connected directly");
    turn_off(&broken).await;
    assert_eq!(check(&broken, &direct).await, Ok(()));
    assert!(!file.exists());
}
