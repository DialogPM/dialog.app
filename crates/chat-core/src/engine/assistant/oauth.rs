//! OAuth 2.1 for MCP connectors: discovery of the authorization server, dynamic client
//! registration (RFC 7591), the authorization code flow with PKCE (S256) through the system
//! browser and a one-shot loopback listener, the token exchange and refreshes.
//!
//! Tokens and client secrets live only in [`OAuthSecret`], which is stored with the connector
//! in this device's encrypted database. They never go into errors, logs or events: every
//! error text here is written by us, at most with the server's short OAuth error code.

use std::time::Duration;

use base64::Engine as _;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
#[cfg(not(target_arch = "wasm32"))]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

use super::llm::check_url;
use super::mcp::{http_client, net_text, read_body};
use crate::proxy::Cut;
use crate::util::now_ms;

const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the loopback listener waits for the browser.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub const CALLBACK_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// A token this close to its expiry is refreshed before use.
const EXPIRY_MARGIN_MS: i64 = 60_000;

/// A connector's OAuth credentials (stored, never shown).
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct OAuthSecret {
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    /// The MCP address (RFC 8707 `resource`).
    pub resource: String,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// ms; None: the server did not say.
    #[serde(default)]
    pub expires_at: Option<i64>,
    /// A refresh failed: the owner has to connect the connector again.
    #[serde(default)]
    pub needs_reconnect: bool,
}

impl std::fmt::Debug for OAuthSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthSecret").field("token_endpoint", &self.token_endpoint).field("needs_reconnect", &self.needs_reconnect).finish_non_exhaustive()
    }
}

impl OAuthSecret {
    pub fn expired(&self) -> bool {
        self.expires_at.is_some_and(|t| now_ms() + EXPIRY_MARGIN_MS >= t)
    }
}

/// Where to authorize.
#[derive(Debug, Clone, PartialEq)]
pub struct AuthServer {
    pub authorization_endpoint: Url,
    pub token_endpoint: Url,
    pub registration_endpoint: Option<Url>,
    pub scope: Option<String>,
}

type Res<T> = std::result::Result<T, String>;

fn endpoint(raw: &str, what: &str) -> Res<Url> {
    check_url(raw).map_err(|_| format!("the connector's {what} address is not usable (https only)"))
}

/// A parameter of a `WWW-Authenticate` header (`name="value"` or `name=value`).
pub fn auth_param(header: &str, name: &str) -> Option<String> {
    let lower = header.to_ascii_lowercase();
    let mut from = 0;
    while let Some(pos) = lower[from..].find(name) {
        let start = from + pos;
        from = start + name.len();
        let before_ok = start == 0 || matches!(lower.as_bytes()[start - 1], b' ' | b',' | b'\t');
        let rest = header[from..].trim_start();
        if !before_ok || !rest.starts_with('=') {
            continue;
        }
        let rest = rest[1..].trim_start();
        let value = if let Some(q) = rest.strip_prefix('"') { q.split('"').next().unwrap_or("") } else { rest.split([',', ' ']).next().unwrap_or("") };
        return Some(value.to_string()).filter(|v| !v.is_empty());
    }
    None
}

async fn get_json(http: &reqwest::Client, url: &Url) -> Option<Value> {
    let resp = http.get(url.as_str()).header("accept", "application/json").send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = read_body(resp).await.ok()?;
    serde_json::from_slice::<Value>(&body).ok().filter(Value::is_object)
}

/// `{origin}/.well-known/{name}{path}` (RFC 8414 / RFC 9728 form) and, for a URL with a path,
/// also `{url}/.well-known/{name}`.
fn well_known(base: &Url, name: &str) -> Vec<Url> {
    let mut out = Vec::new();
    let path = base.path().trim_end_matches('/');
    let origin = base.origin().ascii_serialization();
    if let Ok(u) = Url::parse(&format!("{origin}/.well-known/{name}{path}")) {
        out.push(u);
    }
    if !path.is_empty() {
        if let Ok(u) = Url::parse(&format!("{origin}{path}/.well-known/{name}")) {
            out.push(u);
        }
        if let Ok(u) = Url::parse(&format!("{origin}/.well-known/{name}")) {
            out.push(u);
        }
    }
    out
}

/// Finds the authorization server of an MCP address that answered 401.
pub async fn discover(mcp: &Url, www_authenticate: Option<&str>) -> Res<AuthServer> {
    Cut::new().run(discover_uncut(mcp, www_authenticate)).await.map_err(|e| e.message)?
}

