//! HTTP client for the server REST API (docs/API.md).

use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::crypto::KdfParams;
use crate::error::{CoreError, ErrorCode, Result};
use crate::proxy::Cut;

/// Largest JSON response body accepted from the server (attachments stream separately).
const MAX_RESPONSE_BYTES: usize = 16 << 20;
/// The media server's answer to a join (an SDP answer in JSON) is read up to this size.
const SFU_JOIN_MAX_BYTES: usize = 256 * 1024;

/// Whether `more` bytes still fit after `have` under `cap` (bodies read piece by piece).
fn fits_cap(have: usize, more: usize, cap: usize) -> bool {
    have.checked_add(more).is_some_and(|n| n <= cap)
}

#[derive(Clone)]
pub struct ApiClient {
    pub base: String,
    /// Shared with the clones, so a change of the proxy setting reaches them all.
    pools: std::sync::Arc<std::sync::Mutex<Pools>>,
    token: Option<String>,
}

/// The connection pools. They belong to one route (crate::proxy): after a change they are made
/// again, so that no request finds an open connection of the old one.
#[derive(Clone)]
struct Pools {
    generation: u64,
    http: reqwest::Client,
    /// Separate connection pool for anonymous (sealed sender) requests, so they never share a
    /// connection with requests that carry our token.
    sealed_http: reqwest::Client,
    /// Separate connection pool for map tiles (`map_tile`): anonymous, never on a connection
    /// that carried our token.
    tiles_http: reqwest::Client,
}

/// Error returned by the server, with the raw body kept for 409/410 handling.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    pub body: Value,
}

impl From<ApiError> for CoreError {
    fn from(e: ApiError) -> Self {
        let code = match e.status {
            StatusCode::UNAUTHORIZED if e.code == "totp_required" => ErrorCode::TotpRequired,
            StatusCode::UNAUTHORIZED if e.code == "invalid_totp" => ErrorCode::InvalidTotp,
            StatusCode::UNAUTHORIZED => ErrorCode::Unauthorized,
            StatusCode::NOT_FOUND => ErrorCode::NotFound,
            StatusCode::TOO_MANY_REQUESTS => ErrorCode::RateLimited,
            StatusCode::PAYLOAD_TOO_LARGE => ErrorCode::PayloadTooLarge,
            StatusCode::GONE => ErrorCode::Gone,
            StatusCode::FORBIDDEN if e.code == "registration_disabled" => ErrorCode::RegistrationDisabled,
            StatusCode::FORBIDDEN if e.code == "login_denied" => ErrorCode::LoginDenied,
            StatusCode::FORBIDDEN if e.code == "banned" => ErrorCode::Banned,
            StatusCode::FORBIDDEN => ErrorCode::Forbidden,
            StatusCode::CONFLICT if e.code == "too_many_devices" => ErrorCode::TooManyDevices,
            StatusCode::CONFLICT => ErrorCode::Conflict,
            StatusCode::BAD_REQUEST => ErrorCode::InvalidInput,
            s if s.is_server_error() => ErrorCode::Network,
            _ => ErrorCode::Internal,
        };
        let msg = if e.message.is_empty() { format!("server returned {}", e.status) } else { e.message };
        CoreError::new(code, msg)
    }
}

pub type ApiResult<T> = std::result::Result<T, ApiErrorOrNet>;

/// Either a structured server error or a transport failure.
#[derive(Debug)]
pub enum ApiErrorOrNet {
    Api(ApiError),
    Net(CoreError),
}

impl From<ApiErrorOrNet> for CoreError {
    fn from(e: ApiErrorOrNet) -> Self {
        match e {
            ApiErrorOrNet::Api(a) => a.into(),
            ApiErrorOrNet::Net(n) => n,
        }
    }
}

impl From<reqwest::Error> for ApiErrorOrNet {
    fn from(e: reqwest::Error) -> Self {
        ApiErrorOrNet::Net(CoreError::network(e.to_string()))
    }
}

impl From<CoreError> for ApiErrorOrNet {
    fn from(e: CoreError) -> Self {
        ApiErrorOrNet::Net(e)
    }
}

/// Sends a request built after `cut` was taken.
async fn send(cut: &Cut, rb: reqwest::RequestBuilder) -> Result<reqwest::Response> {
    match cut.run(rb.send()).await? {
        Ok(resp) => Ok(resp),
        Err(e) => Err(crate::proxy::explain(e).await),
    }
}

