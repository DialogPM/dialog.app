//! Registration, login, recovery, keys and account settings.

use std::rc::Rc;
use std::time::Duration;

use libsignal_protocol::{
    kem, GenericSignedPreKey, KeyPair, KyberPreKeyId, KyberPreKeyRecord, PreKeyId, PreKeyRecord,
    SignedPreKeyId, SignedPreKeyRecord, Timestamp,
};
use rand::Rng;
use rusqlite::params;
use serde::Deserialize;
use serde_json::json;

use super::security::{self, PendingLogin};
use super::Inner;
use crate::api::*;
use crate::crypto::{self, b64, unb64, AccountKeys, AccountSecret, KdfParams};
use crate::error::{Context, CoreError, ErrorCode, Result};
use crate::model::*;
use crate::util::{normalize_number, normalize_server_url, now_ms};

const PREKEY_BATCH: u32 = 100;
const KYBER_BATCH: u32 = 50;
const PREKEY_LOW: i64 = 20;
const SIGNED_PREKEY_ROTATION_MS: i64 = 7 * 24 * 3600 * 1000;

pub(super) async fn derive_password(password: String, kdf: KdfParams) -> Result<crypto::PasswordKeys> {
    crate::platform::rt::spawn_blocking(move || crypto::derive_password_keys(&password, &kdf))
        .await
        .ctx("password derivation task")?
}

/// The periods offered for the deletion of an inactive account, in days (0 = never).
pub const INACTIVE_DELETE_CHOICES: [i64; 8] = [30, 60, 90, 365, 730, 1095, 1825, 0];

/// The account secret behind the 24 words and the seed passphrase (Argon2id: off the UI thread).
async fn derive_seed_secret(entropy: AccountSecret, passphrase: String) -> Result<AccountSecret> {
    if passphrase.is_empty() {
        return Ok(entropy);
    }
    let passphrase = zeroize::Zeroizing::new(passphrase);
    crate::platform::rt::spawn_blocking(move || crypto::apply_seed_passphrase(&entropy, &passphrase))
        .await
        .ctx("seed passphrase derivation task")?
}

/// New passwords must meet the password rules (see util::password_problems).
fn validate_password(password: &str) -> Result<()> {
    let problems = crate::util::password_problems(password);
    if !problems.is_empty() {
        return Err(CoreError::new(ErrorCode::WeakPassword, format!("password too weak: {}", problems.join(", "))));
    }
    Ok(())
}

/// The device as sent to the server: a placeholder name (the real one is uploaded encrypted
/// for the account's own devices right after login, see security.rs).
fn device_dto(platform: &str, registration_id: u32) -> DeviceDto {
    security::placeholder_device(platform, registration_id)
}

fn new_registration_id() -> u32 {
    rand::rng().random_range(1..16380)
}

/// How long each of the two attempts to unlink this device may take when signing out.
const UNLINK_TIMEOUT: Duration = Duration::from_secs(8);

/// `DELETE /v1/devices/{device_id}` of the device `api` is signed in as, tried once more after
/// a second when the server could not be reached. A phone that changed networks may still hold
/// a dead connection: the second attempt opens a new one. "Unauthorized" means it is already
/// unlinked (also when the first attempt arrived and only its answer was lost).
async fn unlink_self(api: &ApiClient, device_id: u32, timeout: Duration) -> Result<()> {
    let path = format!("/v1/devices/{device_id}");
    let attempt = |api: ApiClient| {
        let path = path.clone();
        async move {
            match crate::platform::rt::timeout(timeout, api.delete::<()>(&path, None)).await {
                Ok(Err(e)) if e.code == ErrorCode::Unauthorized => Ok(()),
                Ok(r) => r,
                Err(_) => Err(CoreError::network("timed out")),
            }
        }
    };
    match attempt(api.clone()).await {
        Err(e) if e.is_network() => {
            crate::platform::rt::sleep(Duration::from_secs(1)).await;
            attempt(ApiClient::new(&api.base, api.token().map(str::to_string))).await
        }
        r => r,
    }
}

impl Inner {
    pub fn app_state(&self) -> AppState {
        let account = self.session().ok().map(|s| s.account.clone());
        AppState {
            status: if self.locked.get() {
                "locked"
            } else if account.is_some() {
                "ready"
            } else {
                "no_account"
            },
            account,
            default_server_url: self.default_server_url.clone(),
            pending_mnemonic: self.db.borrow().kv_get_json("pending_mnemonic").ok().flatten(),
            mnemonic_replaced: self.db.borrow().kv_get_json("mnemonic_replaced").ok().flatten().unwrap_or(false),
            seed_passphrase: self.has_seed_passphrase(),
            local_protected: self.local_protected(),
            auto_unlock: self.auto_unlock_enabled(),
            auto_unlock_plain: self.auto_unlock_plain(),
        }
    }

    /// Forgets the recovery phrase kept until the user confirmed having saved it.
    pub fn confirm_mnemonic_saved(&self) -> Result<()> {
        let db = self.db.borrow();
        db.kv_delete("mnemonic_replaced")?;
        db.kv_delete("pending_mnemonic")
    }

    pub async fn check_server(&self, url: &str) -> Result<ServerInfo> {
        let url = normalize_server_url(url).ok_or_else(|| CoreError::invalid("invalid server URL"))?;
        let info = ApiClient::new(&url, None).info().await?;
        // What the server announces for this app's platform; anything that is not a plain
        // version number is ignored.
        let announced = info.client_versions.get(self.platform.as_str()).cloned().unwrap_or_default();
        let plain = |v: Option<String>| v.filter(|v| crate::model::is_plain_version(v));
        Ok(ServerInfo {
            url,
            name: info.name,
            version: info.version,
            registration_enabled: info.registration_enabled,
            phone_verification_enabled: info.phone_verification_enabled,
            max_attachment_bytes: info.max_attachment_bytes,
            max_devices: info.max_devices,
            client_latest: plain(announced.latest),
            client_min: plain(announced.min),
            stories_enabled: info.stories_enabled,
            phone_confirm_enabled: info.phone_confirm_enabled && info.phone_confirm_number.is_some(),
            phone_confirm_number: info.phone_confirm_number.filter(|_| info.phone_confirm_enabled),
        })
    }

