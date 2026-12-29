//! Account security: alerts about newly linked devices, device names encrypted for the
//! account's own devices, approval of new password logins, spam reports and the
//! registration proof-of-work.

use std::rc::Rc;
use std::time::Duration;

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::messages::{message_from_row, MessageRow, MESSAGE_COLUMNS};
use super::Inner;
use crate::api::{ApiClient, ApiErrorOrNet, DeviceDto, DeviceInfoDto, LoginResp};
use crate::crypto::{self, b64, unb64, KdfParams};
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::{AccountInfo, Contact};

/// What the server stores as the name of a device whose real name is encrypted.
pub(super) const DEVICE_NAME_PLACEHOLDER: &str = "Dialog";
/// (device id, created_at) of the account's devices at the last check.
const KNOWN_DEVICES_KEY: &str = "known_devices";
const DEVICE_ALERTS_KEY: &str = "device_alerts";
/// (when our phone number went to another account, whether the user dismissed that).
const PHONE_MOVED_KEY: &str = "phone_moved";
/// This device's real name, until it is stored encrypted on the server.
const DEVICE_NAME_KEY: &str = "device_name";
const MAX_DEVICE_ALERTS: usize = 20;
/// A server asking for more work than this is refused (it would freeze the app).
const MAX_POW_BITS: u32 = 28;

/// Messages sent with a report, the longest text of one (characters) and the latest time the
/// server takes.
const REPORT_MESSAGES: i64 = 20;
const REPORT_TEXT: usize = 2000;
const REPORT_MAX_SENT_AT: i64 = 8_640_000_000_000_000;

/// A message as POST /v1/report takes it.
#[derive(Debug, Serialize, PartialEq)]
struct ReportMessage {
    from_reporter: bool,
    sent_at: i64,
    kind: &'static str,
    text: String,
}

fn report_message(m: &MessageRow) -> ReportMessage {
    let text: String = match &m.body {
        Some(b) if m.view_once == 0 => b.chars().take(REPORT_TEXT).collect(),
        _ => String::new(),
    };
    let kind = match m.kind.as_str() {
        // The server refuses a text message without text (here: a view-once text).
        "text" if text.trim().is_empty() => "other",
        "text" => "text",
        "image" => "image",
        "video" => "video",
        "voice" => "audio",
        "file" => "file",
        _ => "other",
    };
    // The sender's clock: an absurd time must not make the server refuse the report.
    ReportMessage { from_reporter: m.outgoing, sent_at: m.sent_at.clamp(0, REPORT_MAX_SENT_AT), kind, text }
}

/// A device that joined the account after this one (shown until dismissed).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NewDeviceAlert {
    pub device_id: u32,
    pub name: String,
    pub platform: String,
    pub created_at: i64,
}

/// A password login waiting for approval by one of our devices.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequestInfo {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub created_at: i64,
    pub expires_at: i64,
}

/// A password login of this device waiting for approval (see `login_wait_approval`).
pub struct PendingLogin {
    pub url: String,
    pub request_id: String,
    pub secret: String,
    pub wrap_key: Zeroizing<[u8; 32]>,
    pub kdf: KdfParams,
    pub registration_id: u32,
    pub password: Zeroizing<String>,
    pub device_name: String,
}

/// Trims a device name the way it is stored (at most 64 characters, "Dialog" when empty).
pub(super) fn clean_device_name(name: &str) -> String {
    let name: String = name.trim().chars().take(64).collect();
    if name.is_empty() {
        DEVICE_NAME_PLACEHOLDER.into()
    } else {
        name
    }
}

/// The device as announced to the server: the real name is uploaded encrypted afterwards.
pub(super) fn placeholder_device(platform: &str, registration_id: u32) -> DeviceDto {
    DeviceDto { name: DEVICE_NAME_PLACEHOLDER.into(), platform: platform.to_string(), registration_id }
}

impl Inner {
    // --- device names -------------------------------------------------------------------

    /// Remembers this device's name; it is uploaded encrypted at the next device check.
    pub(super) fn remember_device_name(&self, name: &str) {
        let _ = self.db.borrow().kv_set_json(DEVICE_NAME_KEY, &clean_device_name(name));
    }

    /// The readable name of a device: decrypted when encrypted, else the stored plaintext
    /// (devices that have not uploaded an encrypted name yet).
    pub(super) fn device_display_name(&self, d: &DeviceInfoDto) -> String {
        let decrypted = d.encrypted_name.as_deref().and_then(|e| {
            let s = self.session().ok()?;
            crypto::decrypt_device_name(&s.keys.device_name_key, &unb64(e).ok()?).ok()
        });
        decrypted.unwrap_or_else(|| d.name.clone())
    }

