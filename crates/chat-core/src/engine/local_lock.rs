//! The local database locked with the account password.
//!
//! The SQLCipher database is encrypted with a random 32-byte key. That key is stored next to
//! the database (`chat.db.lock`) wrapped with a key derived from the account password by
//! Argon2id, using a random salt that never leaves this device and its own domain prefix
//! (see [`crypto::derive_local_db_key`]). Without the password, the files on disk are
//! unreadable. By default nothing relies on the OS keystore: before the data is locked (before
//! login, or right after linking a device, until the password is entered) it lives only in
//! memory and is written to disk, already encrypted, when it is locked.
//!
//! While locked, the engine runs on an empty in-memory database until [`Inner::unlock`].
//! Changing the password only re-wraps the key, it never re-encrypts the database.
//!
//! Opt-in exception, per profile ("remember the password on this device"): the database key
//! is also saved in the operating system's secret store (crate::secrets: Keychain, Credential
//! Manager, Secret Service, Android Keystore), so the profile opens at startup without the
//! password ([`Inner::try_auto_unlock`]). `chat.db.auto` then holds only the name of that
//! entry, no secret. Off by default; turning it on requires the password once, as proof;
//! turning it off deletes the entry and the file. Without a secret store the option cannot be
//! turned on: the key is never written in clear instead. Whoever can use the unlocked user
//! session of the device can then open the data, which the UI says before enabling it
//! (docs/SECURITY-REVIEW-CLIENT.md).
//!
//! Versions before the secret store wrote the key itself to `chat.db.auto` (`{"v":1,"key"}`).
//! Such a file still opens the profile and is replaced at that moment by an entry in the
//! secret store, once the entry was read back and compared ([`Inner::migrate_plain_key`]).
//! Where no secret store answers it stays as it is (and the UI says so) until one does.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::Inner;
use crate::crypto::{self, b64, unb64, KdfParams};
use crate::db::Db;
use crate::error::{Context, CoreError, ErrorCode, Result};
use crate::secrets::{SecretStore, Secrets};

pub const LOCK_FILE: &str = "chat.db.lock";
const LOCK_TMP: &str = "chat.db.lock.tmp";
/// Present while "remember the password on this device" is on: names the entry of the secret
/// store that holds the database key (or, written by older versions, holds the key itself).
pub const AUTO_FILE: &str = "chat.db.auto";
const LOCK_AAD: &[u8] = b"chatapp/local-db/v1";

#[derive(Serialize, Deserialize)]
struct LockFile {
    v: u32,
    kdf: KdfParams,
    /// The database key, sealed with the password-derived key.
    wrapped_key: String,
}

/// `chat.db.auto`. v2: `id` names the entry of the secret store. v1 (older versions): `key` is
/// the database key itself. Deleting the file is enough to require the password again.
#[derive(Serialize, Deserialize)]
struct AutoFile {
    v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
}

/// What `chat.db.auto` says.
enum Saved {
    /// The option is off (or the file is unreadable).
    None,
    /// The key itself, as written by versions before the secret store.
    Plain(zeroize::Zeroizing<[u8; 32]>),
    /// The key is in the secret store, under [`secret_name`] of this id.
    Stored(String),
}

fn read_auto(data_dir: &Path) -> Saved {
    let Ok(raw) = crate::platform::fs::read(data_dir.join(AUTO_FILE)) else { return Saved::None };
    let Ok(file) = serde_json::from_slice::<AutoFile>(&raw) else { return Saved::None };
    if let Some(id) = file.id.filter(|id| is_entry_id(id)) {
        return Saved::Stored(id);
    }
    match file.key.and_then(|k| unb64(&k).ok()).and_then(|k| crypto::key32(&k).ok()) {
        Some(key) => Saved::Plain(zeroize::Zeroizing::new(key)),
        None => Saved::None,
    }
}