    pub(super) fn ensure_logged_out(&self) -> Result<()> {
        if self.session().is_ok() {
            return Err(CoreError::invalid("already logged in"));
        }
        Ok(())
    }

    pub async fn register(
        self: &Rc<Self>,
        server_url: &str,
        password: &str,
        device_name: &str,
    ) -> Result<RegisterResult> {
        self.register_with_passphrase(server_url, password, device_name, "").await
    }

    /// Creates an account. A non-empty `seed_passphrase` (the "25th word") becomes part of
    /// the key derivation: the account can then be recovered only with the 24 words *and*
    /// the passphrase, which is stored nowhere.
    pub async fn register_with_passphrase(
        self: &Rc<Self>,
        server_url: &str,
        password: &str,
        device_name: &str,
        seed_passphrase: &str,
    ) -> Result<RegisterResult> {
        self.ensure_logged_out()?;
        validate_password(password)?;
        crypto::check_seed_passphrase(seed_passphrase)?;
        let url = normalize_server_url(server_url).ok_or_else(|| CoreError::invalid("invalid server URL"))?;
        let api = ApiClient::new(&url, None);
        let (words, entropy) = crypto::generate_mnemonic();
        let secret = derive_seed_secret(entropy.clone(), seed_passphrase.to_string()).await?;
        let seed = (!seed_passphrase.is_empty()).then_some(&entropy);
        let keys = AccountKeys::derive(&secret)?;
        let kdf = KdfParams::new_random();
        let pw = derive_password(password.to_string(), kdf.clone()).await?;
        let registration_id = new_registration_id();
        let wrapped = crypto::wrap_account_secret(&pw.wrap_key, &secret, seed)?;
        let pow = self.registration_pow(&api).await?;
        let req = RegisterReq {
            kdf: kdf.clone(),
            auth_key: b64(pw.auth_key),
            wrapped_account_key: b64(&wrapped),
            identity_key: b64(keys.identity.identity_key().serialize()),
            recovery_public_key: b64(keys.recovery_public_key()),
            device: device_dto(&self.platform, registration_id),
            pow,
        };
        let resp: RegisterResp = api.post("/v1/accounts", &req).await?;
        let account = AccountInfo {
            account_id: resp.account_id,
            number: resp.number,
            device_id: resp.device_id,
            server_url: url,
        };
        self.remember_device_name(device_name);
        self.finish_login(account.clone(), resp.token, &secret, registration_id, &kdf, &wrapped, false).await?;
        self.remember_seed(seed)?;
        self.note_seed_passphrase(seed.is_some())?;
        self.lock_after_login(password).await;
        // Kept (in the encrypted local database) so it can be shown again if the app is
        // closed before the user confirmed writing it down.
        self.db.borrow().kv_set_json("pending_mnemonic", &words)?;
        Ok(RegisterResult { account, mnemonic: words, seed_passphrase: seed.is_some() })
    }

    pub async fn login(
        self: &Rc<Self>,
        server_url: &str,
        number: &str,
        password: &str,
        device_name: &str,
        totp: Option<&str>,
    ) -> Result<AccountInfo> {
        self.ensure_logged_out()?;
        let url = normalize_server_url(server_url).ok_or_else(|| CoreError::invalid("invalid server URL"))?;
        let number = normalize_number(number).ok_or_else(|| CoreError::invalid("invalid account number"))?;
        let api = ApiClient::new(&url, None);
        #[derive(Deserialize)]
        struct Pre {
            kdf: KdfParams,
        }
        let pre: Pre = api.post("/v1/auth/prelogin", &json!({ "number": number })).await?;
        let pw = derive_password(password.to_string(), pre.kdf.clone()).await?;
        let registration_id = new_registration_id();
        let display_name = security::clean_device_name(device_name);
        let resp: serde_json::Value = api
            .post(
                "/v1/auth/login",
                &json!({
                    "number": number,
                    "auth_key": b64(pw.auth_key),
                    "device": device_dto(&self.platform, registration_id),
                    // Shown to our other devices if the login needs their approval.
                    "display_name": display_name,
                    "totp": totp.map(|c| c.trim()).unwrap_or(""),
                }),
            )
            .await
            .map_err(|e| {
                if e.code == ErrorCode::Unauthorized {
                    CoreError::new(ErrorCode::InvalidPassword, "wrong account number or password")
                } else {
                    e
                }
            })?;
        if resp.get("status").and_then(|v| v.as_str()) == Some("approval_required") {
            let field = |k: &str| resp.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
            return Err(self.hold_pending_login(PendingLogin {
                url,
                request_id: field("request_id"),
                secret: field("secret"),
                wrap_key: zeroize::Zeroizing::new(pw.wrap_key),
                kdf: pre.kdf.clone(),
                registration_id,
                password: zeroize::Zeroizing::new(password.to_string()),
                device_name: display_name,
            }));
        }
        let resp: LoginResp =
            serde_json::from_value(resp).map_err(|e| CoreError::internal(format!("decode login: {e}")))?;
        self.complete_password_login(&url, resp, &pw.wrap_key, &pre.kdf, registration_id, password, &display_name)
            .await
    }

    /// Finishes a password login accepted by the server (directly or after approval).
    pub(super) async fn complete_password_login(
        self: &Rc<Self>,
        url: &str,
        resp: LoginResp,
        wrap_key: &[u8; 32],
        kdf: &KdfParams,
        registration_id: u32,
        password: &str,
        device_name: &str,
    ) -> Result<AccountInfo> {
        let wrapped = unb64(&resp.wrapped_account_key)?;
        let (secret, seed) = crypto::unwrap_account_key(wrap_key, &wrapped)?;
        let keys = AccountKeys::derive(&secret)?;
        if let Some(ik) = &resp.identity_key {
            if unb64(ik)? != keys.identity.identity_key().serialize().to_vec() {
                return Err(CoreError::internal("server identity key does not match the account key"));
            }
        }
        let account = AccountInfo {
            account_id: resp.account_id,
            number: resp.number,
            device_id: resp.device_id,
            server_url: url.to_string(),
        };
        self.remember_device_name(device_name);
        self.finish_login(account.clone(), resp.token, &secret, registration_id, kdf, &wrapped, true).await?;
        self.remember_seed(seed.as_ref())?;
        self.lock_after_login(password).await;
        Ok(account)
    }