    /// Stores this device's name on the server, encrypted for the account's devices.
    pub(super) async fn upload_device_name(&self, name: &str) -> Result<()> {
        let s = self.session()?;
        let name = clean_device_name(name);
        let enc = crypto::encrypt_device_name(&s.keys.device_name_key, &name)?;
        let _: Value = s
            .api
            .put("/v1/devices/current", &json!({ "name": DEVICE_NAME_PLACEHOLDER, "encrypted_name": b64(&enc) }))
            .await?;
        self.db.borrow().kv_delete(DEVICE_NAME_KEY)?;
        Ok(())
    }

    pub(super) async fn fetch_devices(&self) -> Result<Vec<DeviceInfoDto>> {
        #[derive(Deserialize)]
        struct Resp {
            devices: Vec<DeviceInfoDto>,
            /// When another account confirmed our phone number; an older server does not say.
            #[serde(default)]
            phone_moved_at: Option<i64>,
        }
        let r: Resp = self.session()?.api.get("/v1/devices").await?;
        self.note_phone_moved(r.phone_moved_at)?;
        Ok(r.devices)
    }

    // --- new-device alerts --------------------------------------------------------------

    /// Compares the account's devices with the last check and records an alert for each
    /// device added since. The first check after this device joined only records the list
    /// (no alert for devices that existed before, nor for this device itself). Also uploads
    /// this device's encrypted name when the server does not have it yet.
    pub async fn check_devices(self: &Rc<Self>) -> Result<()> {
        let devices = self.fetch_devices().await?;
        let my_id = self.session()?.account.device_id;
        if let Some(me) = devices.iter().find(|d| d.device_id == my_id) {
            if me.encrypted_name.is_none() {
                let pending: Option<String> = self.db.borrow().kv_get_json(DEVICE_NAME_KEY)?;
                let name = pending.unwrap_or_else(|| me.name.clone());
                if let Err(e) = self.upload_device_name(&name).await {
                    log::warn!("upload encrypted device name: {e}");
                }
            }
        }
        let current: Vec<(u32, i64)> = devices.iter().map(|d| (d.device_id, d.created_at)).collect();
        let known: Option<Vec<(u32, i64)>> = self.db.borrow().kv_get_json(KNOWN_DEVICES_KEY)?;
        if let Some(known) = known {
            let mut alerts = self.device_alerts()?;
            let before = alerts.clone();
            for d in &devices {
                let key = (d.device_id, d.created_at);
                if d.device_id == my_id || known.contains(&key) {
                    continue;
                }
                if !alerts.iter().any(|a| (a.device_id, a.created_at) == key) {
                    alerts.push(NewDeviceAlert {
                        device_id: d.device_id,
                        name: self.device_display_name(d),
                        platform: d.platform.clone(),
                        created_at: d.created_at,
                    });
                }
            }
            // A new device uploads its encrypted name right after joining: refresh names.
            for a in alerts.iter_mut() {
                if let Some(d) = devices.iter().find(|d| (d.device_id, d.created_at) == (a.device_id, a.created_at)) {
                    a.name = self.device_display_name(d);
                }
            }
            if alerts.len() > MAX_DEVICE_ALERTS {
                alerts.drain(..alerts.len() - MAX_DEVICE_ALERTS);
            }
            if alerts != before {
                self.db.borrow().kv_set_json(DEVICE_ALERTS_KEY, &alerts)?;
                self.emit("device_alerts", &alerts);
            }
        }
        self.db.borrow().kv_set_json(KNOWN_DEVICES_KEY, &current)?;
        Ok(())
    }

    /// Devices added to the account since this device joined, not yet dismissed.
    pub fn device_alerts(&self) -> Result<Vec<NewDeviceAlert>> {
        Ok(self.db.borrow().kv_get_json(DEVICE_ALERTS_KEY)?.unwrap_or_default())
    }

    pub fn dismiss_device_alerts(&self) -> Result<()> {
        self.db.borrow().kv_delete(DEVICE_ALERTS_KEY)?;
        self.emit("device_alerts", &Vec::<NewDeviceAlert>::new());
        Ok(())
    }