async fn discover_uncut(mcp: &Url, www_authenticate: Option<&str>) -> Res<AuthServer> {
    let http = http_client(HTTP_TIMEOUT)?;
    // 1. The protected resource's metadata names its authorization server.
    let mut prm: Option<Value> = None;
    if let Some(u) = www_authenticate.and_then(|h| auth_param(h, "resource_metadata")) {
        prm = get_json(&http, &endpoint(&u, "metadata")?).await;
    }
    if prm.is_none() {
        for u in well_known(mcp, "oauth-protected-resource") {
            if let Some(v) = get_json(&http, &u).await {
                prm = Some(v);
                break;
            }
        }
    }
    let issuer = match prm.as_ref().and_then(|p| p.pointer("/authorization_servers/0")).and_then(Value::as_str) {
        Some(s) => endpoint(s, "authorization server")?,
        None => Url::parse(&mcp.origin().ascii_serialization()).map_err(|_| "bad address".to_string())?,
    };
    let scope = www_authenticate.and_then(|h| auth_param(h, "scope")).or_else(|| {
        let list = prm.as_ref()?.get("scopes_supported")?.as_array()?;
        let s = list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ");
        Some(s).filter(|s| !s.is_empty())
    });
    // 2. The authorization server's metadata.
    let mut meta: Option<Value> = None;
    for name in ["oauth-authorization-server", "openid-configuration"] {
        for u in well_known(&issuer, name) {
            if let Some(v) = get_json(&http, &u).await {
                meta = Some(v);
                break;
            }
        }
        if meta.is_some() {
            break;
        }
    }
    let Some(meta) = meta else {
        // Last resort: the conventional paths on the server itself.
        let origin = issuer.origin().ascii_serialization();
        return Ok(AuthServer {
            authorization_endpoint: endpoint(&format!("{origin}/authorize"), "authorization")?,
            token_endpoint: endpoint(&format!("{origin}/token"), "token")?,
            registration_endpoint: Some(endpoint(&format!("{origin}/register"), "registration")?),
            scope,
        });
    };
    if let Some(methods) = meta.get("code_challenge_methods_supported").and_then(Value::as_array) {
        if !methods.iter().any(|m| m.as_str() == Some("S256")) {
            return Err("the connector's sign-in does not support PKCE (S256)".into());
        }
    }
    let field = |k: &str| meta.get(k).and_then(Value::as_str).map(str::to_string);
    Ok(AuthServer {
        authorization_endpoint: endpoint(&field("authorization_endpoint").ok_or("the connector's sign-in has no authorization address")?, "authorization")?,
        token_endpoint: endpoint(&field("token_endpoint").ok_or("the connector's sign-in has no token address")?, "token")?,
        registration_endpoint: field("registration_endpoint").map(|r| endpoint(&r, "registration")).transpose()?,
        scope,
    })
}

/// Registers Dialog as a public client (RFC 7591): (client_id, client_secret if one was issued).
pub async fn register(reg: &Url, redirect_uri: &str) -> Res<(String, Option<String>)> {
    Cut::new().run(register_uncut(reg, redirect_uri)).await.map_err(|e| e.message)?
}

async fn register_uncut(reg: &Url, redirect_uri: &str) -> Res<(String, Option<String>)> {
    let http = http_client(HTTP_TIMEOUT)?;
    let body = json!({
        "client_name": "Dialog",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    let resp = http.post(reg.as_str()).json(&body).send().await.map_err(|e| net_text(&e))?;
    let status = resp.status().as_u16();
    let v: Value = serde_json::from_slice(&read_body(resp).await?).unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        return Err(format!("the connector refused to register Dialog ({status}{})", oauth_error(&v)));
    }
    let id = v.get("client_id").and_then(Value::as_str).filter(|s| !s.is_empty()).ok_or("the connector's registration gave no client ID")?;
    Ok((id.to_string(), v.get("client_secret").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)))
}

/// The server's OAuth error code, short and safe (never a description that might echo input).
fn oauth_error(v: &Value) -> String {
    match v.get("error").and_then(Value::as_str) {
        Some(e) if e.len() <= 64 && e.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => format!(": {e}"),
        _ => String::new(),
    }
}

pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

