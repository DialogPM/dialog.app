//! Account recovery with a passkey (optional; docs/API.md, "Recovery with a passkey").
//!
//! A passkey (kept by the user's Apple or Google account, or by a password manager) can
//! derive a secret of its own (WebAuthn PRF extension). The user may add passkeys to the
//! account: for each, a copy of the account secret wrapped under that passkey's secret goes
//! to the server. Whoever later holds the passkey gets that copy back and recovers the
//! account exactly as with the 24 words. The 24 words stay valid; nothing here replaces them.
//!
//! The passkey dialogs themselves are the platform's (the app shows them and passes the
//! results in); this module prepares what they need and does everything else.

use std::rc::Rc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::account::derive_password;
use super::Inner;
use crate::api::ApiClient;
use crate::crypto::{self, b64, unb64};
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

/// What the platform's "use a passkey" dialog needs to recover an account.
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

impl Inner {
    /// A seed passphrase is asked for precisely so that nothing stored anywhere opens the
    /// account without it; a passkey would.
    fn passkeys_available(&self) -> bool {
        !matches!(self.seed_entropy(), Ok(Some(_)))
    }

    pub async fn passkey_list(&self) -> Result<Passkeys> {
        let r: ListResp = self.session()?.api.get("/v1/account/passkeys").await?;
        Ok(Passkeys { passkeys: r.passkeys, max: r.max, available: self.passkeys_available() })
    }

    /// Step 1 of adding a passkey: what to create it with.
    pub async fn passkey_create_options(&self) -> Result<PasskeyCreation> {
        let s = self.session()?;
        if !self.passkeys_available() {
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
        if !self.passkeys_available() {
            return Err(CoreError::invalid("accounts with a seed passphrase cannot be recovered with a passkey"));
        }
        let credential_id = any_b64(credential_id)?;
        let mut prf = any_b64(prf_output)?;
        let secret = self.account_secret()?;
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

    /// Recovery, step 1 (logged out): what to ask the passkey for.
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

    /// Recovery, step 2: the passkey signed the challenge and gave its secret. Gets the
    /// account's wrapped secret from the server, opens it and recovers as with the 24 words
    /// (new password, every other device removed).
    pub async fn passkey_recover(self: &Rc<Self>, server_url: &str, challenge: &str, assertion: PasskeyAssertion, new_password: &str, device_name: &str) -> Result<AccountInfo> {
        self.ensure_logged_out()?;
        let url = normalize_server_url(server_url).ok_or_else(|| CoreError::invalid("invalid server URL"))?;
        let credential_id = any_b64(&assertion.credential_id)?;
        let body = json!({
            "challenge": b64(any_b64(challenge)?),
            "credential_id": b64(&credential_id),
            "authenticator_data": b64(any_b64(&assertion.authenticator_data)?),
            "client_data_json": b64(any_b64(&assertion.client_data_json)?),
            "signature": b64(any_b64(&assertion.signature)?),
        });
        let r: AssertResp = ApiClient::new(&url, None).post("/v1/auth/passkey", &body).await.map_err(|e| {
            if e.code == ErrorCode::Unauthorized || e.code == ErrorCode::Forbidden {
                CoreError::new(ErrorCode::InvalidInput, "this passkey does not belong to an account on this server")
            } else {
                e
            }
        })?;
        let mut prf = any_b64(&assertion.prf_output)?;
        let secret = crypto::unwrap_from_passkey(&prf, &credential_id, &unb64(&r.wrapped_key)?);
        zeroize::Zeroize::zeroize(&mut prf);
        self.recover_with_secret(&url, &r.number, &secret?, None, new_password, device_name).await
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
