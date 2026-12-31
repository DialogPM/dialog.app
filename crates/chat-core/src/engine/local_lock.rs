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
//! Changing the password gives the database a new key too ([`Inner::change_lock_password`]):
//! an old copy of the lock file with the old password then opens nothing of what is stored now.
//! In the browser, and in temporary mode, the same key is only wrapped again.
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
    /// Only while the database moves to a new key (a crash in between): that key, sealed the
    /// same way. The database opens with one of the two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_key: Option<String>,
}

impl LockFile {
    fn seal(kdf: &KdfParams, kek: &[u8; 32], key: &[u8; 32], next: Option<&[u8; 32]>) -> Result<Self> {
        Ok(Self {
            v: 1,
            kdf: kdf.clone(),
            wrapped_key: b64(crypto::aead_seal(kek, key, LOCK_AAD)?),
            next_key: next.map(|k| crypto::aead_seal(kek, k, LOCK_AAD).map(b64)).transpose()?,
        })
    }

    /// Replaces `path` in one step, readable by the owner only, and returns once it is on the
    /// disk: the database may be re-encrypted relying on it.
    fn save(&self, path: &Path) -> Result<()> {
        use std::io::Write;
        let part = path.with_extension("part");
        {
            let mut f = crate::platform::fs::File::create(&part)?;
            crate::platform::restrict_to_owner(&part);
            f.write_all(&serde_json::to_vec(self)?)?;
            f.sync_all()?;
        }
        crate::platform::fs::rename(&part, path)?;
        #[cfg(unix)]
        if let Some(dir) = path.parent() {
            let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
        }
        Ok(())
    }
}