// ---------------------------------------------------------------------------
// Wire types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfoDto {
    pub name: String,
    pub version: String,
    pub registration_enabled: bool,
    #[serde(default)]
    pub phone_verification_enabled: bool,
    pub max_attachment_bytes: i64,
    /// Attachments can be uploaded in pieces (engine/attachment_transfer.rs). Absent on older
    /// servers: no.
    #[serde(default)]
    pub attachment_resumable: bool,
    pub max_devices: i64,
    /// The operator's setting: calls with people who are not our contacts go through the TURN
    /// relay only (engine/call_settings.rs). Absent on older servers: off.
    #[serde(default)]
    pub calls_relay_strangers: bool,
    /// The operator's setting: whether the user's own relay-only choice counts for calls
    /// (engine/call_settings.rs). Absent on older servers: it does.
    #[serde(default)]
    pub calls_relay_policy: crate::engine::RelayPolicy,
    /// The operator's rules for calls (engine/call_rules.rs, which reads them leniently: a wrong
    /// value must not cost the rest of this answer). Absent on older servers: the defaults.
    #[serde(default)]
    pub call_rules: Option<serde_json::Value>,
    /// Public key that signs the sender certificates of sealed messages.
    #[serde(default)]
    pub sealed_sender_trust_root: Option<String>,
    /// zkgroup server public parameters (private groups); absent on servers without them.
    #[serde(default)]
    pub zkgroup_public_params: Option<String>,
    /// The server has the private groups v2 API (docs/ZKGROUP-DESIGN.md).
    #[serde(default)]
    pub groups_v2: bool,
    /// The server wants new groups created as v2.
    #[serde(default)]
    pub groups_v2_default: bool,
    /// App versions the operator announces, per platform ("desktop" | "android" | "ios").
    #[serde(default)]
    pub client_versions: std::collections::HashMap<String, ClientVersionsDto>,
    /// Ed25519 keys that sign the operator's statements (engine/operator.rs); absent on
    /// servers without an admin API.
    #[serde(default)]
    pub operator_keys: Vec<String>,
    /// Map tiles through the server (GET /v1/tiles/...); absent when the server has none.
    #[serde(default)]
    pub tiles: Option<TilesInfoDto>,
    /// What the operator wants the apps' own settings to start as, while their user has not
    /// chosen (engine/call_settings.rs); absent on older servers.
    #[serde(default)]
    pub defaults: Option<ClientDefaultsDto>,
    /// The server keeps envelopes and attachments for a chosen short time, which stories need
    /// (engine/stories.rs). Absent on older servers: no stories.
    #[serde(default)]
    pub stories_enabled: bool,
    /// Stories for everyone, of the accounts the operator marked (engine/public_stories.rs).
    /// Absent on older servers: none.
    #[serde(default)]
    pub public_stories: bool,
    /// The server takes the note that an account posted a story (POST /v1/stories/posted).
    #[serde(default)]
    pub story_reports: bool,
    /// Phone numbers can be confirmed by sending a code to `phone_confirm_number`
    /// (engine/phone_confirm.rs). Absent on older servers: no.
    #[serde(default)]
    pub phone_confirm_enabled: bool,
    #[serde(default)]
    pub phone_confirm_number: Option<String>,
    /// The newest layout of the call statistics that the server takes with a rating
    /// (engine/calls.rs). Absent on older servers: the second.
    #[serde(default = "second_layout")]
    pub call_stats_version: i64,
}

fn second_layout() -> i64 {
    2
}

/// The `defaults` key of /v1/info: each value absent = the app's own default.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClientDefaultsDto {
    /// The caller's name on the phone's call screen and in call notifications.
    #[serde(default)]
    pub call_show_caller: Option<bool>,
    /// Calls listed in the phone's own call history (and called back from there).
    #[serde(default)]
    pub call_system_history: Option<bool>,
}

/// The `tiles` key of /v1/info.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TilesInfoDto {
    pub max_zoom: u8,
    #[serde(default)]
    pub attribution: String,
}