fn is_entry_id(id: &str) -> bool {
    (16..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Name of the secret store entry of a saved key. The id is random and says nothing about
/// the account.
fn secret_name(id: &str) -> String {
    format!("auto-unlock.{id}")
}

fn no_store(e: impl std::fmt::Display) -> CoreError {
    CoreError::new(ErrorCode::KeystoreUnavailable, format!("the system's secret store cannot be used: {e}"))
}

/// Saves `key` as a new entry of the secret store and returns its id, after reading the entry
/// back and comparing it (a store that accepts a write it cannot return is treated as absent).
async fn store_key(store: &Arc<dyn SecretStore>, key: &[u8; 32]) -> Result<String> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let name = secret_name(&id);
    let value = zeroize::Zeroizing::new(b64(key.to_vec()));
    store.set(&name, &value).await.map_err(no_store)?;
    let back = store.get(&name).await.map(|v| v.map(zeroize::Zeroizing::new));
    let same = matches!(&back, Ok(Some(v)) if crypto::ct_eq(v.as_bytes(), value.as_bytes()));
    if !same {
        let _ = store.delete(&name).await;
        return Err(match back {
            Err(e) => no_store(e),
            Ok(_) => no_store("the saved key did not read back"),
        });
    }
    Ok(id)
}

async fn derive(password: &str, kdf: &KdfParams) -> Result<[u8; 32]> {
    let (password, kdf) = (password.to_string(), kdf.clone());
    crate::platform::rt::spawn_blocking(move || crypto::derive_local_db_key(&password, &kdf))
        .await
        .ctx("local key derivation task")?
}

/// Makes an interrupted [`Inner::lock_with_password`] consistent again (startup only):
/// the new lock file is used if the database no longer opens with the device key.
pub fn finish_interrupted_lock(data_dir: &Path, device_key: &[u8; 32]) {
    let (lock, tmp) = (data_dir.join(LOCK_FILE), data_dir.join(LOCK_TMP));
    if !crate::platform::fs::exists(&tmp) {
        return;
    }
    if !crate::platform::fs::exists(&lock) && Db::open(&data_dir.join("chat.db"), device_key).is_err() {
        let _ = crate::platform::fs::rename(&tmp, &lock);
    } else {
        let _ = crate::platform::fs::remove_file(&tmp);
    }
}

pub fn is_locked_on_disk(data_dir: &Path) -> bool {
    crate::platform::fs::exists(data_dir.join(LOCK_FILE))
}

/// Whether the profile in `data_dir` opens without its password (`chat.db.auto` present).
/// Never asks the secret store (listing the profiles must not make the system prompt).
pub fn has_auto_unlock(data_dir: &Path) -> bool {
    crate::platform::fs::exists(data_dir.join(AUTO_FILE))
}

/// Whether the saved key of `data_dir` is still the file of an older version, in clear (no
/// secret store answered yet to take it over).
pub fn auto_unlock_plain(data_dir: &Path) -> bool {
    matches!(read_auto(data_dir), Saved::Plain(_))
}

/// Turns the option off for a profile directory that is going away (wiped or deleted), from
/// code that cannot wait: the file is removed now, the secret store entry in the background.
pub fn forget_saved_key(data_dir: &Path, secrets: &Secrets) {
    if let (Saved::Stored(id), Some(store)) = (read_auto(data_dir), secrets) {
        crate::secrets::delete_in_background(store, secret_name(&id));
    }
    remove_auto_file(data_dir);
}

/// Writes `chat.db.auto` atomically (replacing an older file with one rename), readable by
/// the owner only where the OS has file modes. It holds no secret.
fn write_auto_file(data_dir: &Path, id: &str) -> Result<()> {
    let path = data_dir.join(AUTO_FILE);
    let part = path.with_extension("auto.part");
    let file = AutoFile { v: 2, key: None, id: Some(id.to_string()) };
    crate::platform::fs::write(&part, serde_json::to_vec(&file)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o600));
    }
    crate::platform::fs::rename(&part, &path)?;
    Ok(())
}

fn remove_auto_file(data_dir: &Path) {
    let _ = crate::platform::fs::remove_file(data_dir.join(AUTO_FILE));
    let _ = crate::platform::fs::remove_file(data_dir.join(AUTO_FILE).with_extension("auto.part"));
}

impl Inner {
    fn lock_path(&self) -> PathBuf {
        self.data_dir.join(LOCK_FILE)
    }

    pub fn local_protected(&self) -> bool {
        crate::platform::fs::exists(self.lock_path())
    }

    fn read_lock_file(&self) -> Result<LockFile> {
        let raw = crate::platform::fs::read(self.lock_path())?;
        Ok(serde_json::from_slice(&raw)?)
    }