fn random_b64(n: usize) -> String {
    let mut b = vec![0u8; n];
    rand::rng().fill_bytes(&mut b);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

pub fn s256(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn pkce() -> Pkce {
    let verifier = random_b64(32);
    let challenge = s256(&verifier);
    Pkce { verifier, challenge }
}

pub fn random_state() -> String {
    random_b64(24)
}

pub fn authorize_url(srv: &AuthServer, client_id: &str, redirect_uri: &str, challenge: &str, state: &str, resource: &str) -> String {
    let mut u = srv.authorization_endpoint.clone();
    {
        let mut q = u.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", state)
            .append_pair("resource", resource);
        if let Some(s) = &srv.scope {
            q.append_pair("scope", s);
        }
    }
    u.to_string()
}

#[derive(Debug, PartialEq)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub enum Callback {
    Code(String),
    /// The user refused (`access_denied`).
    Denied,
    /// Another OAuth error (its code).
    Error(String),
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const PAGE_OK: &str = "<!doctype html><meta charset=utf-8><title>Dialog</title><p style=\"font:16px system-ui;margin:3em\">You can return to Dialog.</p>";
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const PAGE_REFUSED: &str =
    "<!doctype html><meta charset=utf-8><title>Dialog</title><p style=\"font:16px system-ui;margin:3em\">Authorization was refused.</p>";

#[cfg(not(target_arch = "wasm32"))]
async fn answer(sock: &mut tokio::net::TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\ncache-control: no-store\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = sock.write_all(resp.as_bytes()).await;
    let _ = sock.shutdown().await;
}

/// Where the browser comes back after the sign-in: a socket on 127.0.0.1 (desktop).
#[cfg(not(target_arch = "wasm32"))]
pub type Listener = tokio::net::TcpListener;
/// A web page cannot listen on a port: connectors that need a sign-in are added in the
/// desktop app (they are not synced to the web client either; engine/assistant).
#[cfg(target_arch = "wasm32")]
pub enum Listener {}

/// Listens for the sign-in callback; returns the port.
#[cfg(not(target_arch = "wasm32"))]
pub async fn listen() -> Res<(Listener, u16)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|_| "cannot listen for the sign-in".to_string())?;
    let port = listener.local_addr().map_err(|_| "cannot listen for the sign-in".to_string())?.port();
    Ok((listener, port))
}

#[cfg(target_arch = "wasm32")]
pub async fn listen() -> Res<(Listener, u16)> {
    Err("signing in to a connector is only possible in the desktop app".to_string())
}

#[cfg(target_arch = "wasm32")]
pub async fn wait_callback(listener: Listener, _state: &str) -> Res<Callback> {
    match listener {}
}

/// Waits for the browser to come back to `http://127.0.0.1:{port}/callback` with `state`.
/// Anything else (another path, method or state) gets a 404 and the wait goes on.
#[cfg(not(target_arch = "wasm32"))]
pub async fn wait_callback(listener: Listener, state: &str) -> Res<Callback> {
    let wait = async {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { continue };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 2048];
            let read = crate::platform::rt::timeout(Duration::from_secs(5), async {
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                }
            })
            .await;
            if read.is_err() {
                continue;
            }
            let head = String::from_utf8_lossy(&buf).to_string();
            let mut first = head.lines().next().unwrap_or("").split_whitespace();
            let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
            let Ok(u) = Url::parse(&format!("http://127.0.0.1{target}")) else {
                answer(&mut sock, "400 Bad Request", "").await;
                continue;
            };
            let q: Vec<(String, String)> = u.query_pairs().into_owned().collect();
            let get = |k: &str| q.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
            if method != "GET" || u.path() != "/callback" || get("state").as_deref() != Some(state) {
                answer(&mut sock, "404 Not Found", "").await;
                continue;
            }
            if let Some(err) = get("error") {
                answer(&mut sock, "200 OK", PAGE_REFUSED).await;
                if err == "access_denied" {
                    return Callback::Denied;
                }
                let code: String = err.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(64).collect();
                return Callback::Error(code);
            }
            match get("code").filter(|c| !c.is_empty()) {
                Some(code) => {
                    answer(&mut sock, "200 OK", PAGE_OK).await;
                    return Callback::Code(code);
                }
                None => {
                    answer(&mut sock, "200 OK", PAGE_REFUSED).await;
                    return Callback::Error("no_code".into());
                }
            }
        }
    };
    crate::platform::rt::timeout(CALLBACK_TIMEOUT, wait).await.map_err(|_| "the sign-in was not completed in time".to_string())
}

async fn token_request(secret: &mut OAuthSecret, form: Vec<(&str, String)>) -> Res<()> {
    Cut::new().run(token_request_uncut(secret, form)).await.map_err(|e| e.message)?
}