    pub async fn recover(
        self: &Rc<Self>,
        server_url: &str,
        number: &str,
        mnemonic: &[String],
        new_password: &str,
        device_name: &str,
    ) -> Result<AccountInfo> {
        self.recover_with_passphrase(server_url, number, mnemonic, "", new_password, device_name).await
    }

    /// Recovers an account from its 24 words and, if it was created with one, its seed
    /// passphrase. A wrong passphrase derives other keys, which the server does not know.
    pub async fn recover_with_passphrase(
        self: &Rc<Self>,
        server_url: &str,
        number: &str,
        mnemonic: &[String],
        seed_passphrase: &str,
        new_password: &str,
        device_name: &str,
    ) -> Result<AccountInfo> {
        self.ensure_logged_out()?;
        validate_password(new_password)?;
        let entropy = crypto::parse_mnemonic(mnemonic)?;
        let phrase_secret = derive_seed_secret(entropy.clone(), seed_passphrase.to_string()).await?;
        self.recover_with_secret(server_url, number, &phrase_secret, &entropy, seed_passphrase, new_password, device_name).await
    }

    /// The recovery itself, for whoever holds what the recovery phrase gives
    /// (`phrase_secret`: the 24 words with the seed passphrase applied); a passkey added to
    /// the account gives it too (engine/passkey.rs). `entropy` is what the words encode.
    ///
    /// For an account never recovered before, the phrase secret is the account secret. Once
    /// recovered, it opens a copy of the account secret kept by the server (the recovery box).
    /// Either way the recovery makes a new phrase, for the same seed passphrase, and the old
    /// one stops working: whoever held it, or the account secret, cannot recover the account
    /// again (security audit of 17 December 2026). The user is shown the new words
    /// (AppState.pending_mnemonic). A server without the recovery box keeps the old phrase.
    pub(super) async fn recover_with_secret(
        self: &Rc<Self>,
        server_url: &str,
        number: &str,
        phrase_secret: &AccountSecret,
        entropy: &AccountSecret,
        seed_passphrase: &str,
        new_password: &str,
        device_name: &str,
    ) -> Result<AccountInfo> {
        self.ensure_logged_out()?;
        validate_password(new_password)?;
        let url = normalize_server_url(server_url).ok_or_else(|| CoreError::invalid("invalid server URL"))?;
        let number = normalize_number(number).ok_or_else(|| CoreError::invalid("invalid account number"))?;
        let phrase_keys = AccountKeys::derive(phrase_secret)?;
        let api = ApiClient::new(&url, None);
        let wrong_phrase = |e: CoreError| {
            if e.code == ErrorCode::Unauthorized || e.code == ErrorCode::Forbidden {
                CoreError::new(ErrorCode::InvalidMnemonic, "the recovery phrase does not match this account")
            } else {
                e
            }
        };
        #[derive(Deserialize)]
        struct Challenge {
            challenge: String,
        }
        let ch: Challenge = api.post("/v1/auth/recover/challenge", &json!({ "number": number })).await?;
        let challenge = unb64(&ch.challenge)?;
        let signature = b64(phrase_keys.sign_recovery_challenge(&challenge));
        #[derive(Deserialize)]
        struct BoxResp {
            recovery_box: Option<String>,
        }
        let found: Result<BoxResp> = api
            .post("/v1/auth/recover/box", &json!({ "number": number, "challenge": ch.challenge, "signature": signature }))
            .await;
        let (secret, replace) = match found {
            Ok(BoxResp { recovery_box: Some(sealed) }) => (crypto::open_recovery_box(phrase_secret, &unb64(&sealed)?)?, true),
            Ok(BoxResp { recovery_box: None }) => (phrase_secret.clone(), true),
            // A server from before the recovery box: the phrase stays as it is.
            Err(e) if e.code == ErrorCode::NotFound => (phrase_secret.clone(), false),
            Err(e) => return Err(wrong_phrase(e)),
        };
        // The new phrase, for the same seed passphrase.
        let new_phrase = if replace {
            let (words, new_entropy) = crypto::generate_mnemonic();
            let new_secret = derive_seed_secret(new_entropy.clone(), seed_passphrase.to_string()).await?;
            let public_key = AccountKeys::derive(&new_secret)?.recovery_public_key();
            let sealed = crypto::seal_recovery_box(&new_secret, &secret)?;
            Some((words, new_entropy, public_key, sealed))
        } else {
            None
        };
        // What the words encode is kept next to the account secret whenever it differs from it
        // (a seed passphrase, or a phrase that opens the recovery box), to show them again.
        let words_entropy = new_phrase.as_ref().map_or(entropy, |p| &p.1);
        let seed = (!crypto::ct_eq(&words_entropy.0, &secret.0)).then(|| words_entropy.clone());
        let kdf = KdfParams::new_random();
        let pw = derive_password(new_password.to_string(), kdf.clone()).await?;
        let registration_id = new_registration_id();
        let wrapped = crypto::wrap_account_secret(&pw.wrap_key, &secret, seed.as_ref())?;
        let req = RecoverReq {
            number,
            challenge: ch.challenge.clone(),
            signature,
            kdf: kdf.clone(),
            auth_key: b64(pw.auth_key),
            wrapped_account_key: b64(&wrapped),
            device: device_dto(&self.platform, registration_id),
            new_recovery_public_key: new_phrase.as_ref().map(|p| b64(p.2)),
            recovery_box: new_phrase.as_ref().map(|p| b64(&p.3)),
        };
        let resp: LoginResp = api.post("/v1/auth/recover", &req).await.map_err(wrong_phrase)?;
        let account = AccountInfo {
            account_id: resp.account_id,
            number: resp.number,
            device_id: resp.device_id,
            server_url: url,
        };
        self.remember_device_name(device_name);
        self.finish_login(account.clone(), resp.token, &secret, registration_id, &kdf, &wrapped, true).await?;
        self.remember_seed(seed.as_ref())?;
        self.note_seed_passphrase(!seed_passphrase.is_empty())?;
        if let Some((words, ..)) = &new_phrase {
            // Shown once, like the phrase of a new account, until the user confirms writing it down.
            let db = self.db.borrow();
            db.kv_set_json("pending_mnemonic", words)?;
            db.kv_set_json("mnemonic_replaced", &true)?;
        }
        self.lock_after_login(new_password).await;
        Ok(account)
    }