    /// What the server says of our phone number: when it went to another account, None: it did not,
    /// or we have confirmed one since.
    fn note_phone_moved(&self, at: Option<i64>) -> Result<()> {
        let before: Option<(i64, bool)> = self.db.borrow().kv_get_json(PHONE_MOVED_KEY)?;
        if before.map(|b| b.0) == at {
            return Ok(());
        }
        match at {
            Some(at) => self.db.borrow().kv_set_json(PHONE_MOVED_KEY, &(at, false))?,
            None => self.db.borrow().kv_delete(PHONE_MOVED_KEY)?,
        }
        self.emit("phone_moved", &self.phone_moved()?);
        Ok(())
    }

    /// Whether to say that our phone number went to another account: until it is dismissed on this
    /// device.
    pub fn phone_moved(&self) -> Result<bool> {
        Ok(self.db.borrow().kv_get_json::<(i64, bool)>(PHONE_MOVED_KEY)?.is_some_and(|(_, dismissed)| !dismissed))
    }

    pub fn dismiss_phone_moved(&self) -> Result<()> {
        let moved: Option<(i64, bool)> = self.db.borrow().kv_get_json(PHONE_MOVED_KEY)?;
        if let Some((at, _)) = moved {
            self.db.borrow().kv_set_json(PHONE_MOVED_KEY, &(at, true))?;
        }
        self.emit("phone_moved", &false);
        Ok(())
    }

    /// Runs the device check in the background (after devices_changed or a reconnect).
    pub(super) fn spawn_device_check(self: &Rc<Self>) {
        let me = self.clone();
        crate::platform::rt::spawn_local(async move {
            if let Err(e) = me.check_devices().await {
                log::warn!("device check: {e}");
            }
        });
    }

    // --- approval of new logins -----------------------------------------------------------

    /// Remembers a login the server put on hold until one of our devices approves it.
    pub(super) fn hold_pending_login(&self, pending: PendingLogin) -> CoreError {
        *self.pending_login.borrow_mut() = Some(pending);
        CoreError::new(ErrorCode::ApprovalRequired, "approve this login on one of your other devices")
    }

    /// Waits until the held login is approved (then finishes it), denied or expired.
    pub async fn login_wait_approval(self: &Rc<Self>) -> Result<AccountInfo> {
        loop {
            let (url, request_id, secret) = match self.pending_login.borrow().as_ref() {
                Some(p) => (p.url.clone(), p.request_id.clone(), p.secret.clone()),
                None => return Err(CoreError::new(ErrorCode::Gone, "no login is waiting for approval")),
            };
            let api = ApiClient::new(&url, None);
            let r: std::result::Result<Value, ApiErrorOrNet> = api
                .send_json(
                    Method::POST,
                    "/v1/auth/login/poll",
                    Some(&json!({ "request_id": request_id, "secret": secret })),
                )
                .await;
            // Cancelled (or replaced) while we waited.
            if self.pending_login.borrow().as_ref().map(|p| p.request_id != request_id).unwrap_or(true) {
                return Err(CoreError::new(ErrorCode::Gone, "the login was cancelled"));
            }
            match r {
                Ok(v) if v.get("status").and_then(Value::as_str) == Some("approved") => {
                    let resp: LoginResp =
                        serde_json::from_value(v).map_err(|e| CoreError::internal(format!("decode login: {e}")))?;
                    let p = self.pending_login.borrow_mut().take().expect("checked above");
                    return self
                        .complete_password_login(&p.url, resp, &p.wrap_key, &p.kdf, p.registration_id, &p.password, &p.device_name)
                        .await;
                }
                Ok(_) => {} // still pending
                Err(ApiErrorOrNet::Api(e)) => {
                    *self.pending_login.borrow_mut() = None;
                    let err: CoreError = e.into();
                    return Err(match err.code {
                        ErrorCode::LoginDenied => err,
                        ErrorCode::Gone | ErrorCode::NotFound => {
                            CoreError::new(ErrorCode::Gone, "the login was not approved in time")
                        }
                        _ => err,
                    });
                }
                Err(ApiErrorOrNet::Net(e)) => {
                    log::info!("login approval poll: {e}");
                    crate::platform::rt::sleep(Duration::from_secs(3)).await;
                }
            }
        }
    }

    pub fn login_cancel_approval(&self) {
        *self.pending_login.borrow_mut() = None;
    }

    /// Logins of this account waiting for approval by one of its devices.
    pub async fn list_login_requests(&self) -> Result<Vec<LoginRequestInfo>> {
        #[derive(Deserialize)]
        struct Resp {
            requests: Vec<LoginRequestInfo>,
        }
        let r: Resp = self.session()?.api.get("/v1/account/login-requests").await?;
        Ok(r.requests)
    }

