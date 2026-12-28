//! Account recovery with a passkey against a real server: a passkey added to an account
//! recovers it without the 24 words; another passkey, a wrong password or an account with a
//! seed passphrase do not. The same passkey can add a device instead, which changes nothing
//! else of the account.
//!
//! The passkey here is a software one (a P-256 key and a fixed PRF secret), built the way
//! authenticators build theirs.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8081 cargo test -p chat-core --test e2e_passkey`

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chat_core::engine::passkey::PasskeyAssertion;
use chat_core::{Core, CoreConfig, ErrorCode, EventSink};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Default)]
struct Events(Mutex<Vec<(String, Value)>>);

impl EventSink for Events {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

impl Events {
    async fn wait(&self, what: &str, pred: impl Fn(&str, &Value) -> bool) -> Value {
        for _ in 0..300 {
            if let Some((_, v)) = self.0.lock().unwrap().iter().rev().find(|(n, v)| pred(n, v)) {
                return v.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for {what}");
    }

    async fn online(&self) {
        self.wait("online", |n, v| n == "connection" && v.as_str() == Some("online")).await;
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn device(dir: &Path) -> Core {
    watched_device(dir).0
}

fn watched_device(dir: &Path) -> (Core, Arc<Events>) {
    let events = Arc::new(Events::default());
    std::fs::create_dir_all(dir).unwrap();
    let core = Core::start(CoreConfig {
        data_dir: dir.to_path_buf(),
        db_key: [7u8; 32],
        default_server_url: server(),
        platform: "cli".into(),
        events: events.clone(),
    })
    .unwrap();
    (core, events)
}

fn b64url(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

/// A software passkey for one relying party.
struct SoftPasskey {
    key: EcdsaKeyPair,
    id: Vec<u8>,
    prf: [u8; 32],
    pkcs8: Vec<u8>,
}

impl SoftPasskey {
    fn new(seed: u8) -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        let mut id = vec![seed; 4];
        id.extend_from_slice(&Sha256::digest(key.public_key().as_ref())[..16]);
        Self { key, id, prf: [seed; 32], pkcs8: pkcs8.as_ref().to_vec() }
    }

    fn bytes(b: &[u8]) -> Vec<u8> {
        let mut out = if b.len() < 24 { vec![0x40 | b.len() as u8] } else { vec![0x58, b.len() as u8] };
        out.extend_from_slice(b);
        out
    }

    /// The attestation object of its creation ("none" format).
    fn attestation(&self, rp_id: &str) -> Vec<u8> {
        let pk = self.key.public_key().as_ref();
        let mut auth = Sha256::digest(rp_id.as_bytes()).to_vec();
        auth.push(0x45); // user present, user verified, attested credential data
        auth.extend_from_slice(&[0; 4 + 16]);
        auth.extend_from_slice(&(self.id.len() as u16).to_be_bytes());
        auth.extend_from_slice(&self.id);
        auth.extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21]);
        auth.extend_from_slice(&Self::bytes(&pk[1..33]));
        auth.push(0x22);
        auth.extend_from_slice(&Self::bytes(&pk[33..]));
        let mut out = vec![0xa3, 0x63];
        out.extend_from_slice(b"fmt");
        out.extend_from_slice(&[0x64]);
        out.extend_from_slice(b"none");
        out.extend_from_slice(&[0x67]);
        out.extend_from_slice(b"attStmt");
        out.push(0xa0);
        out.extend_from_slice(&[0x68]);
        out.extend_from_slice(b"authData");
        out.extend_from_slice(&[0x58, auth.len() as u8]);
        out.extend_from_slice(&auth);
        out
    }

    fn assertion(&self, rp_id: &str, challenge_b64url: &str) -> PasskeyAssertion {
        let mut auth = Sha256::digest(rp_id.as_bytes()).to_vec();
        auth.push(0x05);
        auth.extend_from_slice(&[0; 4]);
        let client = format!(r#"{{"type":"webauthn.get","challenge":"{challenge_b64url}","origin":"https://{rp_id}"}}"#).into_bytes();
        let mut signed = auth.clone();
        signed.extend_from_slice(&Sha256::digest(&client));
        let sig = self.key.sign(&SystemRandom::new(), &signed).unwrap();
        serde_json::from_value(serde_json::json!({
            "credential_id": b64url(&self.id),
            "authenticator_data": b64url(&auth),
            "client_data_json": b64url(&client),
            "signature": b64url(sig.as_ref()),
            "prf_output": b64url(&self.prf),
        }))
        .unwrap()
    }
}

const PASSWORD: &str = "Passkey-recovery-test-1";
const NEW_PASSWORD: &str = "Passkey-recovery-test-2";

async fn add(core: &Core, pk: &SoftPasskey, password: &'static str) -> chat_core::Result<()> {
    let opts = core.run(|i| async move { i.passkey_create_options().await }).await?;
    assert_eq!(opts.prf_salt, b64url(&Sha256::digest(b"chatapp/passkey-prf/v1")));
    let (att, id, prf) = (b64url(&pk.attestation(&opts.rp_id)), b64url(&pk.id), b64url(&pk.prf));
    core.run(move |i| async move { i.passkey_add(password, &att, &id, &prf, "ios").await }).await.map(|_| ())
}

async fn recover(core: &Core, pk: &SoftPasskey, new_password: &'static str) -> chat_core::Result<chat_core::model::AccountInfo> {
    let u = server();
    let ch = core.run(move |i| async move { i.passkey_recover_begin(&u).await }).await?;
    let assertion = pk.assertion(&ch.rp_id, &ch.challenge);
    let u = server();
    core.run(move |i| async move { i.passkey_recover(&u, &ch.challenge, assertion, new_password, "recovered").await }).await
}

/// Asks for a challenge and answers it with the passkey.
async fn answer(core: &Core, pk: &SoftPasskey) -> chat_core::Result<(String, PasskeyAssertion)> {
    let u = server();
    let ch = core.run(move |i| async move { i.passkey_recover_begin(&u).await }).await?;
    let assertion = pk.assertion(&ch.rp_id, &ch.challenge);
    Ok((ch.challenge, assertion))
}

async fn add_device(core: &Core, pk: &SoftPasskey, name: &'static str) -> chat_core::Result<chat_core::model::AccountInfo> {
    let (challenge, assertion) = answer(core, pk).await?;
    let u = server();
    core.run(move |i| async move { i.passkey_add_device(&u, &challenge, assertion, name).await }).await
}

async fn device_count(core: &Core) -> usize {
    core.run(|i| async move { i.list_devices().await }).await.unwrap().len()
}

async fn post(path: &'static str, body: Value) -> chat_core::Result<Value> {
    chat_core::api::ApiClient::new(&server(), None).post(path, &body).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passkey_recovers_the_account() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let url = server();

    let first = device(&base.path().join("first"));
    let u = url.clone();
    let r = first.run(move |i| async move { i.register_with_passphrase(&u, PASSWORD, "first", "").await }).await.unwrap();

    // No passkeys at first; adding one needs the password.
    let list = first.run(|i| async move { i.passkey_list().await }).await.unwrap();
    assert!(list.available && list.passkeys.is_empty() && list.max >= 2);
    let pk = SoftPasskey::new(1);
    let err = add(&first, &pk, "Not-the-password-9").await.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidPassword, "{err:?}");
    add(&first, &pk, PASSWORD).await.unwrap();
    let list = first.run(|i| async move { i.passkey_list().await }).await.unwrap();
    assert_eq!(list.passkeys.len(), 1);
    assert_eq!(list.passkeys[0].platform, "ios");
    // The same passkey cannot be added twice (nor to another account).
    assert!(add(&first, &pk, PASSWORD).await.is_err());

    // A passkey the server does not know recovers nothing.
    let stranger = device(&base.path().join("stranger"));
    assert!(recover(&stranger, &SoftPasskey::new(2), NEW_PASSWORD).await.is_err());
    // Nor does the right credential id signed by another key.
    let mut forged = SoftPasskey::new(3);
    forged.id = pk.id.clone();
    assert!(recover(&stranger, &forged, NEW_PASSWORD).await.is_err());
    // Nor does the right passkey when it gives another secret (a passkey manager that does
    // not derive the same one twice): the server answers, the copy does not open.
    let mut other_secret = SoftPasskey::new(1);
    other_secret.key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &pk.pkcs8, &SystemRandom::new()).unwrap();
    other_secret.id = pk.id.clone();
    other_secret.prf = [0x55; 32];
    assert!(recover(&stranger, &other_secret, NEW_PASSWORD).await.is_err());

    // A passkey can be removed: it recovers nothing any more.
    let spare = SoftPasskey::new(5);
    add(&first, &spare, PASSWORD).await.unwrap();
    let list = first.run(|i| async move { i.passkey_list().await }).await.unwrap();
    assert_eq!(list.passkeys.len(), 2);
    let id = list.passkeys.iter().find(|p| URL_SAFE_NO_PAD.decode(p.id.trim_end_matches('=').replace('+', "-").replace('/', "_")).ok() == Some(spare.id.clone())).map(|p| p.id.clone()).unwrap();
    first.run(move |i| async move { i.passkey_remove(&id).await }).await.unwrap();
    assert_eq!(first.run(|i| async move { i.passkey_list().await }).await.unwrap().passkeys.len(), 1);
    assert!(recover(&stranger, &spare, NEW_PASSWORD).await.is_err());

    // The passkey recovers the account on a new device: same account, new password.
    let second = device(&base.path().join("second"));
    let acc = recover(&second, &pk, NEW_PASSWORD).await.unwrap();
    assert_eq!(acc.account_id, r.account.account_id);
    assert_eq!(acc.number, r.account.number);
    // The recovery gives the account new words (shown to be written down), which the new
    // password shows again; the old ones no longer work.
    let pending = second.run(|i| async move { Ok(i.app_state().pending_mnemonic) }).await.unwrap().unwrap();
    assert_ne!(pending, r.mnemonic);
    let words = second.run(|i| async move { i.reveal_mnemonic(NEW_PASSWORD).await }).await.unwrap();
    assert_eq!(words, pending);
    // Every passkey goes with the recovery: whoever else held one is out.
    assert!(second.run(|i| async move { i.passkey_list().await }).await.unwrap().passkeys.is_empty());
    let third = device(&base.path().join("third"));
    assert!(recover(&third, &pk, "Passkey-recovery-test-3").await.is_err());

    // An account with a seed passphrase is not offered passkeys.
    let seeded = device(&base.path().join("seeded"));
    let u = url.clone();
    seeded.run(move |i| async move { i.register_with_passphrase(&u, PASSWORD, "seeded", "al 25-lea cuvânt").await }).await.unwrap();
    assert!(!seeded.run(|i| async move { i.passkey_list().await }).await.unwrap().available);
    assert!(add(&seeded, &SoftPasskey::new(4), PASSWORD).await.is_err());
}

/// A passkey adds a phone: nothing else of the account changes, and the other devices are told.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passkey_adds_a_device() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let u = server();