    pub(super) async fn finish_login(
        self: &Rc<Self>,
        account: AccountInfo,
        token: String,
        secret: &AccountSecret,
        registration_id: u32,
        kdf: &KdfParams,
        wrapped: &[u8],
        restore_history: bool,
    ) -> Result<()> {
        self.set_session(account, token, secret, registration_id)?;
        {
            let db = self.db.borrow();
            db.kv_set_json("kdf", kdf)?;
            // Kept locally only to check the password before showing the recovery phrase.
            db.kv_set("wrapped_account_key", wrapped)?;
            db.kv_set_json("vault_seq", &0i64)?;
            db.kv_set_json("backup_enabled", &true)?;
            db.kv_set_json("restore_pending", &restore_history)?;
            // Vault versions (engine/vault.rs) start over with the account.
            db.conn.execute("DELETE FROM vault_versions", [])?;
            for k in ["vault_clock", "vault_floor", "vault_floor_seeded", "vault_floor_at", "restore_unanchored"] {
                db.kv_delete(k)?;
            }
            db.kv_set_json("vault_v2", &true)?;
            match self.link_floor.take() {
                // Linked by a device of ours: it vouched for the versions the vault must have.
                Some(floor) => {
                    db.kv_set_json("vault_floor", &floor)?;
                    db.kv_set_json("vault_floor_at", &crate::util::now_ms())?;
                }
                // Signed in with the password or the recovery phrase: whatever the server
                // returns as the vault is all there is.
                None if restore_history => db.kv_set_json("restore_unanchored", &true)?,
                None => {}
            }
        }
        if let Err(e) = self.upload_initial_keys().await {
            // Without keys nobody can message this device; undo the local login.
            self.unlink_this_device().await;
            let _ = self.wipe_local("logout");
            return Err(e);
        }
        if !restore_history {
            // New account: publish an (empty) profile so contacts can see something.
            let _ = self.publish_profile().await;
        }
        self.clone().start_background();
        Ok(())
    }

    /// Remembers whether the account password is below the current rules (older accounts),
    /// so the app can ask to change it. Only a flag is stored, never the password.
    pub(super) fn note_password_strength(&self, password: &str) {
        let weak = !crate::util::password_problems(password).is_empty();
        let _ = self.db.borrow().kv_set_json("password_weak", &weak);
    }

    /// Locks the local data with the password just used to log in. On failure the app asks
    /// for the password again (AppState.local_protected stays false).
    async fn lock_after_login(&self, password: &str) {
        self.note_password_strength(password);
        if let Err(e) = self.lock_with_password(password).await {
            // The data stays in memory only (nothing unprotected on disk); the app asks for
            // the password again to lock it (AppState.local_protected stays false).
            log::error!("cannot lock the local database: {e}");
        }
    }

    pub async fn logout(&self) -> Result<()> {
        self.unlink_this_device().await;
        self.wipe_local("logout")
    }

    /// Tells the server that this device is no longer one of the account's, before its data
    /// (the token included) is deleted: afterwards nobody can, and the device would keep its
    /// place in the account's device list. Best effort, for a bounded time: signing out works
    /// without a network too. Without a session (signed out, or locked) it does nothing.
    pub(super) async fn unlink_this_device(&self) {
        let Ok(s) = self.session() else { return };
        if let Err(e) = unlink_self(&s.api, s.account.device_id, UNLINK_TIMEOUT).await {
            log::warn!("could not unlink this device on the server: {e}");
        }
    }

    pub(super) fn stored_kdf(&self) -> Result<KdfParams> {
        self.db.borrow().kv_get_json("kdf")?.ok_or_else(|| CoreError::internal("kdf parameters missing"))
    }

    pub async fn change_password(&self, old: &str, new: &str) -> Result<()> {
        validate_password(new)?;
        let s = self.session()?;
        let old_keys = derive_password(old.to_string(), self.stored_kdf()?).await?;
        let kdf = KdfParams::new_random();
        let new_keys = derive_password(new.to_string(), kdf.clone()).await?;
        let secret = self.account_secret()?;
        let seed = self.seed_entropy()?;
        let new_wrapped = crypto::wrap_account_secret(&new_keys.wrap_key, &secret, seed.as_ref())?;
        let r: Result<serde_json::Value> = s
            .api
            .put(
                "/v1/account/password",
                &json!({
                    "auth_key": b64(old_keys.auth_key),
                    "kdf": kdf,
                    "new_auth_key": b64(new_keys.auth_key),
                    "wrapped_account_key": b64(&new_wrapped),
                }),
            )
            .await;
        r.map_err(|e| {
            if e.code == ErrorCode::Unauthorized || e.code == ErrorCode::Forbidden {
                CoreError::new(ErrorCode::InvalidPassword, "current password is wrong")
            } else {
                e
            }
        })?;
        self.db.borrow().kv_set_json("kdf", &kdf)?;
        self.db.borrow().kv_set("wrapped_account_key", &new_wrapped)?;
        self.note_password_strength(new);
        self.relock_local_data(new).await
    }

