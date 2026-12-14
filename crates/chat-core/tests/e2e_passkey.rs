//! Account recovery with a passkey against a real server: a passkey added to an account
//! recovers it without the 24 words; another passkey, a wrong password or an account with a
//! seed passphrase do not.
//!
//! The passkey here is a software one (a P-256 key and a fixed PRF secret), built the way
//! authenticators build theirs.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8081 cargo test -p chat-core --test e2e_passkey`

use std::path::Path;
use std::sync::Arc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chat_core::engine::passkey::PasskeyAssertion;
use chat_core::{Core, CoreConfig, ErrorCode, EventSink};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use serde_json::Value;
use sha2::{Digest, Sha256};

struct NoEvents;

impl EventSink for NoEvents {
    fn emit(&self, _event: &str, _payload: Value) {}
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn device(dir: &Path) -> Core {
    std::fs::create_dir_all(dir).unwrap();
    Core::start(CoreConfig {
        data_dir: dir.to_path_buf(),
        db_key: [7u8; 32],
        default_server_url: server(),
        platform: "cli".into(),
        events: Arc::new(NoEvents),
    })
    .unwrap()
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

    // The passkey recovers the account on a new device: same account, new password.
    let second = device(&base.path().join("second"));
    let acc = recover(&second, &pk, NEW_PASSWORD).await.unwrap();
    assert_eq!(acc.account_id, r.account.account_id);
    assert_eq!(acc.number, r.account.number);
    // The 24 words are the same as before, and the new password shows them.
    let words = second.run(|i| async move { i.reveal_mnemonic(NEW_PASSWORD).await }).await.unwrap();
    assert_eq!(words, r.mnemonic);
    // The passkey is still there after the recovery, and can be removed.
    let list = second.run(|i| async move { i.passkey_list().await }).await.unwrap();
    assert_eq!(list.passkeys.len(), 1);
    let id = list.passkeys[0].id.clone();
    second.run(move |i| async move { i.passkey_remove(&id).await }).await.unwrap();
    assert!(second.run(|i| async move { i.passkey_list().await }).await.unwrap().passkeys.is_empty());
    // Removed: it recovers nothing any more.
    let third = device(&base.path().join("third"));
    assert!(recover(&third, &pk, "Passkey-recovery-test-3").await.is_err());

    // An account with a seed passphrase is not offered passkeys.
    let seeded = device(&base.path().join("seeded"));
    let u = url.clone();
    seeded.run(move |i| async move { i.register_with_passphrase(&u, PASSWORD, "seeded", "al 25-lea cuvânt").await }).await.unwrap();
    assert!(!seeded.run(|i| async move { i.passkey_list().await }).await.unwrap().available);
    assert!(add(&seeded, &SoftPasskey::new(4), PASSWORD).await.is_err());
}