    let (old, old_events) = watched_device(&base.path().join("old"));
    let r = old.run(move |i| async move { i.register_with_passphrase(&u, PASSWORD, "old phone", "").await }).await.unwrap();
    old_events.online().await;
    // The first check of the devices only notes the list: later ones alert.
    old.run(|i| async move { i.check_devices().await }).await.unwrap();
    let pk = SoftPasskey::new(11);
    add(&old, &pk, PASSWORD).await.unwrap();
    // Asking for approval of new logins does not stand in the way: the old phone may be gone.
    old.run(|i| async move { i.set_login_approval(true).await }).await.unwrap();

    // Unknown passkeys, another key under a known id, the right passkey with another secret.
    let stranger = device(&base.path().join("stranger"));
    let err = add_device(&stranger, &SoftPasskey::new(12), "x").await.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput, "{err:?}");
    let mut forged = SoftPasskey::new(13);
    forged.id = pk.id.clone();
    assert!(add_device(&stranger, &forged, "x").await.is_err());
    let mut other_secret = SoftPasskey::new(11);
    other_secret.key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &pk.pkcs8, &SystemRandom::new()).unwrap();
    other_secret.id = pk.id.clone();
    other_secret.prf = [0x55; 32];
    assert!(add_device(&stranger, &other_secret, "x").await.is_err());

    // The passkey's signature without its secret (a client that skips opening the copy) adds
    // nothing, whatever it sends as the signature of the account; nor does a signature made
    // for a recovery.
    let secret = old.run(|i| async move { i.account_secret() }).await.unwrap();
    let keys = chat_core::crypto::AccountKeys::derive(&secret).unwrap();
    let raw = |v: &str| chat_core::crypto::b64(URL_SAFE_NO_PAD.decode(v).unwrap());
    for recovery_signature in [false, true] {
        let (challenge, a) = answer(&stranger, &pk).await.unwrap();
        let ch = post("/v1/auth/recover/challenge", serde_json::json!({ "number": r.account.number })).await.unwrap();
        let ch = ch["challenge"].as_str().unwrap().to_string();
        let signature = if recovery_signature { keys.sign_recovery_challenge(&chat_core::crypto::unb64(&ch).unwrap()) } else { [7; 64] };
        let body = serde_json::json!({
            "challenge": raw(&challenge), "credential_id": raw(&a.credential_id), "authenticator_data": raw(&a.authenticator_data),
            "client_data_json": raw(&a.client_data_json), "signature": raw(&a.signature),
            "recover_challenge": ch, "recover_signature": chat_core::crypto::b64(signature),
            "device": { "name": "Dialog", "platform": "cli", "registration_id": 5 },
        });
        let err = post("/v1/auth/passkey/device", body).await.unwrap_err();
        assert_eq!(err.code, ErrorCode::Unauthorized, "{err:?}");
    }
    assert_eq!(device_count(&old).await, 1);

    // The passkey adds the new phone.
    let new = device(&base.path().join("new"));
    let (challenge, assertion) = answer(&new, &pk).await.unwrap();
    let again = PasskeyAssertion {
        credential_id: assertion.credential_id.clone(),
        authenticator_data: assertion.authenticator_data.clone(),
        client_data_json: assertion.client_data_json.clone(),
        signature: assertion.signature.clone(),
        prf_output: assertion.prf_output.clone(),
    };
    let (u, ch) = (server(), challenge.clone());
    let acc = new.run(move |i| async move { i.passkey_add_device(&u, &ch, assertion, "new phone").await }).await.unwrap();
    assert_eq!((acc.account_id.as_str(), acc.number.as_str()), (r.account.account_id.as_str(), r.account.number.as_str()));
    assert_ne!(acc.device_id, r.account.device_id);
    // One answer of the passkey adds one device.
    let u = server();
    assert!(stranger.run(move |i| async move { i.passkey_add_device(&u, &challenge, again, "x").await }).await.is_err());

    // The old phone still works and is told, by name.
    old_events
        .wait("the alert of the new device", |n, v| n == "device_alerts" && v.as_array().is_some_and(|a| a.len() == 1 && a[0]["name"] == "new phone"))
        .await;
    assert_eq!(device_count(&old).await, 2);
    // The passkey stays, and so does the phrase: no new words are shown.
    assert_eq!(new.run(|i| async move { i.passkey_list().await }).await.unwrap().passkeys.len(), 1);
    let state = new.run(|i| async move { Ok(i.app_state()) }).await.unwrap();
    assert!(state.pending_mnemonic.is_none());
    // As after linking by QR code, the data waits to be locked with the account password,
    // which is the one from before; the old words are still the account's.
    assert!(!state.local_protected);
    assert_eq!(new.run(|i| async move { i.protect_local_data(NEW_PASSWORD).await }).await.unwrap_err().code, ErrorCode::InvalidPassword);
    new.run(|i| async move { i.protect_local_data(PASSWORD).await }).await.unwrap();
    assert!(new.run(|i| async move { Ok(i.app_state().local_protected) }).await.unwrap());
    assert_eq!(new.run(|i| async move { i.reveal_mnemonic(PASSWORD).await }).await.unwrap(), r.mnemonic);

    // --- the recovery phrase was replaced ---
    // A recovery replaces the words; a passkey added afterwards holds the new ones, which open
    // the recovery box. It adds a device all the same.
    let recovered = device(&base.path().join("recovered"));
    recover(&recovered, &pk, NEW_PASSWORD).await.unwrap();
    // The recovery took the passkey away.
    assert!(add_device(&stranger, &pk, "x").await.is_err());
    let words = recovered.run(|i| async move { i.reveal_mnemonic(NEW_PASSWORD).await }).await.unwrap();
    assert_ne!(words, r.mnemonic);
    let pk2 = SoftPasskey::new(14);
    add(&recovered, &pk2, NEW_PASSWORD).await.unwrap();
    let third = device(&base.path().join("third"));
    let acc = add_device(&third, &pk2, "third phone").await.unwrap();
    assert_eq!(acc.account_id, r.account.account_id);
    assert_eq!(device_count(&recovered).await, 2);
    third.run(|i| async move { i.protect_local_data(NEW_PASSWORD).await }).await.unwrap();
    assert_eq!(third.run(|i| async move { i.reveal_mnemonic(NEW_PASSWORD).await }).await.unwrap(), words);
    // The new device has the account's own keys, and may add passkeys itself.
    let theirs = third.run(|i| async move { i.account_secret() }).await.unwrap();
    assert!(theirs.0 == secret.0);
    let list = third.run(|i| async move { i.passkey_list().await }).await.unwrap();
    assert!(list.available && list.passkeys.len() == 1);
    add(&third, &SoftPasskey::new(15), NEW_PASSWORD).await.unwrap();
}