    pub async fn answer_login_request(&self, id: &str, approve: bool) -> Result<()> {
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(CoreError::invalid("invalid login request id"));
        }
        let _: Value = self
            .session()?
            .api
            .post(&format!("/v1/account/login-requests/{id}"), &json!({ "approve": approve }))
            .await?;
        self.refresh_login_requests().await;
        Ok(())
    }

    /// Emits `login_requests` with the pending logins (empty list when none or unsupported).
    pub(super) async fn refresh_login_requests(&self) {
        match self.list_login_requests().await {
            Ok(list) => self.emit("login_requests", &list),
            Err(e) if e.code == ErrorCode::NotFound => {}
            Err(e) => log::info!("login requests: {e}"),
        }
    }

    pub(super) fn spawn_login_requests_refresh(self: &Rc<Self>) {
        let me = self.clone();
        crate::platform::rt::spawn_local(async move { me.refresh_login_requests().await });
    }

    /// Turns "require approval for new logins" on or off.
    pub async fn set_login_approval(&self, enabled: bool) -> Result<()> {
        let _: Value = self.session()?.api.put("/v1/account/login-approval", &json!({ "enabled": enabled })).await?;
        Ok(())
    }

    // --- abuse ------------------------------------------------------------------------------

    /// Reports an account (stored on the server for review) and, with `block`, blocks it.
    /// `include_messages`: also send the last messages of the conversation with it, which the
    /// server's operator can then read; only when the user asked for it.
    pub async fn report_spam(
        &self,
        account_id: &str,
        block: bool,
        reason: Option<&str>,
        comment: Option<&str>,
        include_messages: bool,
    ) -> Result<Contact> {
        let s = self.session()?;
        if account_id == s.account.account_id {
            return Err(CoreError::invalid("cannot report your own account"));
        }
        let mut req = json!({ "account_id": account_id });
        if let Some(r) = reason {
            req["reason"] = r.into();
        }
        if let Some(c) = comment.map(str::trim).filter(|c| !c.is_empty()) {
            req["comment"] = c.into();
        }
        if include_messages {
            let messages = self.messages_for_report(account_id)?;
            if !messages.is_empty() {
                req["messages"] = serde_json::to_value(messages)?;
            }
        }
        let _: Value = s.api.post("/v1/report", &req).await?;
        if block {
            // Blocking needs the contact row (it may not exist for a stranger's request).
            self.ensure_contact(account_id).await?;
            self.set_blocked(account_id, true)
        } else {
            self.contact_model(account_id)
        }
    }

    /// The last messages of the direct conversation with `account_id`, oldest first, as a report
    /// carries them: no deleted, expired or system rows, and nothing of a view-once message but
    /// that there was one.
    fn messages_for_report(&self, account_id: &str) -> Result<Vec<ReportMessage>> {
        let Some(conv_id) = self.conversation_id_for_peer(account_id)? else {
            return Ok(Vec::new());
        };
        let mut rows: Vec<MessageRow> = {
            let db = self.db.borrow();
            let mut st = db.conn.prepare(&format!(
                "SELECT {MESSAGE_COLUMNS} FROM messages
                 WHERE conversation_id = ?1 AND deleted = 0 AND kind <> 'system' AND (expires_at IS NULL OR expires_at > ?2)
                 ORDER BY received_at DESC, rowid DESC LIMIT ?3"
            ))?;
            let rows = st
                .query_map(rusqlite::params![conv_id, crate::util::now_ms(), REPORT_MESSAGES], message_from_row)?
                .collect::<rusqlite::Result<_>>()?;
            rows
        };
        rows.reverse();
        Ok(rows.iter().map(report_message).collect())
    }

    /// Solves the server's registration proof-of-work, if it asks for one. Older servers
    /// without the endpoint need none.
    pub(super) async fn registration_pow(&self, api: &ApiClient) -> Result<Option<Value>> {
        #[derive(Deserialize)]
        struct Challenge {
            #[serde(default)]
            challenge: Option<String>,
            #[serde(default)]
            difficulty: u32,
        }
        let ch: Challenge = match api.post("/v1/accounts/challenge", &json!({})).await {
            Ok(c) => c,
            Err(e) if e.code == ErrorCode::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let Some(challenge_b64) = ch.challenge.filter(|_| ch.difficulty > 0) else {
            return Ok(None);
        };
        if ch.difficulty > MAX_POW_BITS {
            return Err(CoreError::internal("the server asks for too much registration work"));
        }
        let challenge = unb64(&challenge_b64)?;
        let bits = ch.difficulty;
        let nonce = crate::platform::rt::spawn_blocking(move || crypto::solve_pow(&challenge, bits))
            .await
            .map_err(|e| CoreError::internal(format!("proof-of-work task: {e}")))?;
        Ok(Some(json!({ "challenge": challenge_b64, "nonce": nonce })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Core, CoreConfig, EventSink};
    use rusqlite::params;
    use std::sync::Arc;

    struct NoEvents;
    impl EventSink for NoEvents {
        fn emit(&self, _: &str, _: serde_json::Value) {}
    }

    const PEER: &str = "11111111-1111-4111-8111-111111111111";

    /// (kind, body, outgoing, deleted, view_once), received in this order.
    fn insert(i: &Inner, n: i64, kind: &str, body: Option<&str>, outgoing: bool, deleted: bool, view_once: i64) {
        i.db.borrow()
            .conn
            .execute(
                "INSERT INTO messages (id, conversation_id, sender_account_id, outgoing, kind, body, status, sent_at, received_at, deleted, view_once)
                 VALUES (?1, 'c1', ?2, ?3, ?4, ?5, 'received', ?6, ?6, ?7, ?8)",
                params![format!("00000000-0000-4000-8000-{n:012}"), PEER, outgoing, kind, body, n, deleted, view_once],
            )
            .unwrap();
    }

    /// Shown until it is dismissed, again when the number goes once more, and not after we
    /// confirmed one.
    #[tokio::test]
    async fn the_phone_number_went_to_another_account() {
        use crate::engine::backup::test_support::core;
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = core(dir.path());
        core.run(|i| async move {
            i.note_phone_moved(None)?;
            assert!(!i.phone_moved()?);
            i.note_phone_moved(Some(5))?;
            i.note_phone_moved(Some(5))?;
            assert!(i.phone_moved()?);
            i.dismiss_phone_moved()?;
            i.note_phone_moved(Some(5))?;
            assert!(!i.phone_moved()?);
            i.note_phone_moved(Some(9))?;
            assert!(i.phone_moved()?);
            i.note_phone_moved(None)?;
            assert!(!i.phone_moved()?);
            Ok(())
        })
        .await
        .unwrap();
        let told: Vec<bool> = events.named("phone_moved").iter().map(|v| v == &json!(true)).collect();
        assert_eq!(told, [true, false, true, false]);
        core.shutdown().await;
    }

    #[tokio::test]
    async fn a_report_takes_the_last_messages_of_the_chat() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: Arc::new(NoEvents),
        })
        .unwrap();
        core.run(|i| async move {
            assert!(i.messages_for_report(PEER)?.is_empty(), "no conversation");
            {
                let db = i.db.borrow();
                db.conn.execute("INSERT INTO contacts (account_id, number, updated_at) VALUES (?1, '1234567812345678', 0)", [PEER]).unwrap();
                db.conn
                    .execute("INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, accepted) VALUES ('c1', 'direct', ?1, 0, 0, 1)", [PEER])
                    .unwrap();
            }
            for n in 1..=20 {
                insert(&i, n, "text", Some("old"), false, false, 0);
            }
            insert(&i, 21, "text", Some(&"a".repeat(3000)), true, false, 0);
            insert(&i, 22, "voice", None, false, false, 0);
            insert(&i, 23, "image", Some("caption"), false, false, 0);
            insert(&i, 24, "text", Some("secret"), false, false, 1);
            insert(&i, 25, "text", Some("gone"), false, true, 0);
            insert(&i, 26, "system", None, false, false, 0);

            let m = i.messages_for_report(PEER)?;
            assert_eq!(m.len(), 20);
            assert_eq!(m[0].sent_at, 5, "oldest first, deleted and system rows skipped");
            assert_eq!((m[16].from_reporter, m[16].kind, m[16].text.len()), (true, "text", REPORT_TEXT));
            assert_eq!((m[17].kind, m[17].text.as_str()), ("audio", ""));
            assert_eq!((m[18].kind, m[18].text.as_str()), ("image", "caption"));
            assert_eq!((m[19].kind, m[19].text.as_str()), ("other", ""), "nothing of a view-once message");
            Ok(())
        })
        .await
        .unwrap();
    }
}