    /// Writes the lock file for `key` atomically (to `path`, or the real lock file).
    async fn write_lock_file(&self, password: &str, key: &[u8; 32], path: &PathBuf) -> Result<()> {
        let kdf = KdfParams::new_random();
        let kek = derive(password, &kdf).await?;
        let file = LockFile { v: 1, kdf, wrapped_key: b64(crypto::aead_seal(&kek, key, LOCK_AAD)?) };
        let part = path.with_extension("part");
        crate::platform::fs::write(&part, serde_json::to_vec(&file)?)?;
        crate::platform::fs::rename(&part, path)?;
        Ok(())
    }

    /// Opens the real database with the password (startup screen).
    pub async fn unlock(self: &Rc<Self>, password: &str) -> Result<()> {
        if !self.locked.get() {
            return Ok(());
        }
        let file = self.read_lock_file()?;
        let kek = derive(password, &file.kdf).await?;
        let key = crypto::aead_open(&kek, &unb64(&file.wrapped_key)?, LOCK_AAD)
            .map_err(|_| CoreError::new(ErrorCode::InvalidPassword, "wrong password"))?;
        let key = crypto::key32(&key)?;
        if !self.locked.get() {
            // Unlocked meanwhile by a concurrent call.
            return Ok(());
        }
        let db = Db::open(&self.data_dir.join("chat.db"), &key)?;
        *self.db.borrow_mut() = db;
        self.db_key.set(key);
        self.locked.set(false);
        self.load_session()?;
        self.start_temporary_mode()?;
        self.note_password_strength(password);
        if self.session().is_ok() {
            self.clone().start_background();
        }
        // A key saved in clear by an older version (the profile was opened with the password
        // this time) moves to the system's secret store.
        self.migrate_plain_key().await;
        Ok(())
    }

    /// Opens the real database with its key, already unwrapped with the password earlier in
    /// this run of the app (quick account switch, crate::profiles). Wrong key: invalid_password.
    pub async fn unlock_with_key(self: &Rc<Self>, key: [u8; 32]) -> Result<()> {
        if !self.locked.get() {
            return Ok(());
        }
        let db = Db::open(&self.data_dir.join("chat.db"), &key)
            .map_err(|_| CoreError::new(ErrorCode::InvalidPassword, "the saved key no longer opens this account"))?;
        *self.db.borrow_mut() = db;
        self.db_key.set(key);
        self.locked.set(false);
        self.load_session()?;
        self.start_temporary_mode()?;
        if self.session().is_ok() {
            self.clone().start_background();
        }
        Ok(())
    }

    /// The key of the database while it is open and locked with the password on disk (None
    /// otherwise): kept in memory by crate::profiles for quick switching back to this account.
    pub fn open_data_key(&self) -> Option<[u8; 32]> {
        (!self.locked.get() && self.local_protected()).then(|| self.db_key.get())
    }

    /// "Remember the password on this device" is on for this profile.
    pub fn auto_unlock_enabled(&self) -> bool {
        has_auto_unlock(&self.data_dir)
    }

    /// The saved key is still the file of an older version, in clear.
    pub fn auto_unlock_plain(&self) -> bool {
        auto_unlock_plain(&self.data_dir)
    }

    /// Saves the database key in the system's secret store so this profile opens without its
    /// password. The caller has just proven the password (unlock, or
    /// [`Inner::set_auto_unlock`]). Only for data that is open and locked with the password on
    /// disk. `keystore_unavailable` when the system has no secret store: nothing is saved.
    pub async fn enable_auto_unlock(&self) -> Result<()> {
        if self.locked.get() {
            return Err(CoreError::invalid("the local data is locked"));
        }
        if !self.local_protected() {
            return Err(CoreError::invalid("the local data is not protected with the password yet"));
        }
        let Some(store) = &self.secrets else {
            return Err(no_store("this build has none"));
        };
        let key = zeroize::Zeroizing::new(self.db_key.get());
        let before = read_auto(&self.data_dir);
        let id = store_key(store, &key).await?;
        if let Err(e) = write_auto_file(&self.data_dir, &id) {
            let _ = store.delete(&secret_name(&id)).await;
            return Err(e);
        }
        if let Saved::Stored(old) = before {
            let _ = store.delete(&secret_name(&old)).await;
        }
        Ok(())
    }

    /// Back to the default: the password is required again at startup. The entry of the
    /// secret store is deleted, then the file.
    pub async fn disable_auto_unlock(&self) {
        if let (Saved::Stored(id), Some(store)) = (read_auto(&self.data_dir), &self.secrets) {
            if let Err(e) = store.delete(&secret_name(&id)).await {
                log::warn!("could not delete the saved key from the system's secret store: {e}");
            }
        }
        remove_auto_file(&self.data_dir);
    }