    /// The password was changed on another device, so the local lock still uses the old one.
    fn local_kdf_outdated(&self, dto: &AccountDto) -> bool {
        self.local_protected() && self.password_changed_elsewhere(dto.kdf.as_ref())
    }

    /// Returns the 24-word recovery phrase after checking the password locally.
    pub async fn reveal_mnemonic(&self, password: &str) -> Result<Vec<String>> {
        let wrapped = self
            .db
            .borrow()
            .kv_get("wrapped_account_key")?
            .ok_or_else(|| CoreError::new(ErrorCode::InvalidInput, "log in again on this device to view the recovery phrase"))?;
        let keys = derive_password(password.to_string(), self.stored_kdf()?).await?;
        let (secret, seed) = crypto::unwrap_account_key(&keys.wrap_key, &wrapped)?;
        if !crypto::ct_eq(&secret.0, &self.account_secret()?.0) {
            return Err(CoreError::new(ErrorCode::InvalidPassword, "wrong password"));
        }
        // With a seed passphrase the words encode the entropy, not the account secret.
        let seed = match seed {
            Some(s) => Some(s),
            None => self.seed_entropy()?,
        };
        Ok(crypto::mnemonic_words(seed.as_ref().unwrap_or(&secret)))
    }

    /// The entropy of the 24 words, kept only for accounts with a seed passphrase (for the
    /// others it is the account secret itself).
    pub(super) fn seed_entropy(&self) -> Result<Option<AccountSecret>> {
        match self.db.borrow().kv_get("seed_entropy")? {
            Some(v) => Ok(Some(AccountSecret(crypto::key32(&v)?))),
            None => Ok(None),
        }
    }

    pub(super) fn remember_seed(&self, seed: Option<&AccountSecret>) -> Result<()> {
        let db = self.db.borrow();
        // Whether the words need a seed passphrase is known again once it is noted.
        db.kv_delete("seed_passphrase")?;
        match seed {
            Some(s) => db.kv_set("seed_entropy", &s.0),
            None => db.kv_delete("seed_entropy"),
        }
    }

    pub(super) fn note_seed_passphrase(&self, with: bool) -> Result<()> {
        self.db.borrow().kv_set_json("seed_passphrase", &with)
    }

    /// Whether recovering the account takes a seed passphrase besides the 24 words. Before
    /// any recovery replaced the phrase, the words are stored apart from the account secret
    /// only for that reason; after one they always are, and the device that recovered (or
    /// created) the account notes the answer. Other devices learn it from the recovery box
    /// (`learn_seed_passphrase`).
    pub(super) fn has_seed_passphrase(&self) -> bool {
        match self.db.borrow().kv_get_json::<bool>("seed_passphrase") {
            Ok(Some(with)) => with,
            _ => matches!(self.seed_entropy(), Ok(Some(_))),
        }
    }

    /// For a device that logged in with the password or was linked: the recovery box opens
    /// with the words alone exactly when there is no seed passphrase.
    pub(super) fn learn_seed_passphrase(&self, recovery_box: Option<&str>) -> Result<()> {
        if matches!(self.db.borrow().kv_get_json::<bool>("seed_passphrase"), Ok(Some(_))) {
            return Ok(());
        }
        let Some(words) = self.seed_entropy()? else {
            return Ok(());
        };
        let with = match recovery_box {
            Some(sealed) => crypto::open_recovery_box(&words, &unb64(sealed)?).is_err(),
            // Never recovered since: the words are kept apart only for a seed passphrase.
            None => true,
        };
        self.note_seed_passphrase(with)
    }

    pub async fn delete_account(&self, password: &str) -> Result<()> {
        self.delete_account_because(password, None, None).await
    }

    /// Deletes the account and tells the server why: one of the reasons of docs/API.md and what
    /// the person wrote, which the server keeps without the account. A server that does not know
    /// the reason, or the fields at all, deletes the account all the same.
    pub async fn delete_account_because(&self, password: &str, reason: Option<&str>, comment: Option<&str>) -> Result<()> {
        let s = self.session()?;
        let keys = derive_password(password.to_string(), self.stored_kdf()?).await?;
        let mut body = json!({ "auth_key": b64(keys.auth_key) });
        if let Some(r) = reason {
            body["reason"] = r.into();
            if let Some(c) = comment.map(str::trim).filter(|c| !c.is_empty()) {
                body["reason_comment"] = c.into();
            }
        }
        s.api
            .delete("/v1/account", Some(&body))
            .await
            .map_err(|e| {
                if e.code == ErrorCode::Unauthorized || e.code == ErrorCode::Forbidden {
                    CoreError::new(ErrorCode::InvalidPassword, "wrong password")
                } else {
                    e
                }
            })?;
        self.wipe_local("account_deleted")
    }

    pub fn account_secret(&self) -> Result<AccountSecret> {
        let v = self.db.borrow().kv_get("account_secret")?.ok_or_else(|| CoreError::internal("no secret"))?;
        Ok(AccountSecret(crypto::key32(&v)?))
    }

    // --- keys -----------------------------------------------------------------

    async fn upload_initial_keys(&self) -> Result<()> {
        let mut req = KeysUploadReq::default();
        req.signed_prekey = Some(self.new_signed_prekey()?);
        req.kyber_last_resort = Some(self.new_kyber_prekey(true)?);
        req.prekeys = self.new_prekeys(PREKEY_BATCH)?;
        req.kyber_prekeys = (0..KYBER_BATCH).map(|_| self.new_kyber_prekey(false)).collect::<Result<_>>()?;
        let _: serde_json::Value = self.session()?.api.put("/v1/keys", &req).await?;
        Ok(())
    }

