//! Recovery evicts whoever held the account secret (security audit of 17 December 2026,
//! F-af65bf0bb9): a thief who has the old 24 words (the account secret) and a passkey of the
//! account watches the owner recover. Afterwards neither the old words nor the passkey nor
//! the old password get the thief back in; the owner has new words, which recover the
//! account (and are replaced in turn). An app from before the change still recovers an
//! account whose phrase was never replaced, and is refused, without harm, on one whose was.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8081 cargo test -p chat-core --test e2e_recovery_rotation`

use std::path::Path;
use std::sync::Arc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chat_core::api::ApiClient;
use chat_core::crypto::{self, b64, unb64, AccountKeys, AccountSecret, KdfParams};
use chat_core::engine::passkey::PasskeyAssertion;
use chat_core::model::AccountInfo;
use chat_core::{Core, CoreConfig, ErrorCode, EventSink};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use serde_json::{json, Value};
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

/// A software passkey (as in e2e_passkey.rs).
struct SoftPasskey {
    key: EcdsaKeyPair,
    id: Vec<u8>,
    prf: [u8; 32],
}

impl SoftPasskey {
    fn new(seed: u8) -> Self {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        let mut id = vec![seed; 4];
        id.extend_from_slice(&Sha256::digest(key.public_key().as_ref())[..16]);
        Self { key, id, prf: [seed; 32] }
    }

    fn bytes(b: &[u8]) -> Vec<u8> {
        let mut out = if b.len() < 24 { vec![0x40 | b.len() as u8] } else { vec![0x58, b.len() as u8] };
        out.extend_from_slice(b);
        out
    }

    fn attestation(&self, rp_id: &str) -> Vec<u8> {
        let pk = self.key.public_key().as_ref();
        let mut auth = Sha256::digest(rp_id.as_bytes()).to_vec();
        auth.push(0x45);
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
        serde_json::from_value(json!({
            "credential_id": b64url(&self.id),
            "authenticator_data": b64url(&auth),
            "client_data_json": b64url(&client),
            "signature": b64url(sig.as_ref()),
            "prf_output": b64url(&self.prf),
        }))
        .unwrap()
    }
}

const PASSWORD: &str = "Rotation-test-password-1";
const OWNER_PASSWORD: &str = "Rotation-owner-password-2";
const THIEF_PASSWORD: &str = "Rotation-thief-password-3";

async fn add_passkey(core: &Core, pk: &SoftPasskey, password: &'static str) -> chat_core::Result<()> {
    let opts = core.run(|i| async move { i.passkey_create_options().await }).await?;
    let (att, id, prf) = (b64url(&pk.attestation(&opts.rp_id)), b64url(&pk.id), b64url(&pk.prf));
    core.run(move |i| async move { i.passkey_add(password, &att, &id, &prf, "ios").await }).await.map(|_| ())
}

async fn passkey_recover(core: &Core, pk: &SoftPasskey, new_password: &'static str) -> chat_core::Result<AccountInfo> {
    let u = server();
    let ch = core.run(move |i| async move { i.passkey_recover_begin(&u).await }).await?;
    let assertion = pk.assertion(&ch.rp_id, &ch.challenge);
    let u = server();
    core.run(move |i| async move { i.passkey_recover(&u, &ch.challenge, assertion, new_password, "recovered").await }).await
}

async fn recover(core: &Core, number: &str, words: &[String], passphrase: &'static str, password: &'static str) -> chat_core::Result<AccountInfo> {
    let (u, number, words) = (server(), number.to_string(), words.to_vec());
    core.run(move |i| async move { i.recover_with_passphrase(&u, &number, &words, passphrase, password, "device").await }).await
}

async fn login(core: &Core, number: &str, password: &'static str) -> chat_core::Result<AccountInfo> {
    let (u, number) = (server(), number.to_string());
    core.run(move |i| async move { i.login(&u, &number, password, "device", None).await }).await
}

/// The words the app shows after the recovery, and whether it says they replace the old ones.
async fn words_to_write_down(core: &Core) -> (Vec<String>, bool) {
    let st = core.run(|i| async move { Ok(i.app_state()) }).await.unwrap();
    (st.pending_mnemonic.unwrap_or_default(), st.mnemonic_replaced)
}

