//! Account recovery with a passkey (optional; docs/API.md, "Recovery with a passkey").
//!
//! A passkey (kept by the user's Apple or Google account, or by a password manager) can
//! derive a secret of its own (WebAuthn PRF extension). The user may add passkeys to the
//! account: for each, a copy of the account secret wrapped under that passkey's secret goes
//! to the server. Whoever later holds the passkey gets that copy back and recovers the
//! account exactly as with the 24 words. The 24 words stay valid; nothing here replaces them.
//!
//! The same passkey can instead add this device to the account and leave the rest as it is
//! (`passkey_add_device`): the device ends up as one linked by QR code.
//!
//! The passkey dialogs themselves are the platform's (the app shows them and passes the
//! results in); this module prepares what they need and does everything else.

use std::rc::Rc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use rand::Rng;
use serde_json::json;

use super::account::derive_password;
use super::Inner;
use crate::api::ApiClient;
use crate::crypto::{self, b64, unb64, AccountKeys, AccountSecret, KdfParams};
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::AccountInfo;
use crate::util::normalize_server_url;

/// A passkey added to the account.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Passkey {
    /// The credential id (base64).
    pub id: String,
    /// Where it was added: "ios", "android" or "macos".
    pub platform: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Passkeys {
    pub passkeys: Vec<Passkey>,
    /// The most the server allows per account.
    pub max: i64,
    /// False for accounts with a seed passphrase: a passkey would open them without it.
    pub available: bool,
}

/// What the platform's "create a passkey" dialog needs (all binary values base64url, as
/// WebAuthn's JSON form has them).
#[derive(Debug, Clone, Serialize)]
pub struct PasskeyCreation {
    pub rp_id: String,
    pub rp_name: String,
    pub user_id: String,
    pub user_name: String,
    pub challenge: String,
    /// Ask the passkey for its secret with this salt (PRF extension, `eval.first`).
    pub prf_salt: String,
}

/// What the platform's "use a passkey" dialog needs to recover an account or add this device.
#[derive(Debug, Clone, Serialize)]
pub struct PasskeyChallenge {
    pub rp_id: String,
    pub challenge: String,
    pub prf_salt: String,
}

/// What the platform's dialog returned (binary values base64 or base64url, with or without
/// padding: platforms differ).
#[derive(Debug, Deserialize)]
pub struct PasskeyAssertion {
    pub credential_id: String,
    pub authenticator_data: String,
    pub client_data_json: String,
    pub signature: String,
    pub prf_output: String,
}

/// Base64 as the platforms hand it over: either alphabet, padded or not.
fn any_b64(s: &str) -> Result<Vec<u8>> {
    let t: String = s.trim().trim_end_matches('=').chars().map(|c| match c { '+' => '-', '/' => '_', c => c }).collect();
    URL_SAFE_NO_PAD.decode(t).map_err(|_| CoreError::invalid("invalid base64"))
}