    pub(super) fn new_signed_prekey(&self) -> Result<SignedKeyDto> {
        let s = self.session()?;
        let id = self.db.borrow().next_counter("next_signed_prekey_id", rand::rng().random_range(1..1_000_000))? as u32;
        let mut rng = rand::rng();
        let kp = KeyPair::generate(&mut rng);
        let signature = s.keys.identity.private_key().calculate_signature(&kp.public_key.serialize(), &mut rng)?;
        let record = SignedPreKeyRecord::new(
            SignedPreKeyId::from(id),
            Timestamp::from_epoch_millis(now_ms() as u64),
            &kp,
            &signature,
        );
        self.db.borrow().conn.execute(
            "INSERT OR REPLACE INTO signed_prekeys (id, record, created_at) VALUES (?1, ?2, ?3)",
            params![id, record.serialize()?, now_ms()],
        )?;
        self.db.borrow().kv_set_json("current_signed_prekey", &id)?;
        Ok(SignedKeyDto { id, public_key: b64(kp.public_key.serialize()), signature: b64(&signature) })
    }

    pub(super) fn new_kyber_prekey(&self, last_resort: bool) -> Result<SignedKeyDto> {
        let s = self.session()?;
        let id = self.db.borrow().next_counter("next_kyber_prekey_id", rand::rng().random_range(1..1_000_000))? as u32;
        #[cfg(not(target_arch = "wasm32"))]
        let record =
            KyberPreKeyRecord::generate(kem::KeyType::Kyber1024, KyberPreKeyId::from(id), s.keys.identity.private_key())?;
        // `generate` reads `SystemTime::now()`, which panics in the browser: the same steps with
        // the platform clock.
        #[cfg(target_arch = "wasm32")]
        let record = {
            let mut rng = rand::TryRngCore::unwrap_err(rand::rngs::OsRng);
            let key_pair = kem::KeyPair::generate(kem::KeyType::Kyber1024, &mut rng);
            let signature = s.keys.identity.private_key().calculate_signature(&key_pair.public_key.serialize(), &mut rng)?.into_vec();
            let ts = libsignal_protocol::Timestamp::from_epoch_millis(now_ms() as u64);
            KyberPreKeyRecord::new(KyberPreKeyId::from(id), ts, &key_pair, &signature)
        };
        self.db.borrow().conn.execute(
            "INSERT OR REPLACE INTO kyber_prekeys (id, record, last_resort, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![id, record.serialize()?, last_resort as i64, now_ms()],
        )?;
        Ok(SignedKeyDto {
            id,
            public_key: b64(record.public_key()?.serialize()),
            signature: b64(record.signature()?),
        })
    }

    fn new_prekeys(&self, count: u32) -> Result<Vec<PreKeyDto>> {
        let mut out = Vec::with_capacity(count as usize);
        let mut rng = rand::rng();
        for _ in 0..count {
            let id = self.db.borrow().next_counter("next_prekey_id", rand::rng().random_range(1..1_000_000))? as u32;
            let kp = KeyPair::generate(&mut rng);
            let record = PreKeyRecord::new(PreKeyId::from(id), &kp);
            self.db.borrow().conn.execute(
                "INSERT OR REPLACE INTO prekeys (id, record) VALUES (?1, ?2)",
                params![id, record.serialize()?],
            )?;
            out.push(PreKeyDto { id, public_key: b64(kp.public_key.serialize()) });
        }
        Ok(out)
    }

    /// Tops up one-time keys and rotates the signed pre-key when needed.
    pub async fn refresh_keys(&self) -> Result<()> {
        let s = self.session()?;
        let count: KeyCountDto = s.api.get("/v1/keys/count").await?;
        let mut req = KeysUploadReq::default();
        if count.prekeys < PREKEY_LOW {
            req.prekeys = self.new_prekeys(PREKEY_BATCH)?;
        }
        if count.kyber_prekeys < PREKEY_LOW {
            req.kyber_prekeys = (0..KYBER_BATCH).map(|_| self.new_kyber_prekey(false)).collect::<Result<_>>()?;
        }
        let current: Option<u32> = self.db.borrow().kv_get_json("current_signed_prekey")?;
        let created: Option<i64> = match current {
            Some(id) => self
                .db
                .borrow()
                .conn
                .query_row("SELECT created_at FROM signed_prekeys WHERE id = ?1", [id], |r| r.get(0))
                .ok(),
            None => None,
        };
        if created.map(|c| now_ms() - c > SIGNED_PREKEY_ROTATION_MS).unwrap_or(true) {
            req.signed_prekey = Some(self.new_signed_prekey()?);
            req.kyber_last_resort = Some(self.new_kyber_prekey(true)?);
        }
        if req.signed_prekey.is_none() && req.prekeys.is_empty() && req.kyber_prekeys.is_empty() {
            return Ok(());
        }
        let _: serde_json::Value = s.api.put("/v1/keys", &req).await?;
        // Keep old signed/last-resort keys for a month so in-flight messages still decrypt.
        let cutoff = now_ms() - 30 * 24 * 3600 * 1000;
        let db = self.db.borrow();
        let current: Option<u32> = db.kv_get_json("current_signed_prekey")?;
        db.conn.execute(
            "DELETE FROM signed_prekeys WHERE created_at < ?1 AND id != ?2",
            params![cutoff, current.unwrap_or(0)],
        )?;
        db.conn.execute(
            "DELETE FROM kyber_prekeys WHERE last_resort = 1 AND created_at < ?1 AND id != (SELECT MAX(id) FROM kyber_prekeys WHERE last_resort = 1)",
            [cutoff],
        )?;
        Ok(())
    }

    // --- account settings -------------------------------------------------------

    pub fn privacy(&self) -> Result<PrivacySettings> {
        Ok(self.db.borrow().kv_get_json("privacy")?.unwrap_or_default())
    }