/// One platform's entry of `client_versions`: versions "major.minor.patch".
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClientVersionsDto {
    #[serde(default)]
    pub latest: Option<String>,
    #[serde(default)]
    pub min: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceDto {
    pub name: String,
    pub platform: String,
    pub registration_id: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct RegisterReq {
    pub kdf: KdfParams,
    pub auth_key: String,
    pub wrapped_account_key: String,
    pub identity_key: String,
    pub recovery_public_key: String,
    pub device: DeviceDto,
    /// Registration proof-of-work ({challenge, nonce}) when the server asks for one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pow: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RegisterResp {
    pub account_id: String,
    pub number: String,
    pub device_id: u32,
    pub token: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoginResp {
    pub account_id: String,
    pub number: String,
    pub device_id: u32,
    pub token: String,
    pub wrapped_account_key: String,
    #[serde(default)]
    pub identity_key: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecoverReq {
    pub number: String,
    pub challenge: String,
    pub signature: String,
    pub kdf: KdfParams,
    pub auth_key: String,
    pub wrapped_account_key: String,
    pub device: DeviceDto,
    /// The new recovery phrase's key and the copy of the account secret it opens
    /// (crypto::seal_recovery_box). Omitted for servers that do not replace the phrase.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_recovery_public_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_box: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PrivacyDto {
    pub last_seen: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AccountDto {
    pub account_id: String,
    pub number: String,
    #[serde(default)]
    pub phone: Option<String>,
    #[serde(default)]
    pub phone_verified: bool,
    #[serde(default)]
    pub discoverable_by_phone: bool,
    pub privacy: PrivacyDto,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub totp_enabled: bool,
    /// Current password parameters (changed when the password changes on any device).
    #[serde(default)]
    pub kdf: Option<crate::crypto::KdfParams>,
    #[serde(default)]
    pub wrapped_account_key: Option<String>,
    /// The copy of the account secret the recovery phrase opens, for an account recovered
    /// since the audit of 17 December 2026 (crypto::seal_recovery_box); None otherwise.
    #[serde(default)]
    pub recovery_box: Option<String>,
    /// New password logins need approval from one of the account's devices.
    #[serde(default)]
    pub login_approval: bool,
    /// Days without any connection after which the server deletes the account (0 = never).
    /// Missing from servers without inactive account deletion.
    #[serde(default)]
    pub inactive_delete_days: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceInfoDto {
    pub device_id: u32,
    pub name: String,
    pub platform: String,
    pub created_at: i64,
    pub last_seen_at: i64,
    #[serde(default)]
    pub current: bool,
    /// Real name encrypted with the account's device-name key (`name` is then a placeholder).
    #[serde(default)]
    pub encrypted_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedKeyDto {
    pub id: u32,
    pub public_key: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreKeyDto {
    pub id: u32,
    pub public_key: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct KeysUploadReq {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_prekey: Option<SignedKeyDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kyber_last_resort: Option<SignedKeyDto>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prekeys: Vec<PreKeyDto>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kyber_prekeys: Vec<SignedKeyDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct KeyCountDto {
    pub prekeys: i64,
    pub kyber_prekeys: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceBundleDto {
    pub device_id: u32,
    pub registration_id: u32,
    pub signed_prekey: SignedKeyDto,
    pub kyber_prekey: SignedKeyDto,
    #[serde(default)]
    pub prekey: Option<PreKeyDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BundlesDto {
    pub identity_key: String,
    pub devices: Vec<DeviceBundleDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DirectoryEntryDto {
    pub account_id: String,
    pub number: String,
    pub identity_key: String,
    #[serde(default)]
    pub username: Option<String>,
    /// The name looked up is an alias of the account (engine/aliases.rs): this one.
    #[serde(default)]
    pub via_alias: Option<String>,
    /// The display name the account gave that alias, if any.
    #[serde(default)]
    pub alias_name: Option<String>,
    /// The badge of an official account (engine/operator.rs), as the server claims it.
    #[serde(default)]
    pub badge: Option<crate::engine::operator::BadgeDto>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PhoneMatchDto {
    pub hash: String,
    pub account_id: String,
    pub number: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProfileDto {
    pub data: String,
    #[serde(default)]
    pub avatar_id: Option<String>,
    #[serde(default)]
    pub updated_at: i64,
    /// The badge of an official account (engine/operator.rs), as the server claims it.
    #[serde(default)]
    pub badge: Option<crate::engine::operator::BadgeDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OutgoingMessageDto {
    pub device_id: u32,
    pub registration_id: u32,
    #[serde(rename = "type")]
    pub kind: u8,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SendReq {
    pub timestamp: i64,
    pub online: bool,
    pub messages: Vec<OutgoingMessageDto>,
    /// Set on an incoming-call offer: offline devices of the callee get a call push carrying
    /// only this id (server API section 14). The content itself stays encrypted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// Set on call signalling that follows an offer: delivered and stored as usual, but the
    /// server sends no push for it (it would show "New message" on the callee's phone).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_push: bool,
    /// The message was sent without sound: the server marks the push it may send as quiet (an
    /// iPhone's alert is shown by the system before the app can decide). Absent unless set, and
    /// ignored by older servers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// How long the server keeps the message if it is not delivered (stories). Absent: as long
    /// as any message; ignored by older servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_seconds: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct RecipientDto {
    pub account_id: String,
    pub device_id: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub registration_id: u32,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupSendReq {
    pub timestamp: i64,
    pub online: bool,
    pub content: String,
    pub recipients: Vec<RecipientDto>,
    /// As [`SendReq::quiet`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Envelope {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: u8,
    pub source_account: String,
    pub source_device: u32,
    #[serde(default)]
    pub destination_device: u32,
    #[serde(default)]
    pub group_id: Option<String>,
    pub timestamp: i64,
    #[serde(default)]
    pub server_timestamp: i64,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupSettingsDto {
    pub only_admins_send: bool,
    pub only_admins_edit: bool,
    #[serde(default)]
    pub disappearing_seconds: i64,
    #[serde(default)]
    pub hide_members: bool,
    #[serde(default)]
    pub member_names: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupMemberDto {
    pub account_id: String,
    pub role: String,
    #[serde(default)]
    pub joined_at: i64,
    #[serde(default)]
    pub added_by: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupDto {
    pub group_id: String,
    pub revision: i64,
    pub metadata: String,
    #[serde(default)]
    pub avatar_id: Option<String>,
    #[serde(default)]
    pub created_by: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    pub settings: GroupSettingsDto,
    pub members: Vec<GroupMemberDto>,
    /// The group's invite link, when it has one.
    #[serde(default)]
    pub invite: Option<GroupInviteDto>,
    /// Pending join requests (admins only, 0 for members).
    #[serde(default)]
    pub join_requests: i64,
    /// The name under which the group is public (anyone finds and joins it), if any.
    #[serde(default)]
    pub public_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupInviteDto {
    pub approval: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupRefDto {
    pub group_id: String,
    pub revision: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultRecordDto {
    pub id: String,
    pub data: Option<String>,
    #[serde(default, skip_serializing)]
    pub seq: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VaultPageDto {
    pub records: Vec<VaultRecordDto>,
    pub more: bool,
}

/// An upload in pieces, as the server sees it.
#[derive(Debug, Clone, Deserialize)]
pub struct UploadStatusDto {
    pub received: u64,
    #[serde(default)]
    pub complete: bool,
    /// Sizes the server takes (the last piece may be smaller).
    pub piece_min: u64,
    pub piece_max: u64,
}

/// An attachment, or the rest of it, as it arrives.
pub struct AttachmentBody {
    /// The first byte of the body; 0: the whole attachment.
    pub start: u64,
    /// Size of the whole attachment, when the server says.
    pub total: Option<u64>,
    pub etag: Option<String>,
    pub chunks: Body,
}

/// A response body read piece by piece, broken off when the proxy setting changes.
pub struct Body {
    chunks: crate::platform::http::Chunks,
    cut: Cut,
}

impl Body {
    fn new(resp: reqwest::Response, cut: Cut) -> Self {
        Self { chunks: crate::platform::http::Chunks::new(resp), cut }
    }

    pub async fn next(&mut self) -> Result<Option<bytes::Bytes>> {
        Ok(self.cut.run(self.chunks.next()).await??)
    }
}

/// First byte and whole size of `bytes 5-9/10`.
fn parse_content_range(v: &str) -> Option<(u64, u64)> {
    let (range, total) = v.strip_prefix("bytes ")?.split_once('/')?;
    let (start, _) = range.split_once('-')?;
    Some((start.trim().parse().ok()?, total.trim().parse().ok()?))
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

impl Pools {
    fn new() -> Self {
        // Read before the route: if it changes in between, the pools are only made once more.
        let generation = crate::proxy::generation();
        let build = || {
            // Never follow redirects: reqwest keeps Authorization on a same-host redirect
            // (https -> http included) and never strips our own auth headers (platform::http).
            let b = crate::platform::http::client_builder(Duration::from_secs(10), Duration::from_secs(60));
            // A browser sends its own User-Agent.
            #[cfg(not(target_arch = "wasm32"))]
            let b = b.user_agent(concat!("Dialog/", env!("CARGO_PKG_VERSION")));
            b.build()
                .expect("http client")
        };
        Self { generation, http: build(), sealed_http: build(), tiles_http: build() }
    }
}

impl ApiClient {
    pub fn new(base: &str, token: Option<String>) -> Self {
        Self { base: base.trim_end_matches('/').to_string(), pools: std::sync::Arc::new(std::sync::Mutex::new(Pools::new())), token }
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    pub fn with_token(&self, token: String) -> Self {
        Self { base: self.base.clone(), pools: self.pools.clone(), token: Some(token) }
    }

    /// The pools of the current route.
    fn pools(&self) -> Pools {
        let mut pools = self.pools.lock().unwrap_or_else(|e| e.into_inner());
        if pools.generation != crate::proxy::generation() {
            *pools = Pools::new();
        }
        pools.clone()
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        let mut rb = crate::platform::http::request(self.pools().http.request(method, self.url(path)));
        if let Some(t) = &self.token {
            rb = rb.bearer_auth(t);
        }
        rb
    }

    /// Reads a JSON response body of at most `MAX_RESPONSE_BYTES` (a server must not be able
    /// to make the client allocate without bound).
    async fn body_limited(resp: reqwest::Response, cut: &Cut) -> ApiResult<Vec<u8>> {
        use futures_util::StreamExt;
        let too_large = || ApiErrorOrNet::Net(CoreError::internal("response too large"));
        if resp.content_length().is_some_and(|n| n > MAX_RESPONSE_BYTES as u64) {
            return Err(too_large());
        }
        let mut stream = resp.bytes_stream();
        let mut buf = Vec::new();
        while let Some(chunk) = cut.run(stream.next()).await? {
            let chunk = chunk?;
            if buf.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(too_large());
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    }

    async fn check(resp: reqwest::Response) -> ApiResult<reqwest::Response> {
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        Err(ApiErrorOrNet::Api(ApiError {
            status,
            code: body.get("error").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
            message: body.get("message").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
            body,
        }))
    }

    pub async fn send_json<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> ApiResult<T> {
        let cut = Cut::new();
        let mut rb = self.request(method, path);
        if let Some(b) = body {
            rb = rb.json(b);
        }
        let resp = Self::check(send(&cut, rb).await?).await?;
        if resp.status() == StatusCode::NO_CONTENT {
            return serde_json::from_value(Value::Null)
                .map_err(|e| ApiErrorOrNet::Net(CoreError::internal(format!("decode: {e}"))));
        }
        let bytes = Self::body_limited(resp, &cut).await?;
        let v: Value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .map_err(|e| ApiErrorOrNet::Net(CoreError::internal(format!("decode: {e}"))))?
        };
        serde_json::from_value(v).map_err(|e| ApiErrorOrNet::Net(CoreError::internal(format!("decode {path}: {e}"))))
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        Ok(self.send_json::<(), T>(Method::GET, path, None).await?)
    }

    pub async fn post<B: Serialize + ?Sized, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T> {
        Ok(self.send_json(Method::POST, path, Some(body)).await?)
    }

    pub async fn put<B: Serialize + ?Sized, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T> {
        Ok(self.send_json(Method::PUT, path, Some(body)).await?)
    }

    pub async fn delete<B: Serialize + ?Sized>(&self, path: &str, body: Option<&B>) -> Result<()> {
        let _: Value = self.send_json(Method::DELETE, path, body).await?;
        Ok(())
    }

    // --- specific endpoints -------------------------------------------------

    pub async fn info(&self) -> Result<ServerInfoDto> {
        self.get("/v1/info").await
    }

    /// Joins a large call at the media server (`POST {sfu}/v1/join`, server-sfu/src/server.rs):
    /// anonymous (the admission token is in the body; our account token never goes there), at
    /// most 256 KiB back. The HTTP status and the media server's error code on failure.
    pub async fn sfu_join(&self, sfu_url: &str, body: &Value) -> std::result::Result<Value, (u16, String)> {
        use futures_util::StreamExt;
        let url = format!("{}/v1/join", sfu_url.trim_end_matches('/'));
        let cut = Cut::new();
        let resp = send(&cut, self.pools().tiles_http.post(url).json(body)).await.map_err(|e| (0, e.to_string()))?;
        let status = resp.status().as_u16();
        // Read with the cap: the body is never held whole before it is measured (the media
        // server is another machine than our server, and may be anyone's).
        if resp.content_length().is_some_and(|n| n > SFU_JOIN_MAX_BYTES as u64) {
            return Err((status, "too_large".into()));
        }
        let mut stream = resp.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = cut.run(stream.next()).await.map_err(|e| (status, e.to_string()))? {
            let chunk = chunk.map_err(|e| (status, format!("network: {e}")))?;
            if !fits_cap(bytes.len(), chunk.len(), SFU_JOIN_MAX_BYTES) {
                return Err((status, "too_large".into()));
            }
            bytes.extend_from_slice(&chunk);
        }
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if !(200..300).contains(&status) {
            let code = v.get("error").and_then(Value::as_str).unwrap_or("unavailable").chars().take(32).collect();
            return Err((status, code));
        }
        Ok(v)
    }

    /// One map tile (PNG) through the server's tile cache (engine/maps.rs): anonymous (no
    /// token, a connection pool of its own), at most 1 MiB.
    pub async fn map_tile(&self, z: u8, x: u32, y: u32) -> Result<Vec<u8>> {
        use futures_util::StreamExt;
        let cut = Cut::new();
        let resp = send(&cut, self.pools().tiles_http.get(self.url(&format!("/v1/tiles/{z}/{x}/{y}.png")))).await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(CoreError::new(if status == StatusCode::NOT_FOUND { ErrorCode::NotFound } else { ErrorCode::Network }, format!("tile: HTTP {}", status.as_u16())));
        }
        let mut stream = resp.bytes_stream();
        let mut buf = Vec::new();
        while let Some(chunk) = cut.run(stream.next()).await? {
            let chunk = chunk.map_err(ApiErrorOrNet::from)?;
            if buf.len() + chunk.len() > 1 << 20 {
                return Err(CoreError::internal("tile too large"));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    }

    /// Anonymous request authorized by the recipient's unidentified access key.
    async fn sealed_json<B: Serialize + ?Sized, T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        access_key: &[u8; 16],
        body: Option<&B>,
    ) -> ApiResult<T> {
        let cut = Cut::new();
        let mut rb = crate::platform::http::request(self.pools().sealed_http.request(method, self.url(path))).header("Unidentified-Access-Key", crate::crypto::b64(access_key));
        if let Some(b) = body {
            rb = rb.json(b);
        }
        let resp = Self::check(send(&cut, rb).await?).await?;
        let bytes = Self::body_limited(resp, &cut).await?;
        let v: Value = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) };
        serde_json::from_value(v).map_err(|e| ApiErrorOrNet::Net(CoreError::internal(format!("decode {path}: {e}"))))
    }

    /// Anonymous private-group (v2) request, authorized by a zkgroup presentation in the
    /// Group-Auth header (never the account token: the server must not link us to the group).
    pub async fn group_v2_json<T: DeserializeOwned>(&self, method: Method, path: &str, auth: &str, body: Option<&Value>) -> ApiResult<T> {
        let cut = Cut::new();
        let mut rb = crate::platform::http::request(self.pools().sealed_http.request(method, self.url(path))).header("Group-Auth", auth);
        if let Some(b) = body {
            rb = rb.json(b);
        }
        let resp = Self::check(send(&cut, rb).await?).await?;
        let bytes = Self::body_limited(resp, &cut).await?;
        let v: Value = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).unwrap_or(Value::Null) };
        serde_json::from_value(v).map_err(|e| ApiErrorOrNet::Net(CoreError::internal(format!("decode {path}: {e}"))))
    }

    pub async fn put_sealed_messages(&self, account_id: &str, access_key: &[u8; 16], req: &SendReq) -> ApiResult<Value> {
        self.sealed_json(Method::PUT, &format!("/v1/sealed/messages/{account_id}"), access_key, Some(req)).await
    }

    pub async fn get_sealed_keys(&self, account_id: &str, device: &str, access_key: &[u8; 16]) -> ApiResult<BundlesDto> {
        self.sealed_json::<(), _>(Method::GET, &format!("/v1/sealed/keys/{account_id}/{device}"), access_key, None).await
    }

    /// Unauthenticated GET on the anonymous connection pool (key transparency lookups must not
    /// tell the server who is asking).
    pub async fn get_anonymous<T: DeserializeOwned>(&self, path: &str) -> ApiResult<T> {
        let cut = Cut::new();
        let resp = Self::check(send(&cut, crate::platform::http::request(self.pools().sealed_http.get(self.url(path)))).await?).await?;
        let bytes = Self::body_limited(resp, &cut).await?;
        serde_json::from_slice(&bytes).map_err(|e| ApiErrorOrNet::Net(CoreError::internal(format!("decode {path}: {e}"))))
    }

    pub async fn put_messages(&self, account_id: &str, req: &SendReq) -> ApiResult<Value> {
        self.send_json(Method::PUT, &format!("/v1/messages/{account_id}"), Some(req)).await
    }

    pub async fn put_group_messages(&self, group_id: &str, req: &GroupSendReq) -> ApiResult<Value> {
        self.send_json(Method::PUT, &format!("/v1/groups/{group_id}/messages"), Some(req)).await
    }

    /// Uploads a small encrypted file (an avatar) in one go.
    pub async fn upload_attachment(&self, data: Vec<u8>, kind: &str) -> Result<String> {
        let size = data.len() as u64;
        let (id, _) = self
            .create_attachment(size, kind, false, None)
            .await
            .map_err(|e| e.context("creating the attachment (POST /v1/attachments)"))?;
        self.put_attachment(&id, data.into(), size)
            .await
            .map_err(|e| e.context("uploading the attachment (PUT /v1/attachments)"))?;
        Ok(id)
    }

    /// Announces an attachment. `resumable` asks to send it in pieces; false back: an older
    /// server, which wants it whole (`put_attachment`). `ttl`: seconds the server keeps it;
    /// None: as long as any attachment.
    pub async fn create_attachment(&self, size: u64, kind: &str, resumable: bool, ttl: Option<i64>) -> Result<(String, bool)> {
        #[derive(Deserialize)]
        struct Created {
            id: String,
            #[serde(default)]
            upload: Option<Value>,
        }
        let mut req = serde_json::json!({ "size": size, "kind": kind });
        if resumable {
            req["resumable"] = true.into();
        }
        if let Some(t) = ttl {
            req["ttl_seconds"] = t.into();
        }
        let created: Created = self.post("/v1/attachments", &req).await?;
        // It goes into paths.
        if created.id.is_empty() || !created.id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(CoreError::internal("bad attachment id"));
        }
        Ok((created.id, resumable && created.upload.is_some_and(|u| u.is_object())))
    }

    /// The whole attachment, `size` bytes.
    pub async fn put_attachment(&self, id: &str, body: reqwest::Body, size: u64) -> Result<()> {
        let cut = Cut::new();
        let rb = self
            .request(Method::PUT, &format!("/v1/attachments/{id}"))
            .timeout(Duration::from_secs(600))
            .header("Content-Type", "application/octet-stream");
        // A streamed body does not know its length, and the server wants it. A browser sets it.
        #[cfg(not(target_arch = "wasm32"))]
        let rb = rb.header("Content-Length", size);
        #[cfg(target_arch = "wasm32")]
        let _ = size;
        let sent: ApiResult<()> = async { Self::check(send(&cut, rb.body(body)).await?).await.map(|_| ()) }.await;
        Ok(sent?)
    }

    /// How much of an upload in pieces the server holds.
    pub async fn upload_status(&self, id: &str) -> ApiResult<UploadStatusDto> {
        self.send_json::<(), _>(Method::GET, &format!("/v1/attachments/{id}/upload"), None).await
    }

    /// The next piece of an upload; returns how much the server holds with it.
    pub async fn upload_piece(&self, id: &str, offset: u64, piece: bytes::Bytes) -> ApiResult<u64> {
        #[derive(Deserialize)]
        struct Received {
            received: u64,
        }
        // Down to 16 KiB/s; slower, the next try is with a smaller piece.
        let timeout = Duration::from_secs(60 + piece.len() as u64 / (16 << 10));
        let cut = Cut::new();
        let rb = self
            .request(Method::PUT, &format!("/v1/attachments/{id}/upload?offset={offset}"))
            .timeout(timeout)
            .header("Content-Type", "application/octet-stream")
            .body(piece);
        let resp = send(&cut, rb).await?;
        let bytes = Self::body_limited(Self::check(resp).await?, &cut).await?;
        let r: Received = serde_json::from_slice(&bytes).map_err(|e| ApiErrorOrNet::Net(CoreError::internal(format!("decode: {e}"))))?;
        Ok(r.received)
    }

    /// All pieces are there; the server puts them together and checks the digest.
    pub async fn complete_upload(&self, id: &str, digest: &[u8; 32]) -> ApiResult<()> {
        let cut = Cut::new();
        let rb = self
            .request(Method::POST, &format!("/v1/attachments/{id}/upload/complete"))
            .timeout(Duration::from_secs(600))
            .json(&serde_json::json!({ "sha256": hex::encode(digest) }));
        let resp = send(&cut, rb).await?;
        Self::check(resp).await.map(|_| ())
    }

    pub async fn cancel_upload(&self, id: &str) -> Result<()> {
        self.delete::<()>(&format!("/v1/attachments/{id}/upload"), None).await
    }

    /// An attachment from byte `from` on. The answer says where it really begins: older servers
    /// always send all of it.
    pub async fn attachment_from(&self, id: &str, from: u64) -> ApiResult<AttachmentBody> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(ApiErrorOrNet::Net(CoreError::invalid("bad attachment id")));
        }
        let cut = Cut::new();
        let mut req = self.request(Method::GET, &format!("/v1/attachments/{id}")).timeout(Duration::from_secs(1800));
        if from > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={from}-"));
        }
        let resp = Self::check(send(&cut, req).await?).await?;
        let header = |name| resp.headers().get(name).and_then(|v: &reqwest::header::HeaderValue| v.to_str().ok()).map(str::to_string);
        let etag = header(reqwest::header::ETAG);
        let (start, total) = if resp.status() == StatusCode::PARTIAL_CONTENT {
            let range = header(reqwest::header::CONTENT_RANGE);
            let (start, total) = range.as_deref().and_then(parse_content_range).unwrap_or((from, 0));
            // Without a size it cannot be told whether it is the same: taken as not.
            (start.max(1), Some(total))
        } else {
            (0, resp.content_length().filter(|n| *n > 0))
        };
        Ok(AttachmentBody { start, total, etag, chunks: Body::new(resp, cut) })
    }

    pub async fn download_attachment(&self, id: &str, max: usize) -> Result<Vec<u8>> {
        if !id.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(CoreError::invalid("bad attachment id"));
        }
        let cut = Cut::new();
        let resp = send(&cut, self.request(Method::GET, &format!("/v1/attachments/{id}")).timeout(Duration::from_secs(600))).await?;
        let mut body = Body::new(Self::check(resp).await?, cut);
        let mut out = Vec::new();
        while let Some(chunk) = body.next().await? {
            out.extend_from_slice(&chunk);
            if out.len() > max {
                return Err(CoreError::new(ErrorCode::PayloadTooLarge, "attachment too large"));
            }
        }
        Ok(out)
    }

    /// The video of a notice of the operator (engine/operator.rs), from byte `from` on, piece by
    /// piece. Also returns where the answer really begins: 0 when the server sends it all.
    pub async fn notice_media(&self, id: i64, from: u64) -> Result<(Body, u64)> {
        let cut = Cut::new();
        let mut req = self.request(Method::GET, &format!("/v1/notices/{id}/media")).timeout(Duration::from_secs(1800));
        if from > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={from}-"));
        }
        let resp = Self::check(send(&cut, req).await?).await?;
        let start = if resp.status() == reqwest::StatusCode::PARTIAL_CONTENT { from } else { 0 };
        Ok((Body::new(resp, cut), start))
    }

    /// WebSocket URL for this server (http→ws, https→wss).
    pub fn ws_url(&self) -> String {
        let base = if let Some(rest) = self.base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = self.base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            self.base.clone()
        };
        format!("{base}/v1/ws")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_ranges() {
        assert_eq!(parse_content_range("bytes 5-9/10"), Some((5, 10)));
        for bad in ["bytes */10", "bytes 5-9/*", "items 5-9/10", "5-9/10", "bytes 5/10", ""] {
            assert_eq!(parse_content_range(bad), None, "{bad}");
        }
    }

    /// Bodies read piece by piece stop at their cap, whatever the pieces' sizes.
    #[test]
    fn capped_bodies() {
        assert!(fits_cap(0, SFU_JOIN_MAX_BYTES, SFU_JOIN_MAX_BYTES));
        assert!(!fits_cap(1, SFU_JOIN_MAX_BYTES, SFU_JOIN_MAX_BYTES));
        assert!(!fits_cap(SFU_JOIN_MAX_BYTES, 1, SFU_JOIN_MAX_BYTES));
        assert!(fits_cap(SFU_JOIN_MAX_BYTES - 1, 1, SFU_JOIN_MAX_BYTES));
        assert!(!fits_cap(usize::MAX, 2, SFU_JOIN_MAX_BYTES));
    }
}