fn b64url(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

#[derive(Deserialize)]
struct ListResp {
    passkeys: Vec<Passkey>,
    rp_id: String,
    max: i64,
}

#[derive(Deserialize)]
struct ChallengeResp {
    challenge: String,
    rp_id: String,
}

#[derive(Deserialize)]
struct AssertResp {
    number: String,
    wrapped_key: String,
}

/// The server's answer to a device added with a passkey: as for a linked one (link.rs).
#[derive(Deserialize)]
struct DeviceResp {
    account_id: String,
    number: String,
    device_id: u32,
    token: String,
    wrapped_account_key: String,
    identity_key: String,
    kdf: KdfParams,
}

/// The account a passkey belongs to, with its copy opened.
struct Opened {
    url: String,
    number: String,
    /// What the recovery phrase gives (`phrase_secret`).
    phrase_secret: AccountSecret,
    /// The assertion as sent to the server (challenge, credential id, signature...).
    body: serde_json::Value,
    challenge: Vec<u8>,
}

fn unknown_passkey(e: CoreError) -> CoreError {
    if e.code == ErrorCode::Unauthorized {
        CoreError::new(ErrorCode::InvalidInput, "this passkey does not belong to an account on this server")
    } else {
        e
    }
}

impl Inner {
    /// A seed passphrase is asked for precisely so that nothing stored anywhere opens the
    /// account without it; a passkey would.
    async fn passkeys_available(&self) -> Result<bool> {
        if !matches!(self.db.borrow().kv_get_json::<bool>("seed_passphrase"), Ok(Some(_))) && self.seed_entropy()?.is_some() {
            // Logged in with the password or linked: the recovery box tells.
            let dto: crate::api::AccountDto = self.session()?.api.get("/v1/account").await?;
            self.learn_seed_passphrase(dto.recovery_box.as_deref())?;
        }
        Ok(!self.has_seed_passphrase())
    }

    /// What the passkey keeps a copy of: what the recovery phrase gives, so that recovering
    /// with the passkey is recovering with the phrase. Without a seed passphrase (passkeys
    /// require that) it is the entropy of the words; before any recovery replaced the phrase,
    /// that is the account secret itself.
    fn phrase_secret(&self) -> Result<AccountSecret> {
        match self.seed_entropy()? {
            Some(words) => Ok(words),
            None => self.account_secret(),
        }
    }

    pub async fn passkey_list(&self) -> Result<Passkeys> {
        let r: ListResp = self.session()?.api.get("/v1/account/passkeys").await?;
        Ok(Passkeys { passkeys: r.passkeys, max: r.max, available: self.passkeys_available().await? })
    }

    /// Step 1 of adding a passkey: what to create it with.
    pub async fn passkey_create_options(&self) -> Result<PasskeyCreation> {
        let s = self.session()?;
        if !self.passkeys_available().await? {
            return Err(CoreError::invalid("accounts with a seed passphrase cannot be recovered with a passkey"));
        }
        let r: ListResp = s.api.get("/v1/account/passkeys").await?;
        let number = &s.account.number;
        Ok(PasskeyCreation {
            rp_id: r.rp_id,
            rp_name: "Dialog".into(),
            // Random: the passkey's own name for the user, tied to nothing of the account.
            user_id: b64url(&crypto::random_bytes::<16>()),
            // Shown by the system when the user picks a passkey: enough to tell accounts
            // apart, not the whole number.
            user_name: format!("Dialog …{}", &number[number.len().saturating_sub(4)..]),
            // Not checked by anyone: the server takes the new passkey on the password.
            challenge: b64url(&crypto::random_bytes::<32>()),
            prf_salt: b64url(&crypto::passkey_prf_salt()),
        })
    }

    /// Step 2: the passkey exists and gave its secret. Checks the password, wraps the account
    /// secret under the passkey's secret and stores the copy on the server.
    pub async fn passkey_add(&self, password: &str, attestation_object: &str, credential_id: &str, prf_output: &str, platform: &str) -> Result<Passkey> {
        let s = self.session()?;
        if !self.passkeys_available().await? {
            return Err(CoreError::invalid("accounts with a seed passphrase cannot be recovered with a passkey"));
        }
        let credential_id = any_b64(credential_id)?;
        let mut prf = any_b64(prf_output)?;
        let secret = self.phrase_secret()?;
        let wrapped = crypto::wrap_for_passkey(&prf, &credential_id, &secret);
        // What will open it later must open it now.
        let opened = wrapped.as_ref().ok().and_then(|w| crypto::unwrap_from_passkey(&prf, &credential_id, w).ok());
        zeroize::Zeroize::zeroize(&mut prf);
        let wrapped = wrapped?;
        if !opened.is_some_and(|o| crypto::ct_eq(&o.0, &secret.0)) {
            return Err(CoreError::internal("the passkey copy does not open"));
        }
        let keys = derive_password(password.to_string(), self.stored_kdf()?).await?;
        let body = json!({
            "auth_key": b64(keys.auth_key),
            "attestation_object": b64(any_b64(attestation_object)?),
            "wrapped_key": b64(&wrapped),
            "platform": platform,
        });
        s.api.post("/v1/account/passkeys", &body).await.map_err(|e| {
            if e.code == ErrorCode::Unauthorized || e.code == ErrorCode::Forbidden {
                CoreError::new(ErrorCode::InvalidPassword, "wrong password")
            } else {
                e
            }
        })
    }

    pub async fn passkey_remove(&self, id: &str) -> Result<()> {
        let path = format!("/v1/account/passkeys/{}", b64url(&any_b64(id)?));
        self.session()?.api.delete(&path, None::<&()>).await
    }

    /// Recovery or adding this device, step 1 (logged out): what to ask the passkey for.
    pub async fn passkey_recover_begin(&self, server_url: &str) -> Result<PasskeyChallenge> {
        self.ensure_logged_out()?;
        let url = normalize_server_url(server_url).ok_or_else(|| CoreError::invalid("invalid server URL"))?;
        let r: ChallengeResp = ApiClient::new(&url, None).post("/v1/auth/passkey/challenge", &json!({})).await?;
        Ok(PasskeyChallenge {
            rp_id: r.rp_id,
            challenge: b64url(&unb64(&r.challenge)?),
            prf_salt: b64url(&crypto::passkey_prf_salt()),
        })
    }

    /// The passkey signed the challenge and gave its secret: gets the account's wrapped secret
    /// from the server and opens it.
    async fn open_with_passkey(&self, server_url: &str, challenge: &str, assertion: PasskeyAssertion) -> Result<Opened> {
        self.ensure_logged_out()?;
        let url = normalize_server_url(server_url).ok_or_else(|| CoreError::invalid("invalid server URL"))?;
        let credential_id = any_b64(&assertion.credential_id)?;
        let challenge = any_b64(challenge)?;
        let body = json!({
            "challenge": b64(&challenge),
            "credential_id": b64(&credential_id),
            "authenticator_data": b64(any_b64(&assertion.authenticator_data)?),
            "client_data_json": b64(any_b64(&assertion.client_data_json)?),
            "signature": b64(any_b64(&assertion.signature)?),
        });
        let r: AssertResp = ApiClient::new(&url, None).post("/v1/auth/passkey", &body).await.map_err(unknown_passkey)?;
        let mut prf = any_b64(&assertion.prf_output)?;
        let secret = crypto::unwrap_from_passkey(&prf, &credential_id, &unb64(&r.wrapped_key)?);
        zeroize::Zeroize::zeroize(&mut prf);
        // What the phrase gives (no seed passphrase: the entropy of the words themselves).
        Ok(Opened { url, number: r.number, phrase_secret: secret?, body, challenge })
    }

    /// Recovery, step 2: opens the account's copy and recovers as with the 24 words (new
    /// password, every other device removed).
    pub async fn passkey_recover(self: &Rc<Self>, server_url: &str, challenge: &str, assertion: PasskeyAssertion, new_password: &str, device_name: &str) -> Result<AccountInfo> {
        let o = self.open_with_passkey(server_url, challenge, assertion).await?;
        self.recover_with_secret(&o.url, &o.number, &o.phrase_secret, &o.phrase_secret, "", new_password, device_name).await
    }

    /// Adding this device, step 2 (instead of `passkey_recover`): the account's other devices,
    /// password, passkeys and recovery phrase stay as they are. Like a device linked by QR
    /// code, this one then restores the history and asks for the account password to lock its
    /// data (AppState.local_protected is false until then).
    ///
    /// An account with a seed passphrase cannot be opened this way: passkeys are refused for
    /// it, and what the words alone give neither signs for it nor opens its recovery box.
    pub async fn passkey_add_device(self: &Rc<Self>, server_url: &str, challenge: &str, assertion: PasskeyAssertion, device_name: &str) -> Result<AccountInfo> {
        let mut o = self.open_with_passkey(server_url, challenge, assertion).await?;
        let api = ApiClient::new(&o.url, None);
        let phrase_keys = AccountKeys::derive(&o.phrase_secret)?;

        #[derive(Deserialize)]
        struct Challenge {
            challenge: String,
        }
        let ch: Challenge = api.post("/v1/auth/recover/challenge", &json!({ "number": o.number })).await?;
        let recover_challenge = unb64(&ch.challenge)?;
        // The account secret, before anything is created: what the phrase gives, or, once a
        // recovery replaced the phrase, what it opens.
        #[derive(Deserialize)]
        struct BoxResp {
            recovery_box: Option<String>,
        }
        let found: BoxResp = api
            .post(
                "/v1/auth/recover/box",
                &json!({
                    "number": o.number,
                    "challenge": ch.challenge,
                    "signature": b64(phrase_keys.sign_recovery_challenge(&recover_challenge)),
                }),
            )
            .await
            .map_err(unknown_passkey)?;
        let replaced = found.recovery_box.is_some();
        let secret = match &found.recovery_box {
            Some(sealed) => crypto::open_recovery_box(&o.phrase_secret, &unb64(sealed)?)?,
            None => o.phrase_secret.clone(),
        };
        let keys = AccountKeys::derive(&secret)?;

        let registration_id = rand::rng().random_range(1..16380);
        o.body["recover_challenge"] = json!(ch.challenge);
        o.body["recover_signature"] = json!(b64(phrase_keys.sign_passkey_device(&recover_challenge, &o.challenge)));
        // Placeholder name: the real one is uploaded encrypted after login.
        o.body["device"] = json!(super::security::placeholder_device(&self.platform, registration_id));
        let resp: DeviceResp = api.post("/v1/auth/passkey/device", &o.body).await.map_err(|e| {
            if e.code == ErrorCode::NotFound {
                CoreError::new(ErrorCode::NotSupported, "this server cannot add a device with a passkey yet")
            } else {
                unknown_passkey(e)
            }
        })?;
        if unb64(&resp.identity_key)? != keys.identity.identity_key().serialize().to_vec() {
            return Err(CoreError::internal("server returned a different account"));
        }
        let account = AccountInfo {
            account_id: resp.account_id,
            number: resp.number,
            device_id: resp.device_id,
            server_url: o.url,
        };
        let wrapped = unb64(&resp.wrapped_account_key)?;
        self.remember_device_name(device_name);
        // No device of ours vouches for the backup (as after a sign-in with the password).
        *self.link_floor.borrow_mut() = None;
        self.finish_login(account.clone(), resp.token, &secret, registration_id, &resp.kdf, &wrapped, true).await?;
        self.remember_seed(replaced.then_some(&o.phrase_secret))?;
        if replaced {
            // The words opened the recovery box alone.
            self.note_seed_passphrase(false)?;
        }
        Ok(account)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_of_any_platform() {
        let bytes = [0xfb, 0xff, 0xfe, 0x01];
        for s in ["-__-AQ", "-__-AQ==", "+//+AQ==", "+//+AQ", " -__-AQ\n"] {
            assert_eq!(any_b64(s).unwrap(), bytes, "{s}");
        }
        assert!(any_b64("not base64!").is_err());
        assert_eq!(b64url(&bytes), "-__-AQ");
    }
}