fn open_key(kek: &[u8; 32], sealed: &str) -> Result<zeroize::Zeroizing<[u8; 32]>> {
    let plain = zeroize::Zeroizing::new(crypto::aead_open(kek, &unb64(sealed)?, LOCK_AAD)?);
    Ok(zeroize::Zeroizing::new(crypto::key32(&plain)?))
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
        let kek = zeroize::Zeroizing::new(derive(password, &kdf).await?);
        LockFile::seal(&kdf, &kek, key, None)?.save(path)
    }

    /// Locks the open database with a new password and moves it to a new key, so that the lock
    /// file and the password from before open nothing any more. Never at the price of the
    /// data: from the first step to the last the lock file on disk, under the new password,
    /// holds the key the database has at that moment.
    ///
    /// 1. the lock file is replaced by one with the current key and the next one;
    /// 2. the database is re-encrypted, one transaction ([`Db::rekey_checked`]);
    /// 3. the lock file is replaced by one with the new key only.
    ///
    /// A crash before or during 2 leaves the current key valid, one after it the next key;
    /// [`Inner::unlock`] tries both and finishes 3. If the re-encryption fails (no room for a
    /// second copy of the database, for example) the old key stays, wrapped with the new
    /// password only, as versions before this did.
    async fn change_lock_password(&self, password: &str) -> Result<()> {
        let path = self.lock_path();
        let kdf = KdfParams::new_random();
        let kek = zeroize::Zeroizing::new(derive(password, &kdf).await?);
        let key = zeroize::Zeroizing::new(self.db_key.get());
        #[cfg(not(target_arch = "wasm32"))]
        {
            // In temporary mode the chats live in this very connection, which a failed
            // re-encryption would have to give up.
            let movable = {
                let db = self.db.borrow();
                !db.is_memory() && db.conn.is_autocommit()
            } && !self.temporary_mode();
            if movable {
                return self.move_to_new_key(&path, &kdf, &kek, &key).await;
            }
        }
        LockFile::seal(&kdf, &kek, &key, None)?.save(&path)
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn move_to_new_key(&self, path: &Path, kdf: &KdfParams, kek: &[u8; 32], key: &[u8; 32]) -> Result<()> {
        let next = zeroize::Zeroizing::new(crypto::random_bytes::<32>());
        LockFile::seal(kdf, kek, key, Some(&next))?.save(path)?;
        let db_path = self.data_dir.join("chat.db");
        let moved = self.db.borrow().rekey_checked(&db_path, &next);
        if moved == Err(false) {
            log::warn!("the local database could not be re-encrypted; its key stays, under the new password");
            let db = Db::open(&db_path, key)?;
            *self.db.borrow_mut() = db;
            return LockFile::seal(kdf, kek, key, None)?.save(path);
        }
        self.db_key.set(*next);
        if moved.is_ok() {
            LockFile::seal(kdf, kek, &next, None)?.save(path)?;
        } else {
            log::warn!("the re-encrypted database is not fully written back yet; the lock file keeps both keys until the next unlock");
        }
        // The key saved for "remember the password" is the old one.
        if self.auto_unlock_enabled() {
            if let Err(e) = self.enable_auto_unlock().await {
                log::warn!("the new key could not be saved in the system's secret store, the password will be asked: {e}");
                self.disable_auto_unlock().await;
            }
        }
        Ok(())
    }

    /// Opens the real database with the password (startup screen).
    pub async fn unlock(self: &Rc<Self>, password: &str) -> Result<()> {
        if !self.locked.get() {
            return Ok(());
        }
        let file = self.read_lock_file()?;
        let kek = zeroize::Zeroizing::new(derive(password, &file.kdf).await?);
        let mut key = open_key(&kek, &file.wrapped_key).map_err(|_| CoreError::new(ErrorCode::InvalidPassword, "wrong password"))?;
        if !self.locked.get() {
            // Unlocked meanwhile by a concurrent call.
            return Ok(());
        }
        let db_path = self.data_dir.join("chat.db");
        let db = match (Db::open(&db_path, &key), &file.next_key) {
            (Ok(db), _) => db,
            // The app died while the database moved to a new key, after the move itself.
            (Err(e), Some(next)) => {
                key = open_key(&kek, next).map_err(|_| e)?;
                Db::open(&db_path, &key)?
            }
            (Err(e), None) => return Err(e),
        };
        if file.next_key.is_some() {
            // Only the key in use stays, once all of the database is in its file under it.
            let settled = db.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0));
            if matches!(settled, Ok(0)) {
                if let Err(e) = LockFile::seal(&file.kdf, &kek, &key, None).and_then(|f| f.save(&self.lock_path())) {
                    log::warn!("the lock file keeps a key that is no longer used: {e}");
                }
            }
        }
        *self.db.borrow_mut() = db;
        self.db_key.set(*key);
        self.locked.set(false);
        self.load_session()?;
        self.adopt_data_dir_at_open();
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
        self.adopt_data_dir_at_open();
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

    /// Proof of the password for a setting of this device that must not be changed by whoever
    /// merely holds the unlocked device (auto-answer, engine/auto_answer.rs). The same check as
    /// turning on "remember the password": the password that opens the local lock file, so it
    /// is asked even when the profile opens by itself. Data not locked with the password yet
    /// (older versions, a device just linked) is checked against the account key instead.
    pub(super) async fn require_lock_password(&self, password: &str) -> Result<()> {
        if password.is_empty() {
            return Err(CoreError::new(ErrorCode::InvalidPassword, "the password is required"));
        }
        let ok = if self.local_protected() { self.check_lock_password(password).await? } else { self.verify_password(password).await? };
        if !ok {
            return Err(CoreError::new(ErrorCode::InvalidPassword, "wrong password"));
        }
        Ok(())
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
            self.change_lock_password(password).await
        } else {
            self.lock_with_password(password).await
        }
    }

    /// The password changed (on this device): the local data is locked with the new one.
    pub(super) async fn relock_local_data(&self, new_password: &str) -> Result<()> {
        if !self.local_protected() || self.locked.get() {
            return Ok(());
        }
        self.change_lock_password(new_password).await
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::engine::{Core, CoreConfig, EventSink};

    struct NoEvents;
    impl EventSink for NoEvents {
        fn emit(&self, _: &str, _: serde_json::Value) {}
    }

    const OLD: &str = "the first password";
    const NEW: &str = "the second password";

    fn start(dir: &Path) -> Core {
        let secrets: Arc<dyn SecretStore> = Arc::new(crate::secrets::MemorySecrets::default());
        let config = CoreConfig { data_dir: dir.to_path_buf(), db_key: [9u8; 32], default_server_url: String::new(), platform: "test".into(), events: Arc::new(NoEvents) };
        Core::start_with_secrets(config, Some(secrets)).unwrap()
    }

    fn lock_file(dir: &Path) -> LockFile {
        serde_json::from_slice(&std::fs::read(dir.join(LOCK_FILE)).unwrap()).unwrap()
    }

    /// A directory whose database holds `note`, locked with `OLD`; returns its key.
    async fn locked_dir(dir: &Path) -> [u8; 32] {
        let c = start(dir);
        let key = c
            .run(|i| async move {
                i.lock_with_password(OLD).await?;
                i.db.borrow().kv_set("note", b"kept")?;
                Ok(i.db_key.get())
            })
            .await
            .unwrap();
        c.shutdown().await;
        key
    }

    async fn opens(dir: &Path, password: &'static str) -> bool {
        let c = start(dir);
        let r = c.run(move |i| async move {
            i.unlock(password).await?;
            let note = i.db.borrow().kv_get("note")?;
            assert_eq!(note.as_deref(), Some(&b"kept"[..]));
            Ok(())
        });
        let ok = r.await.is_ok();
        c.shutdown().await;
        ok
    }

    #[tokio::test]
    async fn a_password_change_leaves_nothing_for_the_old_lock_file() {
        let dir = tempfile::tempdir().unwrap();
        let old_key = locked_dir(dir.path()).await;
        let old_lock = std::fs::read(dir.path().join(LOCK_FILE)).unwrap();
        let c = start(dir.path());
        c.run(move |i| async move {
            i.unlock(OLD).await?;
            i.enable_auto_unlock().await?;
            i.relock_local_data(NEW).await?;
            assert_ne!(i.db_key.get(), old_key);
            // The connection goes on working, and the remembered key is the new one.
            i.db.borrow().kv_set("after", b"x")?;
            let Saved::Stored(id) = read_auto(&i.data_dir) else { panic!("the option stays on") };
            let saved = i.secrets.as_ref().unwrap().get(&secret_name(&id)).await.unwrap().unwrap();
            assert_eq!(saved, b64(i.db_key.get()));
            Ok(())
        })
        .await
        .unwrap();
        c.shutdown().await;
        assert!(lock_file(dir.path()).next_key.is_none());
        assert!(Db::open(&dir.path().join("chat.db"), &old_key).is_err());
        assert!(!opens(dir.path(), OLD).await);
        assert!(opens(dir.path(), NEW).await);
        // Whoever kept the old lock file and knows the old password.
        std::fs::write(dir.path().join(LOCK_FILE), old_lock).unwrap();
        assert!(!opens(dir.path(), OLD).await);
    }

    /// The app dies in the middle: the lock file holds both keys, the database has either.
    #[tokio::test]
    async fn an_interrupted_password_change_loses_nothing() {
        for moved in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let old_key = locked_dir(dir.path()).await;
            let next = [0x5a; 32];
            let kdf = KdfParams::new_random();
            let kek = derive(NEW, &kdf).await.unwrap();
            LockFile::seal(&kdf, &kek, &old_key, Some(&next)).unwrap().save(&dir.path().join(LOCK_FILE)).unwrap();
            let db_path = dir.path().join("chat.db");
            if moved {
                assert_eq!(Db::open(&db_path, &old_key).unwrap().rekey_checked(&db_path, &next), Ok(()));
            }
            assert!(!opens(dir.path(), OLD).await);
            assert!(opens(dir.path(), NEW).await);
            let left = lock_file(dir.path());
            assert!(left.next_key.is_none(), "the unused key is dropped");
            assert_eq!(*open_key(&kek, &left.wrapped_key).unwrap(), if moved { next } else { old_key });
            assert!(opens(dir.path(), NEW).await);
        }
    }

    /// Not a test by itself: the process `a_killed_reencryption_loses_nothing` kills.
    #[test]
    fn reencrypts_until_killed() {
        let Ok(dir) = std::env::var("CHATAPP_TEST_REKEY_DIR") else { return };
        let path = Path::new(&dir).join("chat.db");
        let db = Db::open(&path, &[1; 32]).unwrap();
        println!("started");
        let _ = db.rekey_checked(&path, &[2; 32]);
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    /// Killed at any moment of the re-encryption, the database opens whole with one of the two
    /// keys the lock file holds.
    #[test]
    fn a_killed_reencryption_loses_nothing() {
        use std::io::BufRead;
        for wait_ms in [0u64, 40, 80, 120, 160, 200, 250, 400] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("chat.db");
            {
                let db = Db::open(&path, &[1; 32]).unwrap();
                for k in 0..64u8 {
                    db.kv_set(&format!("k{k}"), &vec![k; 128 * 1024]).unwrap();
                }
            }
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "engine::local_lock::tests::reencrypts_until_killed", "--nocapture"])
                .env("CHATAPP_TEST_REKEY_DIR", dir.path())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let out = std::io::BufReader::new(child.stdout.take().unwrap());
            assert!(out.lines().map_while(|l| l.ok()).any(|l| l.contains("started")));
            std::thread::sleep(std::time::Duration::from_millis(wait_ms));
            child.kill().unwrap();
            child.wait().unwrap();
            let db = Db::open(&path, &[1; 32]).or_else(|_| Db::open(&path, &[2; 32])).unwrap_or_else(|e| panic!("killed after {wait_ms} ms: {e}"));
            for k in 0..64u8 {
                assert_eq!(db.kv_get(&format!("k{k}")).unwrap().unwrap(), vec![k; 128 * 1024], "killed after {wait_ms} ms");
            }
        }
    }

    /// The re-encryption cannot run (here another connection holds the write lock; a full disk
    /// ends the same way): the data stays readable and writable, under the new password.
    #[tokio::test]
    async fn a_failed_reencryption_keeps_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let old_key = locked_dir(dir.path()).await;
        let c = start(dir.path());
        let path = dir.path().join("chat.db");
        c.run(move |i| async move {
            i.unlock(OLD).await?;
            i.db.borrow().conn.busy_timeout(std::time::Duration::from_millis(50))?;
            let other = Db::open(&path, &old_key)?;
            other.conn.execute_batch("BEGIN IMMEDIATE;")?;
            i.relock_local_data(NEW).await?;
            other.conn.execute_batch("ROLLBACK;")?;
            assert_eq!(i.db_key.get(), old_key);
            i.db.borrow().kv_set("after", b"x")?;
            Ok(())
        })
        .await
        .unwrap();
        c.shutdown().await;
        assert!(lock_file(dir.path()).next_key.is_none());
        assert!(!opens(dir.path(), OLD).await);
        assert!(opens(dir.path(), NEW).await);
        assert_eq!(Db::open(&dir.path().join("chat.db"), &old_key).unwrap().kv_get("after").unwrap().as_deref(), Some(&b"x"[..]));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_local_files_are_for_the_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        locked_dir(dir.path()).await;
        let c = start(dir.path());
        c.run(|i| async move {
            i.unlock(OLD).await?;
            i.db.borrow().kv_set("after", b"x")
        })
        .await
        .unwrap();
        for f in ["chat.db", "chat.db-wal", "chat.db-shm", LOCK_FILE] {
            let mode = std::fs::metadata(dir.path().join(f)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{f}");
        }
        c.shutdown().await;
    }
}