    pub async fn account_details(&self) -> Result<AccountDetails> {
        let s = self.session()?;
        let dto: AccountDto = s.api.get("/v1/account").await?;
        let local_password_outdated = self.local_kdf_outdated(&dto);
        if let Err(e) = self.learn_seed_passphrase(dto.recovery_box.as_deref()) {
            log::warn!("cannot tell whether the recovery phrase has a seed passphrase: {e}");
        }
        let mut privacy = self.privacy()?;
        if privacy.last_seen != dto.privacy.last_seen {
            privacy.last_seen = dto.privacy.last_seen.clone();
            self.db.borrow().kv_set_json("privacy", &privacy)?;
        }
        Ok(AccountDetails {
            account: s.account.clone(),
            username: dto.username,
            phone: dto.phone,
            phone_verified: dto.phone_verified,
            discoverable_by_phone: dto.discoverable_by_phone,
            privacy,
            backup_enabled: self.backup_enabled(),
            totp_enabled: dto.totp_enabled,
            login_approval: dto.login_approval,
            local_password_outdated,
            password_weak: self.db.borrow().kv_get_json("password_weak").ok().flatten().unwrap_or(false),
            inactive_delete_days: dto.inactive_delete_days,
        })
    }

    /// Starts enabling two-step verification: a new secret to show as a QR code
    /// (`otpauth://` URI) and as text. Enabled only once `totp_enable` confirms a code.
    pub async fn totp_setup(&self) -> Result<serde_json::Value> {
        self.session()?.api.post("/v1/account/totp/setup", &json!({})).await
    }

    pub async fn totp_enable(&self, code: &str) -> Result<()> {
        let _: serde_json::Value = self.session()?.api.post("/v1/account/totp/enable", &json!({ "code": code.trim() })).await?;
        Ok(())
    }

    pub async fn totp_disable(&self, code: &str) -> Result<()> {
        self.session()?.api.delete("/v1/account/totp", Some(&json!({ "code": code.trim() }))).await
    }

    /// When a UI reminder (e.g. "turn on two-step verification") was last shown, in ms. Kept in
    /// the encrypted local database so it survives restarts, unlike the webview's storage.
    pub fn reminder_shown_at(&self, name: &str) -> Result<Option<i64>> {
        self.db.borrow().kv_get_i64(&reminder_key(name)?)
    }

    pub fn mark_reminder_shown(&self, name: &str) -> Result<()> {
        self.db.borrow().kv_set_json(&reminder_key(name)?, &crate::util::now_ms())
    }

    pub fn backup_enabled(&self) -> bool {
        self.db.borrow().kv_get_json("backup_enabled").ok().flatten().unwrap_or(true)
    }

    pub async fn set_privacy(&self, patch: PrivacyPatch) -> Result<PrivacySettings> {
        let s = self.session()?;
        let mut p = self.privacy()?;
        if let Some(ls) = patch.last_seen {
            if ls != "everyone" && ls != "nobody" {
                return Err(CoreError::invalid("last_seen must be everyone or nobody"));
            }
            let _: serde_json::Value = s.api.put("/v1/account/privacy", &json!({ "last_seen": ls })).await?;
            p.last_seen = ls;
        }
        if let Some(v) = patch.read_receipts {
            p.read_receipts = v;
        }
        if let Some(v) = patch.typing_indicators {
            p.typing_indicators = v;
        }
        if let Some(m) = patch.messages_from {
            if m != "requests" && m != "everyone" {
                return Err(CoreError::invalid("messages_from must be requests or everyone"));
            }
            if m != p.messages_from {
                // From now on (engine/requests.rs): the requests already here stay requests.
                self.set_messages_from_at(crate::util::now_ms())?;
                p.messages_from = m;
            }
        }
        self.db.borrow().kv_set_json("privacy", &p)?;
        self.vault_put_settings().await;
        Ok(p)
    }

    pub async fn set_backup_enabled(&self, enabled: bool) -> Result<()> {
        self.db.borrow().kv_set_json("backup_enabled", &enabled)?;
        if enabled {
            self.vault_backfill_messages()?;
            self.vault_notify.notify_one();
        }
        Ok(())
    }

    pub async fn request_phone_code(&self, phone: &str) -> Result<()> {
        let phone = crate::util::normalize_phone(phone, None)
            .ok_or_else(|| CoreError::invalid("phone number must be in international format, e.g. +40722123456"))?;
        let _: serde_json::Value = self.session()?.api.post("/v1/account/phone", &json!({ "phone": phone })).await?;
        Ok(())
    }

    pub async fn verify_phone(&self, phone: &str, code: &str) -> Result<()> {
        let phone = crate::util::normalize_phone(phone, None).ok_or_else(|| CoreError::invalid("invalid phone"))?;
        let _: serde_json::Value = self
            .session()?
            .api
            .post("/v1/account/phone/verify", &json!({ "phone": phone, "code": code.trim() }))
            .await?;
        Ok(())
    }

    pub async fn remove_phone(&self) -> Result<()> {
        self.session()?.api.delete::<()>("/v1/account/phone", None).await
    }

    pub async fn set_discoverable(&self, discoverable: bool) -> Result<()> {
        let _: serde_json::Value = self
            .session()?
            .api
            .put("/v1/account/discoverable", &json!({ "discoverable": discoverable }))
            .await?;
        Ok(())
    }

    /// After how many days without any connection the server deletes the account
    /// (30, 60, 90, 365, 730, 1095 or 1825; 0 = never). Returns the period now in force.
    pub async fn set_inactive_deletion(&self, days: i64) -> Result<i64> {
        if !INACTIVE_DELETE_CHOICES.contains(&days) {
            return Err(CoreError::invalid("days must be 30, 60, 90, 365, 730, 1095, 1825 or 0 (never)"));
        }
        #[derive(Deserialize)]
        struct Resp {
            inactive_delete_days: i64,
        }
        let r: Resp = self.session()?.api.put("/v1/account/inactive-deletion", &json!({ "days": days })).await?;
        Ok(r.inactive_delete_days)
    }

    /// Sets (or removes, with None / "") the public username.
    pub async fn set_username(&self, username: Option<String>) -> Result<Option<String>> {
        let username = username.map(|u| u.trim().trim_start_matches('@').to_string()).filter(|u| !u.is_empty());
        // ASCII only: Unicode lowercasing would fold look-alikes (e.g. the Kelvin sign) onto
        // ASCII letters, so "Kate" written with one would silently become "kate".
        if username.as_deref().is_some_and(|u| !u.is_ascii()) {
            return Err(CoreError::invalid("username must use only the letters a-z, digits, _ and ."));
        }
        let username = username.map(|u| u.to_ascii_lowercase());
        let _: serde_json::Value = self
            .session()?
            .api
            .put("/v1/account/username", &json!({ "username": username }))
            .await
            .map_err(|e| {
                if e.code == ErrorCode::Conflict {
                    CoreError::new(ErrorCode::Conflict, "this username is taken")
                } else {
                    e
                }
            })?;
        Ok(username)
    }