    /// The setting as toggled from the UI: enabling needs the account password as proof.
    pub async fn set_auto_unlock(&self, enabled: bool, password: Option<&str>) -> Result<()> {
        if !enabled {
            self.disable_auto_unlock().await;
            return Ok(());
        }
        let Some(password) = password.filter(|p| !p.is_empty()) else {
            return Err(CoreError::new(ErrorCode::InvalidPassword, "the password is required to turn this on"));
        };
        if !self.check_lock_password(password).await? {
            return Err(CoreError::new(ErrorCode::InvalidPassword, "wrong password"));
        }
        self.enable_auto_unlock().await
    }

    /// Whether `password` opens the local lock file (the password the data on this device is
    /// locked with, which the unlock screen asks for).
    async fn check_lock_password(&self, password: &str) -> Result<bool> {
        let file = self.read_lock_file()?;
        let kek = derive(password, &file.kdf).await?;
        Ok(crypto::aead_open(&kek, &unb64(&file.wrapped_key)?, LOCK_AAD).is_ok())
    }

    /// A key saved in clear by an older version moves to the system's secret store: the new
    /// entry is written, read back and compared, and only then the file with the key is
    /// replaced by one that names the entry. On any failure the old file stays as it was (the
    /// profile keeps opening) and the move is tried again the next time the profile opens.
    pub(super) async fn migrate_plain_key(&self) {
        let Saved::Plain(key) = read_auto(&self.data_dir) else { return };
        let Some(store) = &self.secrets else {
            log::warn!("the saved key of this profile stays in its file: no system secret store");
            return;
        };
        let id = match store_key(store, &key).await {
            Ok(id) => id,
            Err(e) => {
                log::warn!("the saved key of this profile stays in its file: {e}");
                return;
            }
        };
        if let Err(e) = write_auto_file(&self.data_dir, &id) {
            log::warn!("the saved key of this profile stays in its file: {e}");
            let _ = store.delete(&secret_name(&id)).await;
        }
    }

    /// Startup without the password: opens the database with the key saved in the system's
    /// secret store (or in the file of an older version, which then moves there). Ok(false)
    /// when the option is off or the store does not answer now (the password is asked, the
    /// option stays on); a saved key that no longer opens the data, or an entry that is gone
    /// (data copied to another device), turns the option off.
    pub async fn try_auto_unlock(self: &Rc<Self>) -> Result<bool> {
        if !self.locked.get() {
            return Ok(true);
        }
        let key = match read_auto(&self.data_dir) {
            Saved::None => return Ok(false),
            Saved::Plain(key) => key,
            Saved::Stored(id) => {
                let Some(store) = &self.secrets else {
                    log::warn!("this profile has a saved key but there is no system secret store, asking for the password");
                    return Ok(false);
                };
                let saved = match store.get(&secret_name(&id)).await {
                    Ok(saved) => saved.map(zeroize::Zeroizing::new),
                    Err(e) => {
                        log::warn!("the system's secret store did not answer, asking for the password: {e}");
                        return Ok(false);
                    }
                };
                match saved.and_then(|v| unb64(&v).ok()).and_then(|k| crypto::key32(&k).ok()) {
                    Some(key) => zeroize::Zeroizing::new(key),
                    None => {
                        log::warn!("the saved key of this profile is gone from the system's secret store, asking for the password");
                        self.disable_auto_unlock().await;
                        return Ok(false);
                    }
                }
            }
        };
        match self.unlock_with_key(*key).await {
            Ok(()) => {
                self.migrate_plain_key().await;
                Ok(true)
            }
            Err(e) => {
                log::warn!("the saved key no longer opens this profile, asking for the password: {e}");
                self.disable_auto_unlock().await;
                Ok(false)
            }
        }
    }

