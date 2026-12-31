//! Confirming the account's phone number the other way round: the server gives a one-time code
//! and the user sends it, from the number being confirmed, to the server's own number through an
//! inbound message channel. The server matches code, account and sending number (docs/API.md);
//! the number is then confirmed exactly as with an SMS code. Optional on both sides: a server
//! without it says so in /v1/info, and older servers say nothing.
//!
//! The end is told by the `phone_confirmed` event (engine/net.rs) while we are connected;
//! `phone_confirm_status` asks.

use serde_json::json;

use super::Inner;
use crate::api::ServerInfoDto;
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::{PhoneConfirmCode, PhoneConfirmInfo, PhoneConfirmStatus};

const PATH: &str = "/v1/account/phone/confirm";

/// What the server's info says about it. Without a number to send to, it is not offered.
fn offered(info: ServerInfoDto) -> PhoneConfirmInfo {
    let our_number = info.phone_confirm_number.filter(|n| info.phone_confirm_enabled && !n.is_empty());
    PhoneConfirmInfo { enabled: our_number.is_some(), our_number }
}

/// A server from before the feature does not know the path.
fn not_offered(e: CoreError) -> CoreError {
    if e.code == ErrorCode::NotFound {
        CoreError::new(ErrorCode::Forbidden, "the server does not confirm phone numbers this way")
    } else {
        e
    }
}

impl Inner {
    /// Whether our server offers it, and the number the code goes to. Before there is an
    /// account, `check_server` says the same.
    pub async fn phone_confirm_available(&self) -> Result<PhoneConfirmInfo> {
        Ok(offered(self.session()?.api.info().await?))
    }

    /// Asks for a code for `phone`. One asked for before no longer counts. `lang`: the app's
    /// language, for the message the server may answer with once the number is confirmed; servers
    /// from before it ignore it.
    pub async fn phone_confirm_start(&self, phone: &str, lang: Option<&str>) -> Result<PhoneConfirmCode> {
        let phone = crate::util::normalize_phone(phone, None)
            .ok_or_else(|| CoreError::invalid("phone number must be in international format, e.g. +40722123456"))?;
        let mut req = json!({ "phone": phone });
        if let Some(lang) = lang {
            req["lang"] = lang.into();
        }
        self.session()?.api.post(PATH, &req).await.map_err(not_offered)
    }

    pub async fn phone_confirm_status(&self) -> Result<PhoneConfirmStatus> {
        match self.session()?.api.get(PATH).await {
            Err(e) if e.code == ErrorCode::NotFound => Ok(PhoneConfirmStatus::default()),
            r => r,
        }
    }

    /// Gives up on the code asked for.
    pub async fn phone_confirm_cancel(&self) -> Result<()> {
        match self.session()?.api.delete::<()>(PATH, None).await {
            Err(e) if e.code == ErrorCode::NotFound => Ok(()),
            r => r,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(extra: serde_json::Value) -> ServerInfoDto {
        let mut v = json!({ "name": "s", "version": "0.2.60", "registration_enabled": true, "max_attachment_bytes": 1, "max_devices": 5 });
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_server_that_says_nothing_offers_neither() {
        let old = info(json!({}));
        assert!(!old.stories_enabled);
        assert_eq!(offered(old), PhoneConfirmInfo { enabled: false, our_number: None });
    }

    #[test]
    fn on_with_a_number_only() {
        let on = info(json!({ "phone_confirm_enabled": true, "phone_confirm_number": "+40700000000", "stories_enabled": true }));
        assert!(on.stories_enabled);
        assert_eq!(offered(on), PhoneConfirmInfo { enabled: true, our_number: Some("+40700000000".into()) });
        for v in [
            json!({ "phone_confirm_enabled": true, "phone_confirm_number": null }),
            json!({ "phone_confirm_enabled": false, "phone_confirm_number": "+40700000000" }),
        ] {
            assert!(!offered(info(v)).enabled);
        }
    }

    #[test]
    fn the_answers_of_the_server() {
        let c: PhoneConfirmCode = serde_json::from_value(json!({ "code": "ABCD2345", "expires_at": 9, "our_number": "+40700000000" })).unwrap();
        assert_eq!((c.code.as_str(), c.expires_at), ("ABCD2345", 9));
        let s: PhoneConfirmStatus = serde_json::from_value(
            json!({ "pending": true, "phone": "+40711111111", "expires_at": 9, "problem": "other_number", "verified_phone": null }),
        )
        .unwrap();
        assert!(s.pending && s.problem.as_deref() == Some("other_number") && s.verified_phone.is_none());
        assert_eq!(not_offered(CoreError::not_found("x")).code, ErrorCode::Forbidden);
        assert_eq!(not_offered(CoreError::invalid("x")).code, ErrorCode::InvalidInput);
    }
}