async fn token_request_uncut(secret: &mut OAuthSecret, mut form: Vec<(&str, String)>) -> Res<()> {
    let token = endpoint(&secret.token_endpoint, "token")?;
    form.push(("client_id", secret.client_id.clone()));
    form.push(("resource", secret.resource.clone()));
    if let Some(s) = &secret.client_secret {
        form.push(("client_secret", s.clone()));
    }
    let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form.iter().map(|(k, v)| (*k, v.as_str()))).finish();
    let http = http_client(HTTP_TIMEOUT)?;
    let resp = http
        .post(token.as_str())
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(body)
        .send()
        .await
        .map_err(|e| net_text(&e))?;
    let status = resp.status().as_u16();
    let v: Value = serde_json::from_slice(&read_body(resp).await?).unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        return Err(format!("the connector's sign-in refused the token request ({status}{})", oauth_error(&v)));
    }
    let access = v.get("access_token").and_then(Value::as_str).filter(|t| !t.is_empty()).ok_or("the connector's sign-in gave no access token")?;
    secret.access_token = Some(access.to_string());
    if let Some(r) = v.get("refresh_token").and_then(Value::as_str).filter(|t| !t.is_empty()) {
        secret.refresh_token = Some(r.to_string());
    }
    secret.expires_at = v.get("expires_in").and_then(Value::as_i64).filter(|s| *s > 0).map(|s| now_ms() + s.min(10 * 365 * 86_400) * 1000);
    secret.needs_reconnect = false;
    Ok(())
}

/// Exchanges the authorization code for tokens.
pub async fn exchange_code(secret: &mut OAuthSecret, code: &str, verifier: &str, redirect_uri: &str) -> Res<()> {
    token_request(
        secret,
        vec![
            ("grant_type", "authorization_code".into()),
            ("code", code.into()),
            ("redirect_uri", redirect_uri.into()),
            ("code_verifier", verifier.into()),
        ],
    )
    .await
}

/// Gets a new access token with the refresh token.
pub async fn refresh(secret: &mut OAuthSecret) -> Res<()> {
    let rt = secret.refresh_token.clone().ok_or("no refresh token")?;
    token_request(secret, vec![("grant_type", "refresh_token".into()), ("refresh_token", rt)]).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn www_authenticate_params() {
        let h = r#"Bearer error="invalid_token", resource_metadata="https://x.example/.well-known/oauth-protected-resource/mcp", scope=read"#;
        assert_eq!(auth_param(h, "resource_metadata").as_deref(), Some("https://x.example/.well-known/oauth-protected-resource/mcp"));
        assert_eq!(auth_param(h, "scope").as_deref(), Some("read"));
        assert_eq!(auth_param(h, "realm"), None);
        assert_eq!(auth_param("Bearer", "scope"), None);
    }

    #[test]
    fn pkce_is_s256() {
        // base64url(sha256(verifier)) without padding, as computed by Python's hashlib.
        assert_eq!(s256("dBjftJeZ4CVP-mJ92K1HAvKwOMbfVkw9RA1RQlE3kTQ"), "8i-h0XKp-C_P8jvELkljRKlLEz0wa7Nq98xFwNmf_f8");
        let p = pkce();
        assert_eq!(p.verifier.len(), 43);
        assert_ne!(pkce().verifier, p.verifier);
    }

    #[test]
    fn well_known_forms() {
        let u = Url::parse("https://x.example/api/mcp").unwrap();
        let w: Vec<String> = well_known(&u, "oauth-protected-resource").iter().map(|u| u.to_string()).collect();
        assert_eq!(
            w,
            vec![
                "https://x.example/.well-known/oauth-protected-resource/api/mcp",
                "https://x.example/api/mcp/.well-known/oauth-protected-resource",
                "https://x.example/.well-known/oauth-protected-resource"
            ]
        );
        let root = Url::parse("https://as.example").unwrap();
        assert_eq!(well_known(&root, "openid-configuration").len(), 1);
    }

    #[test]
    fn secret_debug_hides_tokens() {
        let s = OAuthSecret {
            client_id: "c".into(),
            client_secret: Some("CLIENTSECRET".into()),
            authorization_endpoint: "https://a".into(),
            token_endpoint: "https://t".into(),
            resource: "https://r".into(),
            access_token: Some("ACCESSTOKEN".into()),
            refresh_token: Some("REFRESHTOKEN".into()),
            expires_at: None,
            needs_reconnect: false,
        };
        let d = format!("{s:?}");
        assert!(!d.contains("TOKEN") && !d.contains("SECRET"), "{d}");
    }
}