    /// Re-encrypts the database with a fresh random key and locks that key with `password`.
    /// The key in the OS keystore no longer opens anything afterwards.
    pub async fn lock_with_password(&self, password: &str) -> Result<()> {
        if self.locked.get() {
            return Err(CoreError::invalid("the local data is locked"));
        }
        let key = crypto::random_bytes::<32>();
        let tmp = self.data_dir.join(LOCK_TMP);
        // A key saved for "remember the password" would be the old one.
        self.disable_auto_unlock().await;
        // Lock file first: if the app dies after the export/rekey, startup still finds the key.
        self.write_lock_file(password, &key, &tmp).await?;
        let db_path = self.data_dir.join("chat.db");
        let in_memory = self.db.borrow().is_memory();
        let result = if in_memory {
            // First write of the data to disk, encrypted with the new key from the start.
            for f in ["chat.db", "chat.db-wal", "chat.db-shm"] {
                let _ = crate::platform::fs::remove_file(self.data_dir.join(f));
            }
            let exported = self.db.borrow().export_to(&db_path, &key);
            match exported.and_then(|_| Db::open(&db_path, &key)) {
                Ok(db) => {
                    *self.db.borrow_mut() = db;
                    Ok(())
                }
                Err(e) => Err(e),
            }
        } else {
            // Older unprotected database on disk: re-encrypt it in place.
            self.db.borrow().rekey(&key)
        };
        if let Err(e) = result {
            let _ = crate::platform::fs::remove_file(&tmp);
            return Err(e);
        }
        self.db_key.set(key);
        crate::platform::fs::rename(&tmp, self.lock_path())?;
        Ok(())
    }

    /// Locks the local data with the account password after checking it (data from older
    /// versions, linked devices, or a password changed on another device).
    pub async fn protect_local_data(&self, password: &str) -> Result<()> {
        self.check_account_password(password).await?;
        self.note_password_strength(password);
        if self.local_protected() {
            let key = self.db_key.get();
            self.write_lock_file(password, &key, &self.lock_path()).await
        } else {
            self.lock_with_password(password).await
        }
    }

    /// The password changed (on this device): re-wrap the database key.
    pub(super) async fn rewrap_local_key(&self, new_password: &str) -> Result<()> {
        if !self.local_protected() || self.locked.get() {
            return Ok(());
        }
        let key = self.db_key.get();
        self.write_lock_file(new_password, &key, &self.lock_path()).await
    }

    /// Checks the account password: locally first, then against the current account key on
    /// the server (when it was changed on another device; the local copy is updated then).
    pub async fn check_account_password(&self, password: &str) -> Result<()> {
        if matches!(self.verify_password(password).await, Ok(true)) {
            return Ok(());
        }
        let s = self.session()?;
        let dto: crate::api::AccountDto = s.api.get("/v1/account").await?;
        let (Some(kdf), Some(wrapped)) = (dto.kdf, dto.wrapped_account_key) else {
            return Err(CoreError::new(ErrorCode::InvalidPassword, "wrong password"));
        };
        let wrapped = unb64(&wrapped)?;
        let keys = {
            let (password, kdf) = (password.to_string(), kdf.clone());
            crate::platform::rt::spawn_blocking(move || crypto::derive_password_keys(&password, &kdf))
                .await
                .ctx("password derivation task")??
        };
        let secret = crypto::unwrap_account_secret(&keys.wrap_key, &wrapped)
            .map_err(|_| CoreError::new(ErrorCode::InvalidPassword, "wrong password"))?;
        if !crypto::ct_eq(&secret.0, &self.account_secret()?.0) {
            return Err(CoreError::new(ErrorCode::InvalidPassword, "wrong password"));
        }
        let db = self.db.borrow();
        db.kv_set_json("kdf", &kdf)?;
        db.kv_set("wrapped_account_key", &wrapped)?;
        Ok(())
    }

    /// Whether the account password on the server differs from the one this device knows.
    pub(super) fn password_changed_elsewhere(&self, server_kdf: Option<&KdfParams>) -> bool {
        let Some(server) = server_kdf else { return false };
        match self.db.borrow().kv_get_json::<KdfParams>("kdf") {
            Ok(Some(local)) => local.salt != server.salt,
            _ => false,
        }
    }

    /// Forgotten password: deletes everything on this device so the account can be
    /// recovered (or logged in again) from scratch. History comes back from the backup.
    pub fn reset_local_data(&self) -> Result<()> {
        self.wipe_local("local_reset")
    }

    /// Removes the lock (after the database files were deleted).
    pub(super) fn remove_lock_files(&self) {
        for f in [LOCK_FILE, LOCK_TMP] {
            let _ = crate::platform::fs::remove_file(self.data_dir.join(f));
        }
        forget_saved_key(&self.data_dir, &self.secrets);
        self.db_key.set(self.device_key);
        self.locked.set(false);
    }
}