/// A recovery as apps before the change make it: the phrase secret is the account secret,
/// no recovery box is asked for and no new phrase is sent.
async fn old_app_recover(number: &str, phrase_secret: &AccountSecret, new_password: &str) -> chat_core::Result<Value> {
    let api = ApiClient::new(&server(), None);
    let ch: Value = api.post("/v1/auth/recover/challenge", &json!({ "number": number })).await?;
    let challenge = ch["challenge"].as_str().unwrap().to_string();
    let keys = AccountKeys::derive(phrase_secret)?;
    let kdf = KdfParams::new_random();
    let pw = crypto::derive_password_keys(new_password, &kdf)?;
    let wrapped = crypto::wrap_account_secret(&pw.wrap_key, phrase_secret, None)?;
    api.post(
        "/v1/auth/recover",
        &json!({
            "number": number,
            "challenge": challenge,
            "signature": b64(keys.sign_recovery_challenge(&unb64(&challenge)?)),
            "kdf": kdf,
            "auth_key": b64(pw.auth_key),
            "wrapped_account_key": b64(&wrapped),
            "device": {"name": "old app", "platform": "cli", "registration_id": 7},
        }),
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovery_evicts_whoever_held_the_old_secret() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let url = server();

    // The owner's account, with a passkey. The thief got the 24 words (the account secret,
    // e.g. from a compromised device) and the passkey.
    let first = device(&base.path().join("first"));
    let u = url.clone();
    let r = first.run(move |i| async move { i.register(&u, PASSWORD, "first").await }).await.unwrap();
    let number = r.account.number.clone();
    let old_words = r.mnemonic.clone();
    let pk = SoftPasskey::new(1);
    add_passkey(&first, &pk, PASSWORD).await.unwrap();

    // The owner recovers.
    let owner = device(&base.path().join("owner"));
    let acc = recover(&owner, &number, &old_words, "", OWNER_PASSWORD).await.unwrap();
    assert_eq!(acc.account_id, r.account.account_id);
    // New words, shown once to be written down, said to replace the old ones; the
    // recovery phrase shown later is the same.
    let (new_words, replaced) = words_to_write_down(&owner).await;
    assert_eq!(new_words.len(), 24);
    assert_ne!(new_words, old_words);
    assert!(replaced);
    assert_eq!(owner.run(|i| async move { i.reveal_mnemonic(OWNER_PASSWORD).await }).await.unwrap(), new_words);
    assert!(!owner.run(|i| async move { Ok(i.app_state().seed_passphrase) }).await.unwrap());
    owner.run(|i| async move { i.confirm_mnemonic_saved() }).await.unwrap();
    assert_eq!(words_to_write_down(&owner).await, (vec![], false));
    // The passkeys went with the recovery.
    assert!(owner.run(|i| async move { i.passkey_list().await }).await.unwrap().passkeys.is_empty());

    // The thief: not with the old words, not with the passkey, not with the old password.
    let thief = device(&base.path().join("thief"));
    let err = recover(&thief, &number, &old_words, "", THIEF_PASSWORD).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidMnemonic, "{err:?}");
    assert!(passkey_recover(&thief, &pk, THIEF_PASSWORD).await.is_err());
    let err = login(&thief, &number, PASSWORD).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidPassword, "{err:?}");
    // Nor by speaking to the server directly with the old secret.
    let old_secret = crypto::parse_mnemonic(&old_words).unwrap();
    let err = old_app_recover(&number, &old_secret, THIEF_PASSWORD).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Unauthorized, "{err:?}");
    // The owner is still in.
    login(&device(&base.path().join("owner-login")), &number, OWNER_PASSWORD).await.unwrap();

    // The new words recover the account (same account, same identity: the secret is kept)
    // and are replaced in turn.
    let again = device(&base.path().join("again"));
    let acc = recover(&again, &number, &new_words, "", "Rotation-owner-password-4").await.unwrap();
    assert_eq!(acc.account_id, r.account.account_id);
    let (newer_words, replaced) = words_to_write_down(&again).await;
    assert!(replaced);
    assert_ne!(newer_words, new_words);
    let kept = again.run(|i| async move { Ok(i.account_secret()?.0) }).await.unwrap();
    assert_eq!(kept, old_secret.0, "the account secret (and the identity key) stays");
    let err = recover(&thief, &number, &new_words, "", THIEF_PASSWORD).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidMnemonic);

    // An app from before the change, with the current words, is refused (it would store what
    // the words derive as the account secret) and changes nothing.
    let current = crypto::parse_mnemonic(&newer_words).unwrap();
    let err = old_app_recover(&number, &current, THIEF_PASSWORD).await.unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict, "{err:?}");
    login(&device(&base.path().join("still")), &number, "Rotation-owner-password-4").await.unwrap();

    // A device that signs in with the password learns there is no seed passphrase, may add
    // a passkey, and that passkey recovers the account (with new words again).
    let laptop = device(&base.path().join("laptop"));
    login(&laptop, &number, "Rotation-owner-password-4").await.unwrap();
    assert_eq!(laptop.run(|i| async move { i.reveal_mnemonic("Rotation-owner-password-4").await }).await.unwrap(), newer_words);
    assert!(laptop.run(|i| async move { i.passkey_list().await }).await.unwrap().available);
    assert!(!laptop.run(|i| async move { Ok(i.app_state().seed_passphrase) }).await.unwrap());
    let pk2 = SoftPasskey::new(2);
    add_passkey(&laptop, &pk2, "Rotation-owner-password-4").await.unwrap();
    let phone = device(&base.path().join("phone"));
    let acc = passkey_recover(&phone, &pk2, "Rotation-owner-password-5").await.unwrap();
    assert_eq!(acc.account_id, r.account.account_id);
    let (after_passkey, replaced) = words_to_write_down(&phone).await;
    assert!(replaced);
    assert_ne!(after_passkey, newer_words);
    assert!(passkey_recover(&thief, &pk2, THIEF_PASSWORD).await.is_err(), "the passkey went with that recovery");

    for core in [first, owner, thief, again, laptop, phone] {
        core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_seed_passphrase_stays_with_the_new_words() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    const PASSPHRASE: &str = "al 25-lea cuvânt";

    let first = device(&base.path().join("first"));
    let u = server();
    let r = first.run(move |i| async move { i.register_with_passphrase(&u, PASSWORD, "first", PASSPHRASE).await }).await.unwrap();
    let number = r.account.number.clone();

    let owner = device(&base.path().join("owner"));
    recover(&owner, &number, &r.mnemonic, PASSPHRASE, OWNER_PASSWORD).await.unwrap();
    let (new_words, replaced) = words_to_write_down(&owner).await;
    assert!(replaced);
    assert_ne!(new_words, r.mnemonic);
    assert!(owner.run(|i| async move { Ok(i.app_state().seed_passphrase) }).await.unwrap());
    assert_eq!(owner.run(|i| async move { i.reveal_mnemonic(OWNER_PASSWORD).await }).await.unwrap(), new_words);

    // The old words fail even with the passphrase; the new words need it too.
    let other = device(&base.path().join("other"));
    assert_eq!(recover(&other, &number, &r.mnemonic, PASSPHRASE, THIEF_PASSWORD).await.unwrap_err().code, ErrorCode::InvalidMnemonic);
    assert_eq!(recover(&other, &number, &new_words, "", THIEF_PASSWORD).await.unwrap_err().code, ErrorCode::InvalidMnemonic);

    // A device signing in with the password learns that the words need the passphrase.
    let laptop = device(&base.path().join("laptop"));
    login(&laptop, &number, OWNER_PASSWORD).await.unwrap();
    assert!(!laptop.run(|i| async move { i.passkey_list().await }).await.unwrap().available);
    assert!(laptop.run(|i| async move { Ok(i.app_state().seed_passphrase) }).await.unwrap());
    laptop.shutdown().await;

    let again = device(&base.path().join("again"));
    let acc = recover(&again, &number, &new_words, PASSPHRASE, "Rotation-owner-password-4").await.unwrap();
    assert_eq!(acc.account_id, r.account.account_id);

    for core in [first, owner, other, again] {
        core.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_old_app_still_recovers_an_account_whose_phrase_was_never_replaced() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();

    let first = device(&base.path().join("first"));
    let u = server();
    let r = first.run(move |i| async move { i.register(&u, PASSWORD, "first").await }).await.unwrap();
    let number = r.account.number.clone();
    let words = crypto::parse_mnemonic(&r.mnemonic).unwrap();
    let resp = old_app_recover(&number, &words, OWNER_PASSWORD).await.unwrap();
    assert_eq!(resp["account_id"].as_str(), Some(r.account.account_id.as_str()));
    // The phrase stays what it was (that app could not show new words): it recovers again.
    let later = device(&base.path().join("later"));
    recover(&later, &number, &r.mnemonic, "", "Rotation-owner-password-4").await.unwrap();
    assert!(words_to_write_down(&later).await.1);

    first.shutdown().await;
    later.shutdown().await;
}