    /// Registers (or clears, with empty strings) this device's push token: provider "fcm"
    /// (messages and calls) or "apns_voip" (iOS PushKit token, incoming calls only; an empty
    /// token removes it). The server stores this account's push tag with it and pushes carry
    /// the tag back, so the app knows which of the accounts on the phone a push is for.
    pub async fn set_push_token(&self, provider: &str, token: &str) -> Result<()> {
        let key = match provider {
            "" | "fcm" => "push_token",
            "apns_voip" => "voip_token",
            _ => return Err(CoreError::invalid("unsupported push provider")),
        };
        let tag = if provider.is_empty() { None } else { Some(self.push_tag()?) };
        let _: serde_json::Value = self
            .session()?
            .api
            .put("/v1/devices/current/push", &json!({ "provider": provider, "token": token, "tag": tag }))
            .await?;
        let db = self.db.borrow();
        db.kv_set_json(key, &token)?;
        if provider.is_empty() {
            db.kv_set_json("voip_token", &"")?;
        }
        Ok(())
    }

    /// This account's push tag on this device: random, created on first use. It only lets the
    /// app match a push to one of its local accounts; it means nothing to anyone else.
    pub fn push_tag(&self) -> Result<String> {
        let db = self.db.borrow();
        if let Some(t) = db.kv_get_json::<String>("push_tag")?.filter(|t| !t.is_empty()) {
            return Ok(t);
        }
        let t = hex::encode(rand::random::<[u8; 16]>());
        db.kv_set_json("push_tag", &t)?;
        Ok(t)
    }

    // --- devices ----------------------------------------------------------------

    pub async fn list_devices(&self) -> Result<Vec<DeviceInfo>> {
        let s = self.session()?;
        let devices = self.fetch_devices().await?;
        Ok(devices
            .into_iter()
            .map(|d| DeviceInfo {
                current: d.device_id == s.account.device_id,
                device_id: d.device_id,
                name: self.device_display_name(&d),
                platform: d.platform,
                created_at: d.created_at,
                last_seen_at: d.last_seen_at,
            })
            .collect())
    }

    pub async fn unlink_device(&self, device_id: u32) -> Result<()> {
        let s = self.session()?;
        if device_id == s.account.device_id {
            return self.logout().await;
        }
        s.api.delete::<()>(&format!("/v1/devices/{device_id}"), None).await?;
        self.db.borrow().conn.execute(
            "DELETE FROM sessions WHERE account_id = ?1 AND device_id = ?2",
            params![s.account.account_id, device_id],
        )?;
        Ok(())
    }

    pub async fn rename_device(&self, name: &str) -> Result<()> {
        if name.trim().is_empty() {
            return Err(CoreError::invalid("name is empty"));
        }
        // Stored encrypted: the server only sees a placeholder.
        self.upload_device_name(name).await
    }
}

fn reminder_key(name: &str) -> Result<String> {
    let valid = !name.is_empty() && name.len() <= 32 && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !valid {
        return Err(CoreError::invalid("invalid reminder name"));
    }
    Ok(format!("reminder_shown:{name}"))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    /// A server that gives the n-th connection the n-th answer (None: it never answers), and
    /// the last one to those after it. Returns its address and how many requests it got.
    async fn server(answers: Vec<Option<&'static str>>) -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(AtomicUsize::new(0));
        let count = seen.clone();
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let n = count.fetch_add(1, Ordering::SeqCst);
                let answer = answers[n.min(answers.len() - 1)];
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let got = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..got]).to_string();
                    assert!(req.starts_with("DELETE /v1/devices/3 "), "{req}");
                    assert!(req.to_ascii_lowercase().contains("authorization: bearer the-token"), "{req}");
                    match answer {
                        Some(status) => {
                            let _ = sock.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                });
            }
        });
        (base, seen)
    }

    async fn unlink(answers: Vec<Option<&'static str>>) -> (Result<()>, usize) {
        let (base, seen) = server(answers).await;
        let api = ApiClient::new(&base, Some("the-token".into()));
        let r = unlink_self(&api, 3, Duration::from_millis(500)).await;
        (r, seen.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn signing_out_tells_the_server_again_after_a_failure() {
        let (r, n) = unlink(vec![Some("204 No Content")]).await;
        assert!(r.is_ok() && n == 1, "{r:?} {n}");
        // No answer in time, or a server error: once more, on a new connection.
        let (r, n) = unlink(vec![None, Some("204 No Content")]).await;
        assert!(r.is_ok() && n == 2, "{r:?} {n}");
        let (r, n) = unlink(vec![Some("503 Service Unavailable"), Some("204 No Content")]).await;
        assert!(r.is_ok() && n == 2, "{r:?} {n}");
        // The first attempt arrived, its answer did not: the token is refused by now.
        let (r, n) = unlink(vec![None, Some("401 Unauthorized")]).await;
        assert!(r.is_ok() && n == 2, "{r:?} {n}");
        // An answer that trying again would not change.
        let (r, n) = unlink(vec![Some("404 Not Found")]).await;
        assert!(r.is_err() && n == 1, "{r:?} {n}");
    }

    #[tokio::test]
    async fn signing_out_without_a_network_does_not_hang() {
        let started = std::time::Instant::now();
        let (r, n) = unlink(vec![None]).await;
        assert!(r.is_err() && n == 2, "{r:?} {n}");
        // Nobody listens on the port.
        let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let api = ApiClient::new(&format!("http://{gone}"), Some("the-token".into()));
        assert!(unlink_self(&api, 3, Duration::from_millis(500)).await.is_err());
        assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
    }
}
