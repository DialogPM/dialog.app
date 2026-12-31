//! Local profiles: several accounts on one device, each with its own data directory. Shared by
//! the desktop shell (app/src-tauri/src/profiles.rs) and the mobile bridge (mobile/rust).
//!
//! Layout under the base directory (the app's data directory):
//! - `profiles/<random id>/`: one account's data (database, lock file, media).
//! - the base directory itself: the account of versions before profiles, kept in place
//!   (registered as the profile "default" whose `dir` is "").
//! - `profiles.json`: the registry shown on the start screen. It never holds a password, a key
//!   or the account number: only a display label, the last 4 digits and the server host (all
//!   three left out for hidden profiles), the last use time, and a salted Argon2 hash of the
//!   number so a hidden profile can be opened by typing its full number.
//!
//! One profile is active per process. The app starts on a blank profile (a new, unregistered
//! directory whose data stays in memory) that shows the start screen; opening a profile starts a
//! second core on its directory, unlocks it with the password, then swaps it in and shuts the
//! previous core down (networking stopped, database closed). Only the active profile's core
//! runs, so notifications, calls and sync only ever come from the active account. A new
//! account (created, logged in or linked on the blank profile) joins the registry once its
//! local data is locked with the password. A profile whose data is wiped (log out, device
//! removed, account deleted, forgotten password) leaves the registry.
//!
//! The registry also holds the device's guard (crate::guard): the emergency password and the
//! wipe after wrong passwords. Every password typed to open an account goes through
//! [`Profiles::open`], [`Profiles::open_by_number`] or [`Profiles::app_unlock`], which check it
//! against the account and the guard at the same time and destroy hidden accounts when the
//! guard says so ([`Profiles::destroy_sensitive`]).
//!
//! Nothing here depends on a particular async runtime: blocking work (starting a core, the
//! Argon2 hash) runs on a short-lived thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::engine::{backup, local_lock};
use crate::guard::{Guard, Outcome, WipeScope};
use crate::proxy::{ProxyReq, ProxySettings, ProxyTestReq};
use crate::secrets::Secrets;
use crate::{Core, CoreConfig, CoreError, ErrorCode, EventSink};

pub const REGISTRY_FILE: &str = "profiles.json";
pub const PROFILES_DIR: &str = "profiles";
/// Id given to the account found directly in the base directory.
pub const LEGACY_ID: &str = "default";
/// Files of the local lock (engine/local_lock.rs): a profile holds an account on disk only
/// while one of them exists.
const LOCK_FILES: &[&str] = &["chat.db.lock", "chat.db.lock.tmp"];
/// Files a profile's data is made of (also the legacy profile inside the base directory).
const DATA_FILES: &[&str] =
    &["chat.db", "chat.db-wal", "chat.db-shm", "chat.db.lock", "chat.db.lock.tmp", "chat.db.lock.part", "chat.db.auto", "chat.db.auto.part", "db.key", backup::PURGE_FILE];
const DATA_DIRS: &[&str] = &["media", "media-temp"];
/// Files that hold or wrap a profile's keys: overwritten before they are deleted when a
/// profile is destroyed (the database and media cannot be decrypted once they are gone).
const KEY_FILES: &[&str] = &["chat.db.lock", "chat.db.lock.tmp", "chat.db.lock.part", "db.key"];
/// Commands after which the active profile's registry entry may need to be created or updated
/// (the account was just set up, its data locked, or its name changed).
const REFRESH_AFTER: &[&str] = &[
    "register",
    "login",
    "recover",
    "passkey_recover",
    "passkey_add_device",
    "login_wait_approval",
    "link_wait",
    "protect_local_data",
    "unlock",
    "set_profile",
    "confirm_mnemonic_saved",
];

fn now_ms() -> i64 {
    crate::platform::time::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn has_lock(dir: &Path) -> bool {
    LOCK_FILES.iter().any(|f| crate::platform::fs::exists(dir.join(f)))
}

fn server_host(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?;
    Some(match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    })
}

fn number_hash(number: &str, salt_hex: &str) -> Option<String> {
    let salt = hex::decode(salt_hex).ok()?;
    crate::crypto::profile_number_hash(number, &salt).ok().map(hex::encode)
}

/// Runs blocking work on its own thread and waits for it without blocking the caller's runtime.
#[cfg(not(target_arch = "wasm32"))]
async fn blocking<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Result<R, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("profiles".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .map_err(|e| err("internal", &e.to_string()))?;
    rx.await.map_err(|e| err("internal", &e.to_string()))
}

/// The browser has no threads: the work runs in place (in the core's Web Worker).
#[cfg(target_arch = "wasm32")]
async fn blocking<R: 'static>(f: impl FnOnce() -> R + 'static) -> Result<R, String> {
    Ok(f())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProfileEntry {
    pub id: String,
    /// Data directory relative to the base directory ("" = the base directory itself).
    pub dir: String,
    /// Profile name the user set (None: shown as "Account").
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub last4: Option<String>,
    #[serde(default)]
    pub server_host: Option<String>,
    /// Unix ms.
    #[serde(default)]
    pub last_used: i64,
    /// Not listed on the start screen ("Open another account on this device" finds it).
    #[serde(default)]
    pub hidden: bool,
    /// Hex salt and Argon2 hash of the account number (crypto::profile_number_hash).
    #[serde(default)]
    pub number_salt: Option<String>,
    #[serde(default)]
    pub number_hash: Option<String>,
}

impl ProfileEntry {
    /// Hidden profiles keep nothing that identifies the account.
    fn scrub_if_hidden(&mut self) {
        if self.hidden {
            self.label = None;
            self.last4 = None;
            self.server_host = None;
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub profiles: Vec<ProfileEntry>,
    /// The emergency password and the wipe after wrong passwords (crate::guard).
    #[serde(default)]
    pub guard: Guard,
}

/// A profile as listed on the start screen.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ProfileCard {
    pub id: String,
    pub label: Option<String>,
    pub last4: Option<String>,
    pub server_host: Option<String>,
    pub last_used: i64,
    /// Opened with its password since the app started: switching to it needs no password.
    pub unlocked: bool,
    /// "Remember the password on this device" is on: opens without a password
    /// (`profile_open_auto`; at startup `profiles_auto_open` opens the most recent one).
    pub auto_unlock: bool,
    /// The account in use now.
    pub active: bool,
}

impl Registry {
    /// Reads the registry; a missing or unreadable file gives an empty one (the profiles on disk
    /// are found again by [`Registry::reconcile`]).
    pub fn load(base: &Path) -> Self {
        match crate::platform::fs::read(base.join(REGISTRY_FILE)) {
            Ok(raw) => serde_json::from_slice(&raw).unwrap_or_else(|e| {
                log::warn!("unreadable profile list, rebuilding it: {e}");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// Writes the registry atomically: a temporary file, flushed, then renamed over the old one.
    pub fn save(&self, base: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let path = base.join(REGISTRY_FILE);
        let tmp = base.join(format!("{REGISTRY_FILE}.tmp"));
        let data = serde_json::to_vec_pretty(&Registry { version: 1, profiles: self.profiles.clone(), guard: self.guard.clone() })?;
        {
            let mut f = crate::platform::fs::File::create(&tmp)?;
            crate::platform::restrict_to_owner(&tmp);
            f.write_all(&data)?;
            f.sync_all()?;
        }
        crate::platform::fs::rename(&tmp, &path)
    }

    pub fn get(&self, id: &str) -> Option<&ProfileEntry> {
        self.profiles.iter().find(|p| p.id == id)
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut ProfileEntry> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id);
        self.profiles.len() != before
    }

    /// Matches the registry with the directories: entries whose data is gone are dropped, and
    /// locked data without an entry (the account of an older version in the base directory, or
    /// an entry lost in a crash) is added as an unnamed profile. Returns whether it changed.
    pub fn reconcile(&mut self, base: &Path) -> bool {
        let before = self.clone();
        self.profiles.retain(|p| is_safe_rel_dir(&p.dir) && has_lock(&base.join(&p.dir)));
        if has_lock(base) && !self.profiles.iter().any(|p| p.dir.is_empty()) {
            let id = if self.get(LEGACY_ID).is_none() { LEGACY_ID.to_string() } else { new_id() };
            self.profiles.push(ProfileEntry { id, dir: String::new(), ..Default::default() });
        }
        if let Ok(entries) = crate::platform::fs::read_dir(base.join(PROFILES_DIR)) {
            let mut found: Vec<String> = entries
                .filter_map(|e| e.ok())
                .filter(|e| crate::platform::fs::is_dir(e.path()) && has_lock(&e.path()))
                .filter_map(|e| e.file_name().to_str().map(str::to_string))
                .collect();
            found.sort();
            for name in found {
                let rel = format!("{PROFILES_DIR}/{name}");
                if !self.profiles.iter().any(|p| p.dir == rel) {
                    let id = if self.get(&name).is_none() { name } else { new_id() };
                    self.profiles.push(ProfileEntry { id, dir: rel, ..Default::default() });
                }
            }
        }
        *self != before
    }

    /// Profiles shown on the start screen, most recently used first.
    pub fn visible(&self) -> Vec<ProfileCard> {
        let mut list: Vec<ProfileCard> = self
            .profiles
            .iter()
            .filter(|p| !p.hidden)
            .map(|p| ProfileCard {
                id: p.id.clone(),
                label: p.label.clone(),
                last4: p.last4.clone(),
                server_host: p.server_host.clone(),
                last_used: p.last_used,
                unlocked: false,
                auto_unlock: false,
                active: false,
            })
            .collect();
        list.sort_by(|a, b| b.last_used.cmp(&a.last_used));
        list
    }

    /// The profiles a wipe of `scope` destroys (crate::guard), as (id, dir).
    pub fn wipe_targets(&self, scope: WipeScope) -> Vec<(String, String)> {
        self.profiles
            .iter()
            .filter(|p| scope == WipeScope::All || p.hidden)
            .map(|p| (p.id.clone(), p.dir.clone()))
            .collect()
    }

    /// The profile of an account number (hidden or not), by its salted hash.
    pub fn find_by_number(&self, number: &str) -> Option<String> {
        self.profiles
            .iter()
            .find(|p| match (&p.number_salt, &p.number_hash) {
                (Some(salt), Some(hash)) => number_hash(number, salt).is_some_and(|h| crate::crypto::ct_eq(h.as_bytes(), hash.as_bytes())),
                _ => false,
            })
            .map(|p| p.id.clone())
    }
}

/// Registry paths stay inside the base directory.
fn is_safe_rel_dir(dir: &str) -> bool {
    dir.is_empty()
        || dir
            .strip_prefix(&format!("{PROFILES_DIR}/"))
            .is_some_and(|name| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Deletes a profile's local data. The base directory (legacy profile) keeps everything that
/// is not that account's data (the registry, the other profiles, the app's own files).
fn delete_profile_data(base: &Path, rel: &str, secrets: &Secrets) {
    if !is_safe_rel_dir(rel) {
        return;
    }
    // A key saved by "remember the password on this device" leaves the system's secret store.
    local_lock::forget_saved_key(&base.join(rel), secrets);
    if rel.is_empty() {
        for f in DATA_FILES {
            let _ = crate::platform::fs::remove_file(base.join(f));
        }
        for d in DATA_DIRS {
            let _ = crate::platform::fs::remove_dir_all(base.join(d));
        }
    } else if let Err(e) = crate::platform::fs::remove_dir_all(base.join(rel)) {
        log::warn!("could not delete profile {rel}: {e}");
    }
}

/// Overwrites a small file with random bytes (flushed to disk), then deletes it. On flash
/// storage the old blocks may survive the overwrite (wear levelling): what matters is that the
/// file is gone from the file system and the key it held from every place the app can reach.
fn shred_file(path: &Path) {
    use std::io::Write;
    if let Ok(len) = std::fs::metadata(path).map(|m| m.len().min(1 << 20) as usize) {
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(path) {
            let mut buf = Vec::with_capacity(len + 32);
            while buf.len() < len {
                buf.extend_from_slice(&rand::random::<[u8; 32]>());
            }
            buf.truncate(len);
            let _ = f.write_all(&buf).and_then(|_| f.sync_all());
        }
    }
    let _ = std::fs::remove_file(path);
}

/// Destroys a profile's local data for good: first its keys (the saved key in the system's
/// secret store, then the lock files, overwritten), after which nothing on this device can
/// decrypt its database or media; then the files themselves, on a background thread (a large
/// media folder takes a while; a directory left half-deleted by a crash holds no lock and is
/// removed at the next start, see [`remove_orphans`]).
fn shred_profile(base: &Path, rel: &str, secrets: &Secrets) -> Option<std::thread::JoinHandle<()>> {
    if !is_safe_rel_dir(rel) {
        return None;
    }
    let dir = base.join(rel);
    local_lock::forget_saved_key(&dir, secrets);
    for f in KEY_FILES {
        shred_file(&dir.join(f));
    }
    // Names the account's server: it goes too (the legacy profile's copy sits in the base
    // directory, outside the files deleted below).
    shred_file(&dir.join(crate::revocation::FILE));
    // Names the folder of its backups (engine/backup.rs).
    shred_file(&dir.join(backup::PURGE_FILE));
    let (base, rel, secrets) = (base.to_path_buf(), rel.to_string(), secrets.clone());
    std::thread::Builder::new().name("profiles-wipe".into()).spawn(move || delete_profile_data(&base, &rel, &secrets)).ok()
}

/// Removes directories under `profiles/` that hold no account (left by blank profiles that
/// were never set up, or whose data was wiped), except `keep` (the active one).
fn remove_orphans(base: &Path, registry: &Registry, keep: Option<&str>, secrets: &Secrets) {
    let Ok(entries) = crate::platform::fs::read_dir(base.join(PROFILES_DIR)) else { return };
    for e in entries.filter_map(|e| e.ok()) {
        let Some(name) = e.file_name().to_str().map(str::to_string) else { continue };
        let rel = format!("{PROFILES_DIR}/{name}");
        if Some(rel.as_str()) == keep || registry.profiles.iter().any(|p| p.dir == rel) || has_lock(&e.path()) {
            continue;
        }
        if crate::platform::fs::is_dir(e.path()) {
            delete_profile_data(base, &rel, secrets);
        }
    }
}

/// The registry file with its lock (never held across an await).
pub struct RegistryStore {
    base: PathBuf,
    reg: Mutex<Registry>,
}

impl RegistryStore {
    fn read<R>(&self, f: impl FnOnce(&Registry) -> R) -> R {
        f(&self.reg.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Applies `f` and saves when it reports a change.
    fn update(&self, f: impl FnOnce(&mut Registry) -> bool) {
        let mut reg = self.reg.lock().unwrap_or_else(|e| e.into_inner());
        if f(&mut reg) {
            if let Err(e) = reg.save(&self.base) {
                log::error!("cannot save the profile list: {e}");
            }
        }
    }
}

/// Forwards one core's events to the UI while it is the active one, and drops its profile from
/// the registry when its data is wiped.
struct ProfileEvents {
    sink: Arc<dyn EventSink>,
    live: Arc<AtomicBool>,
    store: Arc<RegistryStore>,
    id: String,
}

impl EventSink for ProfileEvents {
    fn emit(&self, event: &str, payload: Value) {
        if event == "logged_out" {
            // The core deleted the data (the directory itself goes with the next cleanup).
            self.store.update(|r| r.remove(&self.id));
        }
        if self.live.load(Ordering::SeqCst) {
            self.sink.emit(event, payload);
        }
    }
}

/// Waits for the check of the account's password (`real`) and of the emergency password
/// (`duress`), each a full Argon2id run (64 MiB). At the same time, or, with `one_at_a_time` (a
/// device short of memory, crate::device), one after the other so that only one of them is in
/// memory. Then both still always run, and always in this order, whatever the first one found:
/// how long the answer takes says nothing about which password it was.
async fn check_both<R, D>(real: impl std::future::Future<Output = R>, duress: impl std::future::Future<Output = D>, one_at_a_time: bool) -> (R, D) {
    if one_at_a_time {
        let duress = duress.await;
        (real.await, duress)
    } else {
        tokio::join!(real, duress)
    }
}

#[derive(Clone)]
struct Active {
    core: Core,
    id: String,
    /// Relative to the base directory.
    rel: String,
    live: Arc<AtomicBool>,
}

pub struct Profiles {
    base: PathBuf,
    default_server_url: String,
    platform: String,
    sink: Arc<dyn EventSink>,
    /// The operating system's secret store, if the host has one (crate::secrets).
    secrets: Secrets,
    store: Arc<RegistryStore>,
    active: RwLock<Active>,
    /// Serializes profile switches.
    switching: tokio::sync::Mutex<()>,
    /// Database keys of the profiles opened with their password since the app started, by
    /// profile id: switching back to one of them needs no password (quick switch). Only in
    /// memory, wiped when the app quits; a profile that leaves the registry loses its key.
    keys: Mutex<HashMap<String, zeroize::Zeroizing<[u8; 32]>>>,
    /// [`Profiles::auto_open_at_start`] ran (once per run of the app: "Switch account" must
    /// land on the start screen, not reopen the same profile).
    auto_tried: AtomicBool,
    /// Background deletions of destroyed profiles ([`shred_profile`]), joined by the tests.
    cleanup: Mutex<Vec<std::thread::JoinHandle<()>>>,
}

/// Error strings in the `"<code>: <message>"` form the UIs parse (backend.ts / backend.dart).
fn err(code: &str, message: &str) -> String {
    format!("{code}: {message}")
}

impl Profiles {
    /// Loads the registry and starts a blank profile (the start screen).
    /// Without a secret store: "remember the password on this device" cannot be turned on.
    pub fn start(base: PathBuf, default_server_url: String, platform: String, sink: Arc<dyn EventSink>) -> crate::Result<Self> {
        Self::start_with_secrets(base, default_server_url, platform, sink, None)
    }

    /// [`Profiles::start`] with the operating system's secret store (crate::secrets), where
    /// "remember the password on this device" keeps a profile's key (engine/local_lock.rs).
    pub fn start_with_secrets(base: PathBuf, default_server_url: String, platform: String, sink: Arc<dyn EventSink>, secrets: Secrets) -> crate::Result<Self> {
        crate::platform::fs::create_dir_all(&base)?;
        // Before any core can connect.
        crate::proxy::start(&base);
        let mut reg = Registry::load(&base);
        let guard_filled = reg.guard.ensure();
        if reg.reconcile(&base) | guard_filled {
            if let Err(e) = reg.save(&base) {
                log::error!("cannot save the profile list: {e}");
            }
        }
        remove_orphans(&base, &reg, None, &secrets);
        let store = Arc::new(RegistryStore { base: base.clone(), reg: Mutex::new(reg) });
        let rel = format!("{PROFILES_DIR}/{}", new_id());
        let active = start_core(&base, &store, &sink, &secrets, &default_server_url, &platform, new_id(), rel)?;
        active.live.store(true, Ordering::SeqCst);
        Ok(Self {
            base,
            default_server_url,
            platform,
            sink,
            secrets,
            store,
            active: RwLock::new(active),
            switching: Default::default(),
            keys: Default::default(),
            auto_tried: AtomicBool::new(false),
            cleanup: Default::default(),
        })
    }

    fn current(&self) -> Active {
        self.active.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The active profile's core.
    pub fn core(&self) -> Core {
        self.current().core
    }

    /// The active profile's data directory (served by the media protocol).
    pub fn data_dir(&self) -> PathBuf {
        self.base.join(self.current().rel)
    }

    pub fn list(&self) -> Vec<ProfileCard> {
        let active = self.current().id;
        let keys = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        let (mut list, dirs) = self.store.read(|r| (r.visible(), r.profiles.iter().map(|p| (p.id.clone(), p.dir.clone())).collect::<HashMap<_, _>>()));
        for card in &mut list {
            card.active = card.id == active;
            card.unlocked = card.active || keys.contains_key(&card.id);
            card.auto_unlock = dirs.get(&card.id).is_some_and(|dir| local_lock::has_auto_unlock(&self.base.join(dir)));
        }
        list
    }

    /// Remembers the open database key of `active` for quick switching (when its data is
    /// locked with the password on disk and it is in the registry).
    async fn remember_key(&self, active: &Active) {
        if self.store.read(|r| r.get(&active.id).is_none()) {
            return;
        }
        if let Ok(Some(key)) = active.core.run(|i| async move { Ok(i.open_data_key()) }).await {
            self.keys.lock().unwrap_or_else(|e| e.into_inner()).insert(active.id.clone(), zeroize::Zeroizing::new(key));
        }
    }

    /// Quick switch to a profile opened with its password earlier in this run of the app, without
    /// asking for it again. "password_required" when it was not (or its key no longer works).
    pub async fn switch_to(&self, id: &str) -> Result<(), String> {
        let _guard = self.switching.lock().await;
        let Some(entry) = self.store.read(|r| r.get(id).cloned()) else {
            self.keys.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
            return Err(err("not_found", "no such profile on this device"));
        };
        if self.current().rel == entry.dir {
            return Ok(());
        }
        let Some(key) = self.keys.lock().unwrap_or_else(|e| e.into_inner()).get(id).map(|k| **k) else {
            return Err(err("password_required", "open this account with its password first"));
        };
        let (base, store, sink, secrets) = (self.base.clone(), self.store.clone(), self.sink.clone(), self.secrets.clone());
        let (server, platform, entry_id, entry_dir) = (self.default_server_url.clone(), self.platform.clone(), entry.id.clone(), entry.dir.clone());
        let next = blocking(move || start_core(&base, &store, &sink, &secrets, &server, &platform, entry_id, entry_dir)).await?.map_err(|e| e.to_string())?;
        if let Err(e) = next.core.run(move |i| async move { i.unlock_with_key(key).await }).await {
            next.core.shutdown().await;
            self.keys.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
            return Err(err("password_required", &e.to_string()));
        }
        self.swap(next.clone()).await;
        self.refresh(&next, true).await;
        Ok(())
    }

    /// Runs a core command on the active profile, then updates its registry entry if needed.
    pub async fn dispatch(&self, name: &str, req: Value) -> Result<Value, String> {
        let active = self.current();
        let out = crate::rpc::dispatch(&active.core, name, req).await.map_err(|e| e.to_string())?;
        if REFRESH_AFTER.contains(&name) {
            self.refresh(&active, false).await;
        }
        Ok(out)
    }

    /// Runs a profile command (`profiles_list`, `profile_open`, ...) or else a core command on
    /// the active profile: the single entry point of a generic bridge (mobile).
    pub async fn invoke(&self, name: &str, req: Value) -> Result<Value, String> {
        fn parse<T: serde::de::DeserializeOwned>(req: Value) -> Result<T, String> {
            serde_json::from_value(req).map_err(|e| err("invalid_input", &e.to_string()))
        }
        let done = || Ok(Value::Null);
        match name {
            "profiles_list" => serde_json::to_value(self.list()).map_err(|e| err("internal", &e.to_string())),
            "profile_open" => {
                let r: OpenReq = parse(req)?;
                self.open(&r.id, &r.password, r.remember).await.and_then(|_| done())
            }
            "profile_open_auto" => {
                let r: IdReq = parse(req)?;
                self.open_auto(&r.id).await.and_then(|_| done())
            }
            "profiles_auto_open" => Ok(serde_json::json!({ "opened": self.auto_open_at_start().await })),
            "profile_open_by_number" => {
                let r: OpenByNumberReq = parse(req)?;
                self.open_by_number(&r.number, &r.password, r.remember).await.and_then(|_| done())
            }
            "profile_close" => self.close().await.and_then(|_| done()),
            "profile_forget" => {
                let r: IdReq = parse(req)?;
                self.forget(&r.id).await.and_then(|_| done())
            }
            "profile_current" => serde_json::to_value(self.current_settings()).map_err(|e| err("internal", &e.to_string())),
            "profile_set_visible" => {
                let r: VisibleReq = parse(req)?;
                self.set_visible(r.visible).await.and_then(|_| done())
            }
            "profile_switch" => {
                let r: IdReq = parse(req)?;
                self.switch_to(&r.id).await.and_then(|_| done())
            }
            "profiles_check_revoked" => Ok(serde_json::json!({ "wiped": self.check_revoked().await })),
            "app_lock_unlock" => {
                let r: PasswordReq = parse(req)?;
                serde_json::to_value(self.app_unlock(&r.password).await?).map_err(|e| err("internal", &e.to_string()))
            }
            "app_lock_biometric_ok" => {
                self.app_unlock_biometric();
                done()
            }
            "guard_get" => serde_json::to_value(self.guard_settings()).map_err(|e| err("internal", &e.to_string())),
            "guard_set_duress" => {
                let r: SetDuressReq = parse(req)?;
                self.set_duress(&r.password, &r.duress).await.and_then(|_| done())
            }
            "guard_clear_duress" => {
                let r: PasswordReq = parse(req)?;
                self.clear_duress(&r.password).await.and_then(|_| done())
            }
            "guard_set_duress_all" => {
                let r: SetDuressAllReq = parse(req)?;
                serde_json::to_value(self.set_duress_all(&r.password, r.all).await?).map_err(|e| err("internal", &e.to_string()))
            }
            "guard_set_attempts" => {
                let r: SetAttemptsReq = parse(req)?;
                serde_json::to_value(self.set_attempts(&r.password, r.max_attempts, r.wipe).await?).map_err(|e| err("internal", &e.to_string()))
            }
            "proxy_get" => serde_json::to_value(self.proxy_settings()).map_err(|e| err("internal", &e.to_string())),
            "proxy_set" => {
                let r: ProxyReq = parse(req)?;
                serde_json::to_value(self.set_proxy(r)?).map_err(|e| err("internal", &e.to_string()))
            }
            "proxy_test" => {
                let r: ProxyTestReq = parse(req)?;
                self.test_proxy(r).await.and_then(|_| done())
            }
            // Stateless: runs off the core thread (it takes ~1 s per minute of audio).
            "voice_mask" => {
                let r: VoiceMaskReq = parse(req)?;
                let out = voice_mask_base64(r.data_base64).await?;
                Ok(serde_json::json!({ "data_base64": out }))
            }
            _ => self.dispatch(name, req).await,
        }
    }

    /// The proxy of this device (crate::proxy): the same for every profile, and for the start
    /// screen.
    pub fn proxy_settings(&self) -> ProxySettings {
        crate::proxy::settings(&self.base)
    }

    /// Saves the proxy setting; every connection is made again the new way.
    pub fn set_proxy(&self, req: ProxyReq) -> Result<ProxySettings, String> {
        crate::proxy::set(&self.base, req).map_err(|e| e.to_string())
    }

    /// Whether the server answers through the proxy in `req`, which need not be saved.
    pub async fn test_proxy(&self, req: ProxyTestReq) -> Result<(), String> {
        let server = match req.server_url.filter(|u| !u.trim().is_empty()) {
            Some(u) => u,
            None => {
                let account = self.core().run(|i| async move { Ok(i.app_state().account.map(|a| a.server_url)) }).await.ok().flatten();
                account.unwrap_or_else(|| self.default_server_url.clone())
            }
        };
        crate::proxy::test(&self.base, req.proxy, &server).await.map_err(|e| e.to_string())
    }

    /// Creates or updates the registry entry of `active` once its account is set up and its
    /// data locked with the password. `opened`: the user just opened it (last use time).
    async fn refresh(&self, active: &Active, opened: bool) {
        let info = active
            .core
            .run(|i| async move {
                let state = i.app_state();
                let name = i.get_profile().ok().map(|p| p.name.trim().to_string()).filter(|n| !n.is_empty());
                Ok((state, name))
            })
            .await;
        let Ok((state, name)) = info else { return };
        let Some(account) = state.account.filter(|_| state.status == "ready" && state.local_protected) else { return };
        let digits: String = account.number.chars().filter(|c| c.is_ascii_digit()).collect();
        let last4 = digits[digits.len().saturating_sub(4)..].to_string();
        // The number hash is computed once (an account's number never changes).
        let needs_hash = self.store.read(|r| r.get(&active.id).is_none_or(|e| e.number_hash.is_none()));
        let hash = if needs_hash {
            let salt = hex::encode(rand::random::<[u8; 16]>());
            let number = digits.clone();
            blocking(move || number_hash(&number, &salt).map(|h| (salt, h))).await.ok().flatten()
        } else {
            None
        };
        let host = server_host(&account.server_url);
        self.store.update(|r| {
            if r.get(&active.id).is_none() {
                r.profiles.push(ProfileEntry { id: active.id.clone(), dir: active.rel.clone(), last_used: now_ms(), ..Default::default() });
            }
            let Some(e) = r.get_mut(&active.id) else { return false };
            let before = e.clone();
            if let Some((salt, h)) = hash {
                e.number_salt = Some(salt);
                e.number_hash = Some(h);
            }
            e.label = name;
            e.last4 = Some(last4);
            e.server_host = host;
            if opened {
                e.last_used = now_ms();
            }
            e.scrub_if_hidden();
            *e != before
        });
        // Opened (or just set up) with its password: switching back to it needs none.
        self.remember_key(active).await;
    }

    /// Opens a profile with its password and makes it the active one. On a wrong password
    /// nothing changes. `remember`: also turn on "remember the password on this device" for it
    /// (the password just entered is the proof; engine/local_lock.rs). The password is also
    /// checked against the guard (crate::guard): the emergency password destroys the hidden
    /// profiles and opens this one if it can be opened without its password (see
    /// [`Profiles::password_attempt`]); wrong passwords count towards the wipe.
    pub async fn open(&self, id: &str, password: &str, remember: bool) -> Result<(), String> {
        let _guard = self.switching.lock().await;
        let Some(entry) = self.store.read(|r| r.get(id).cloned()) else {
            return Err(err("not_found", "no such profile on this device"));
        };
        self.password_attempt(Some(&entry), password, remember).await
    }

    /// Checks `password` for `entry`: unlocks it (a new core, or the active one checked again)
    /// and returns the core to swap in (None: `entry` is the active profile). Wrong password:
    /// "invalid_password", with nothing changed.
    async fn try_unlock(&self, entry: &ProfileEntry, password: &str, remember: bool) -> Result<Option<Active>, String> {
        let current = self.current();
        if current.rel == entry.dir {
            // Already active: the password must still be right.
            let pw = password.to_string();
            current
                .core
                .run(move |i| async move {
                    if i.locked.get() {
                        i.unlock(&pw).await
                    } else if i.verify_password(&pw).await? {
                        Ok(())
                    } else {
                        Err(CoreError::new(ErrorCode::InvalidPassword, "wrong password"))
                    }?;
                    if remember {
                        i.enable_auto_unlock().await?;
                    }
                    Ok(())
                })
                .await
                .map_err(|e| e.to_string())?;
            return Ok(None);
        }
        let (base, store, sink, secrets) = (self.base.clone(), self.store.clone(), self.sink.clone(), self.secrets.clone());
        let (server, platform, entry_id, entry_dir) = (self.default_server_url.clone(), self.platform.clone(), entry.id.clone(), entry.dir.clone());
        let next = blocking(move || start_core(&base, &store, &sink, &secrets, &server, &platform, entry_id, entry_dir)).await?.map_err(|e| e.to_string())?;
        let pw = password.to_string();
        let unlocked = next
            .core
            .run(move |i| async move {
                i.unlock(&pw).await?;
                if remember {
                    i.enable_auto_unlock().await?;
                }
                Ok(())
            })
            .await;
        if let Err(e) = unlocked {
            next.core.shutdown().await;
            return Err(e.to_string());
        }
        Ok(Some(next))
    }

    /// One password typed on the start screen (the switch lock is held). `entry`: the profile
    /// it should open (None: no profile matches, e.g. an unknown account number; the answer is
    /// then a wrong password). The attempt is counted before anything is checked; the account
    /// and the emergency password are both checked, always ([`check_both`]: the answer takes as
    /// long either way):
    /// - the account's password: opens it, the count goes back to 0;
    /// - else the emergency password: every hidden profile is destroyed (also `entry` if it is
    ///   hidden), then `entry` opens if this device can open it without its password (its key
    ///   is still in memory from earlier in this run, or "remember the password" is on), with
    ///   its disappearing and view-once messages deleted; otherwise the answer is the same as
    ///   for a wrong password;
    /// - else a wrong password, and when it is the last one allowed, the wipe.
    async fn password_attempt(&self, entry: Option<&ProfileEntry>, password: &str, remember: bool) -> Result<(), String> {
        let wrong = || err("invalid_password", "wrong account number or password");
        let one_at_a_time = crate::device::low_memory();
        let before = self.begin_attempt();
        let guard = self.store.read(|r| r.guard.clone());
        let pw = password.to_string();
        let duress = blocking(move || guard.is_duress(&pw));
        let real = async {
            match entry {
                Some(e) => self.try_unlock(e, password, remember).await,
                None => {
                    if one_at_a_time {
                        // The run a profile would have had: in parallel it is hidden behind the
                        // other one, one after the other a shorter wait would say that no
                        // (hidden) profile has this number.
                        let pw = zeroize::Zeroizing::new(password.to_string());
                        let _ = blocking(move || crate::crypto::derive_local_db_key(&pw, &crate::crypto::KdfParams::new_random()).is_ok()).await;
                    }
                    Err(wrong())
                }
            }
        };
        let (real, duress) = check_both(real, duress, one_at_a_time).await;
        let duress = duress.unwrap_or(false);
        match real {
            Ok(next) => {
                self.finish_attempt(true, duress);
                match next {
                    Some(next) => {
                        self.swap(next.clone()).await;
                        self.refresh(&next, true).await;
                    }
                    None => {
                        let current = self.current();
                        self.refresh(&current, true).await;
                    }
                }
                Ok(())
            }
            Err(e) if e.starts_with("invalid_password") => match self.finish_attempt(false, duress) {
                Outcome::Duress => {
                    let all = self.store.read(|r| r.guard.duress_all);
                    self.destroy_sensitive(WipeScope::Hidden, all, true).await;
                    if let Some(entry) = entry.filter(|e| !e.hidden) {
                        if self.open_saved(entry).await {
                            let _ = self.core().run(move |i| async move { i.purge_for_guard(all).map(|_| ()) }).await;
                            return Ok(());
                        }
                    }
                    Err(e)
                }
                Outcome::Wrong { wipe: Some(scope) } => {
                    self.destroy_sensitive(scope, false, false).await;
                    Err(e)
                }
                _ => Err(e),
            },
            Err(e) => {
                // Not a password answer (the data could not be read, ...): not counted.
                self.cancel_attempt(before);
                Err(e)
            }
        }
    }

    /// Opens `entry` without its password where this device can: its key is in memory from
    /// earlier in this run, or "remember the password on this device" is on. The switch lock
    /// is held. Returns whether it is now the active profile, unlocked.
    async fn open_saved(&self, entry: &ProfileEntry) -> bool {
        let current = self.current();
        if current.rel == entry.dir {
            return current.core.run(|i| async move { Ok(!i.locked.get()) }).await.unwrap_or(false);
        }
        let key = self.keys.lock().unwrap_or_else(|e| e.into_inner()).get(&entry.id).map(|k| **k);
        if key.is_none() && !local_lock::has_auto_unlock(&self.base.join(&entry.dir)) {
            return false;
        }
        let (base, store, sink, secrets) = (self.base.clone(), self.store.clone(), self.sink.clone(), self.secrets.clone());
        let (server, platform, entry_id, entry_dir) = (self.default_server_url.clone(), self.platform.clone(), entry.id.clone(), entry.dir.clone());
        let Ok(Ok(next)) = blocking(move || start_core(&base, &store, &sink, &secrets, &server, &platform, entry_id, entry_dir)).await else {
            return false;
        };
        let opened = match key {
            Some(key) => next.core.run(move |i| async move { i.unlock_with_key(key).await }).await.is_ok(),
            None => matches!(next.core.run(|i| async move { i.try_auto_unlock().await }).await, Ok(true)),
        };
        if !opened {
            next.core.shutdown().await;
            return false;
        }
        self.swap(next.clone()).await;
        self.refresh(&next, true).await;
        true
    }

    /// Counts an attempt in the guard and saves it before the password is checked. Returns the
    /// count before (for [`Profiles::cancel_attempt`]).
    fn begin_attempt(&self) -> u32 {
        let mut before = 0;
        self.store.update(|r| {
            before = r.guard.begin_attempt();
            true
        });
        before
    }

    fn finish_attempt(&self, right: bool, duress: bool) -> Outcome {
        let mut out = Outcome::Right;
        self.store.update(|r| {
            let was = r.guard.failed;
            out = r.guard.finish_attempt(right, duress);
            r.guard.failed != was
        });
        out
    }

    fn cancel_attempt(&self, before: u32) {
        self.store.update(|r| {
            r.guard.cancel_attempt(before);
            true
        });
    }

    /// Destroys the profiles of `scope` (crate::guard) with [`shred_profile`]: keys first,
    /// then the registry entry, then the files. The active profile, if it is one of them, is
    /// closed first (back to a blank profile, the start screen); otherwise its disappearing
    /// and view-once messages are deleted (`all_history`: all of its conversations). The switch
    /// lock is held. Returns whether the active profile was closed.
    ///
    /// Local backups (engine/backup.rs) go too, for the accounts whose user chose so: those
    /// of every destroyed profile, and with the emergency password (`duress`) those of every
    /// profile on the device, open or not. They are found without any account's key, through
    /// the record each such account keeps in its directory; what the core cannot reach
    /// (Android: the folder picked through the system) is left to the app, told by an event.
    async fn destroy_sensitive(&self, scope: WipeScope, all_history: bool, duress: bool) -> bool {
        let active = self.current();
        let targets = self.store.read(|r| r.wipe_targets(scope));
        let mut with_backups: Vec<String> = targets.iter().map(|(_, dir)| dir.clone()).collect();
        if duress {
            with_backups.extend(self.store.read(|r| r.profiles.iter().map(|p| p.dir.clone()).collect::<Vec<_>>()));
        }
        with_backups.sort();
        with_backups.dedup();
        let closed = targets.iter().any(|(_, dir)| *dir == active.rel);
        if closed {
            let (base, store, sink, secrets) = (self.base.clone(), self.store.clone(), self.sink.clone(), self.secrets.clone());
            let (server, platform) = (self.default_server_url.clone(), self.platform.clone());
            match blocking(move || start_core(&base, &store, &sink, &secrets, &server, &platform, new_id(), format!("{PROFILES_DIR}/{}", new_id()))).await {
                Ok(Ok(next)) => self.swap(next).await,
                _ => {
                    // No blank profile could start: the active one is wiped in place instead.
                    // (Its backups first: the wipe takes the record that names them.)
                    let _ = active
                        .core
                        .run(|i| async move {
                            let _ = i.purge_for_guard(false);
                            i.wipe_local("local_reset")
                        })
                        .await;
                }
            }
        } else {
            let _ = active.core.run(move |i| async move { i.purge_for_guard(all_history).map(|_| ()) }).await;
        }
        // After the active profile was closed or told: a backup it was writing has stopped.
        // Before the profiles are shredded: the record goes with them.
        // (The active profile that stays open did its own, above.)
        for rel in with_backups.iter().filter(|rel| is_safe_rel_dir(rel) && (closed || **rel != active.rel)) {
            if let Some(left) = backup::purge_recorded(&self.base.join(rel)) {
                self.sink.emit(backup::PURGE_EVENT, serde_json::json!(left));
            }
        }
        for (id, rel) in &targets {
            // Keys first: if the app dies after this, the profile is already unreadable and
            // the next start drops it (no lock file); never the other way round, which would
            // bring a hidden profile back as a listed one.
            let handle = shred_profile(&self.base, rel, &self.secrets);
            self.keys.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
            self.store.update(|r| r.remove(id));
            if let Some(h) = handle {
                self.cleanup.lock().unwrap_or_else(|e| e.into_inner()).push(h);
            }
        }
        if !targets.is_empty() {
            log::info!("guard: {} profile(s) destroyed", targets.len());
        }
        closed
    }

    /// The app lock of the active profile (it is open; the lock screen covers it): checks the
    /// account password and the emergency password, always both, like
    /// [`Profiles::password_attempt`]. The emergency password unlocks too, after destroying the
    /// hidden profiles (if the active one is hidden it goes as well: `closed`, the app is back
    /// on the start screen) and the disappearing and view-once messages of the active one.
    pub async fn app_unlock(&self, password: &str) -> Result<AppUnlock, String> {
        let _guard = self.switching.lock().await;
        let active = self.current();
        let before = self.begin_attempt();
        let guard = self.store.read(|r| r.guard.clone());
        let (pw, pw2) = (password.to_string(), password.to_string());
        let real = active.core.run(move |i| async move { i.verify_password(&pw2).await });
        let (real, duress) = check_both(real, blocking(move || guard.is_duress(&pw)), crate::device::low_memory()).await;
        let duress = duress.unwrap_or(false);
        let right = match real {
            Ok(right) => right,
            Err(e) if e.code == ErrorCode::InvalidPassword => false,
            Err(e) => {
                self.cancel_attempt(before);
                return Err(e.to_string());
            }
        };
        Ok(match self.finish_attempt(right, duress) {
            Outcome::Right => AppUnlock { unlocked: true, closed: false },
            Outcome::Duress => {
                let all = self.store.read(|r| r.guard.duress_all);
                AppUnlock { unlocked: true, closed: self.destroy_sensitive(WipeScope::Hidden, all, true).await }
            }
            Outcome::Wrong { wipe: Some(scope) } => AppUnlock { unlocked: false, closed: self.destroy_sensitive(scope, false, false).await },
            Outcome::Wrong { wipe: None } => AppUnlock { unlocked: false, closed: false },
        })
    }

    /// The app lock was opened with the system's biometrics (the user is there): the count of
    /// wrong passwords starts again.
    pub fn app_unlock_biometric(&self) {
        self.store.update(|r| {
            let was = r.guard.failed;
            r.guard.failed = 0;
            was != 0
        });
    }

    /// What the settings show of the guard. Never whether an emergency password is set: the
    /// settings of an open account must not tell whoever holds it.
    pub fn guard_settings(&self) -> GuardSettings {
        self.store.read(|r| GuardSettings {
            max_attempts: r.guard.max_attempts,
            wipe: r.guard.wipe,
            options: crate::guard::ATTEMPT_CHOICES.to_vec(),
            duress_all: r.guard.duress_all,
        })
    }

    /// Changing the guard needs the active account's password.
    async fn require_password(&self, password: &str) -> Result<(), String> {
        let pw = password.to_string();
        match self.core().run(move |i| async move { i.verify_password(&pw).await }).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(err("invalid_password", "wrong password")),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Sets (or replaces) the emergency password. It must differ from the account's password.
    pub async fn set_duress(&self, password: &str, duress: &str) -> Result<(), String> {
        if duress.chars().count() < 4 {
            return Err(err("invalid_input", "the emergency password needs at least 4 characters"));
        }
        if duress == password {
            return Err(err("invalid_input", "the emergency password must differ from the account password"));
        }
        self.require_password(password).await?;
        let d = duress.to_string();
        if matches!(self.core().run(move |i| async move { i.verify_password(&d).await }).await, Ok(true)) {
            return Err(err("invalid_input", "the emergency password must differ from the account password"));
        }
        let d = duress.to_string();
        let slot = blocking(move || Guard::duress_slot(&d)).await?.map_err(|e| e.to_string())?;
        let _guard = self.switching.lock().await;
        self.store.update(|r| {
            r.guard.set_duress(slot);
            true
        });
        Ok(())
    }

    /// Removes the emergency password (the slot gets new random filler).
    pub async fn clear_duress(&self, password: &str) -> Result<(), String> {
        self.require_password(password).await?;
        let _guard = self.switching.lock().await;
        self.store.update(|r| {
            r.guard.clear_duress();
            true
        });
        Ok(())
    }

    /// Whether the emergency password also deletes every conversation of the account that
    /// stays open (crate::guard, `duress_all`).
    pub async fn set_duress_all(&self, password: &str, all: bool) -> Result<GuardSettings, String> {
        self.require_password(password).await?;
        {
            let _guard = self.switching.lock().await;
            self.store.update(|r| {
                let was = r.guard.duress_all;
                r.guard.duress_all = all;
                was != all
            });
        }
        Ok(self.guard_settings())
    }

    /// "Wipe after N wrong passwords" (0 = off) and what it destroys.
    pub async fn set_attempts(&self, password: &str, max_attempts: u32, wipe: WipeScope) -> Result<GuardSettings, String> {
        if !crate::guard::ATTEMPT_CHOICES.contains(&max_attempts) {
            return Err(err("invalid_input", "unsupported number of attempts"));
        }
        self.require_password(password).await?;
        {
            let _guard = self.switching.lock().await;
            self.store.update(|r| r.guard.set_attempts(max_attempts, wipe));
        }
        Ok(self.guard_settings())
    }

    /// Waits for the background deletions of destroyed profiles (tests).
    pub fn wait_cleanup(&self) {
        let handles: Vec<_> = std::mem::take(&mut *self.cleanup.lock().unwrap_or_else(|e| e.into_inner()));
        for h in handles {
            let _ = h.join();
        }
    }

    /// Opens a profile whose "remember the password on this device" is on, without a password.
    /// "password_required" when it is off (or its saved key no longer opens the data; the
    /// option is then off); nothing changes in that case.
    pub async fn open_auto(&self, id: &str) -> Result<(), String> {
        let _guard = self.switching.lock().await;
        let Some(entry) = self.store.read(|r| r.get(id).cloned()) else {
            return Err(err("not_found", "no such profile on this device"));
        };
        if self.current().rel == entry.dir {
            return Ok(());
        }
        if !local_lock::has_auto_unlock(&self.base.join(&entry.dir)) {
            return Err(err("password_required", "this account asks for its password"));
        }
        let (base, store, sink, secrets) = (self.base.clone(), self.store.clone(), self.sink.clone(), self.secrets.clone());
        let (server, platform, entry_id, entry_dir) = (self.default_server_url.clone(), self.platform.clone(), entry.id.clone(), entry.dir.clone());
        let next = blocking(move || start_core(&base, &store, &sink, &secrets, &server, &platform, entry_id, entry_dir)).await?.map_err(|e| e.to_string())?;
        match next.core.run(|i| async move { i.try_auto_unlock().await }).await {
            Ok(true) => {}
            Ok(false) => {
                next.core.shutdown().await;
                return Err(err("password_required", "this account asks for its password"));
            }
            Err(e) => {
                next.core.shutdown().await;
                return Err(e.to_string());
            }
        }
        self.swap(next.clone()).await;
        self.refresh(&next, true).await;
        Ok(())
    }

    /// App start: opens the most recently used listed profile whose "remember the password on
    /// this device" is on, if any. Runs once per run of the app (later calls do nothing), so
    /// "Switch account" still lands on the start screen. Returns whether a profile was opened.
    pub async fn auto_open_at_start(&self) -> bool {
        if self.auto_tried.swap(true, Ordering::SeqCst) {
            return false;
        }
        let mut candidates: Vec<(i64, String, String)> =
            self.store.read(|r| r.profiles.iter().filter(|p| !p.hidden).map(|p| (p.last_used, p.id.clone(), p.dir.clone())).collect());
        candidates.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, id, dir) in candidates {
            if !local_lock::has_auto_unlock(&self.base.join(&dir)) {
                continue;
            }
            match self.open_auto(&id).await {
                Ok(()) => return true,
                Err(e) => log::warn!("profile {id}: could not open it without the password: {e}"),
            }
        }
        false
    }

    /// Opens the profile of a full account number (also hidden ones). A number with no profile
    /// here gets the same answer as a wrong password.
    /// A wrong password gets the same answer as an unknown number, and both count as wrong
    /// attempts (crate::guard).
    pub async fn open_by_number(&self, number: &str, password: &str, remember: bool) -> Result<(), String> {
        let wrong = || err("invalid_password", "wrong account number or password");
        let snapshot = self.store.read(Registry::clone);
        let found = match crate::util::normalize_number(number) {
            Some(number) => blocking(move || snapshot.find_by_number(&number)).await.ok().flatten(),
            None => None,
        };
        let _guard = self.switching.lock().await;
        let entry = found.and_then(|id| self.store.read(|r| r.get(&id).cloned()));
        self.password_attempt(entry.as_ref(), password, remember)
            .await
            .map_err(|e| if e.starts_with("invalid_password") { wrong() } else { e })
    }

    /// Back to the start screen on a new blank profile. The profile that was active stays on
    /// this device, locked (its core is shut down); nothing is logged out.
    pub async fn close(&self) -> Result<(), String> {
        let _guard = self.switching.lock().await;
        let current = self.current();
        let state = current.core.run(|i| async move { Ok(i.app_state()) }).await.map_err(|e| e.to_string())?;
        if state.account.is_some() && !state.local_protected {
            // Its data lives only in memory until locked: switching would lose it.
            return Err(err("invalid_input", "the local data of this account is not protected with the password yet"));
        }
        let (base, store, sink, secrets) = (self.base.clone(), self.store.clone(), self.sink.clone(), self.secrets.clone());
        let (server, platform) = (self.default_server_url.clone(), self.platform.clone());
        let next = blocking(move || start_core(&base, &store, &sink, &secrets, &server, &platform, new_id(), format!("{PROFILES_DIR}/{}", new_id())))
            .await?
            .map_err(|e| e.to_string())?;
        self.swap(next).await;
        Ok(())
    }

    /// Makes `next` the active profile and stops the previous one.
    async fn swap(&self, next: Active) {
        next.live.store(true, Ordering::SeqCst);
        let old = std::mem::replace(&mut *self.active.write().unwrap_or_else(|e| e.into_inner()), next.clone());
        old.live.store(false, Ordering::SeqCst);
        teardown(&old.core).await;
        // A blank profile that was never set up (or was wiped) leaves no directory behind.
        let reg = self.store.read(Registry::clone);
        remove_orphans(&self.base, &reg, Some(&next.rel), &self.secrets);
    }

    /// Deletes the local data of a profile that is not active (forgotten password).
    pub async fn forget(&self, id: &str) -> Result<(), String> {
        let _guard = self.switching.lock().await;
        let Some(entry) = self.store.read(|r| r.get(id).cloned()) else {
            return Err(err("not_found", "no such profile on this device"));
        };
        if entry.dir == self.current().rel {
            return Err(err("invalid_input", "the active profile is removed by logging out"));
        }
        delete_profile_data(&self.base, &entry.dir, &self.secrets);
        self.store.update(|r| r.remove(id));
        self.keys.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        Ok(())
    }

    /// Asks the server, for every account saved on this device (locked or not), whether this
    /// device was removed from it, and deletes the data of those that were, without needing
    /// their password (crate::revocation). Returns the ids of the wiped profiles.
    pub async fn check_revoked(&self) -> Vec<String> {
        let current = self.current();
        let mut dirs: Vec<(String, String)> = self.store.read(|r| r.profiles.iter().map(|e| (e.id.clone(), e.dir.clone())).collect());
        if !dirs.iter().any(|(_, d)| *d == current.rel) {
            dirs.push((current.id.clone(), current.rel.clone()));
        }
        // The network part runs without holding the switch lock (opening a profile stays quick).
        let base = self.base.clone();
        let ask = async move {
            let mut out = Vec::new();
            for (id, rel) in dirs {
                if is_safe_rel_dir(&rel) && crate::revocation::was_removed(&base.join(&rel)).await {
                    out.push((id, rel));
                }
            }
            out
        };
        #[cfg(not(target_arch = "wasm32"))]
        let removed = blocking(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
            Some(rt.block_on(ask))
        })
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
        #[cfg(target_arch = "wasm32")]
        let removed = ask.await;
        let mut wiped = Vec::new();
        if removed.is_empty() {
            return wiped;
        }
        let _guard = self.switching.lock().await;
        for (id, rel) in removed {
            let active = self.current();
            if rel == active.rel {
                // The running core wipes itself (its UI gets "logged_out", reason device_removed).
                let _ = active.core.run(|i| async move { i.wipe_local("device_removed") }).await;
            } else {
                delete_profile_data(&self.base, &rel, &self.secrets);
                self.store.update(|r| r.remove(&id));
            }
            self.keys.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            log::info!("profile {id}: this device was removed from the account, local data deleted");
            wiped.push(id);
        }
        wiped
    }

    /// Settings of the active profile: whether it is in the registry and listed.
    pub fn current_settings(&self) -> CurrentProfile {
        let id = self.current().id;
        self.store.read(|r| match r.get(&id) {
            Some(e) => CurrentProfile { registered: true, visible: !e.hidden },
            None => CurrentProfile { registered: false, visible: true },
        })
    }

    /// "Show this account on the start screen".
    pub async fn set_visible(&self, visible: bool) -> Result<(), String> {
        let active = self.current();
        if self.store.read(|r| r.get(&active.id).is_none()) {
            return Err(err("invalid_input", "this account is not saved on this device yet"));
        }
        self.store.update(|r| {
            let Some(e) = r.get_mut(&active.id) else { return false };
            e.hidden = !visible;
            e.scrub_if_hidden();
            true
        });
        if visible {
            // Put the label, last digits and host back.
            self.refresh(&active, false).await;
        }
        Ok(())
    }

    /// App exit: temporary-mode files of the active profile do not outlive the session.
    pub async fn exit(&self) {
        let core = self.core();
        let _ = core
            .run(|i| async move {
                if i.temporary_mode() {
                    i.wipe_temp_media();
                }
                Ok(())
            })
            .await;
    }
}

/// Starts a core on a profile directory (not yet forwarding its events to the UI).
fn start_core(
    base: &Path,
    store: &Arc<RegistryStore>,
    sink: &Arc<dyn EventSink>,
    secrets: &Secrets,
    default_server_url: &str,
    platform: &str,
    id: String,
    rel: String,
) -> crate::Result<Active> {
    let live = Arc::new(AtomicBool::new(false));
    let events = Arc::new(ProfileEvents { sink: sink.clone(), live: live.clone(), store: store.clone(), id: id.clone() });
    // No key is kept by the OS (keystore or file) unless the user turns on "remember the
    // password on this device": the local data is written to disk only once locked with the
    // account password, so this per-run key never opens anything stored (see
    // engine/local_lock.rs).
    let db_key: [u8; 32] = rand::random();
    let core = Core::start_with_secrets(
        CoreConfig {
            data_dir: base.join(&rel),
            db_key,
            default_server_url: default_server_url.to_string(),
            platform: platform.to_string(),
            events,
        },
        secrets.clone(),
    )?;
    Ok(Active { core, id, rel, live })
}

/// Stops a core that is no longer active: temporary-mode files are wiped, then networking and
/// the database are shut down.
async fn teardown(core: &Core) {
    let _ = core
        .run(|i| async move {
            if i.temporary_mode() {
                i.wipe_temp_media();
            }
            Ok(())
        })
        .await;
    core.shutdown().await;
}

#[derive(Debug, Serialize)]
pub struct CurrentProfile {
    pub registered: bool,
    pub visible: bool,
}

#[derive(Deserialize)]
pub struct OpenReq {
    pub id: String,
    pub password: String,
    /// Also turn on "remember the password on this device" for this profile.
    #[serde(default)]
    pub remember: bool,
}

#[derive(Deserialize)]
pub struct OpenByNumberReq {
    pub number: String,
    pub password: String,
    #[serde(default)]
    pub remember: bool,
}

#[derive(Deserialize)]
pub struct PasswordReq {
    pub password: String,
}

#[derive(Deserialize)]
pub struct SetDuressReq {
    /// The active account's password (proof).
    pub password: String,
    pub duress: String,
}

#[derive(Deserialize)]
pub struct SetAttemptsReq {
    pub password: String,
    pub max_attempts: u32,
    #[serde(default)]
    pub wipe: WipeScope,
}

#[derive(Deserialize)]
pub struct SetDuressAllReq {
    pub password: String,
    pub all: bool,
}

/// Answer of [`Profiles::app_unlock`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppUnlock {
    /// The lock screen goes away.
    pub unlocked: bool,
    /// The active profile was destroyed: the app is on the start screen (a blank profile).
    pub closed: bool,
}

/// The guard as the settings show it (never whether an emergency password is set).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GuardSettings {
    pub max_attempts: u32,
    pub wipe: WipeScope,
    pub options: Vec<u32>,
    /// The emergency password also deletes every conversation of the account that stays open.
    pub duress_all: bool,
}

#[derive(Deserialize)]
pub struct IdReq {
    pub id: String,
}

#[derive(Deserialize)]
pub struct VisibleReq {
    pub visible: bool,
}

#[derive(Deserialize)]
pub struct VoiceMaskReq {
    pub data_base64: String,
}

/// Masks the voice in a base64 WAV recording on a worker thread (voice_mask.rs); returns the
/// masked WAV as base64.
pub async fn voice_mask_base64(data_base64: String) -> Result<String, String> {
    use base64::Engine as _;
    let (tx, rx) = tokio::sync::oneshot::channel();
    let work = move || {
        let b64 = base64::engine::general_purpose::STANDARD;
        let out = b64
            .decode(data_base64.trim())
            .map_err(|e| err("invalid_input", &e.to_string()))
            .and_then(|wav| crate::voice_mask::mask_wav(&wav).map_err(|e| err("invalid_input", &e)))
            .map(|masked| b64.encode(masked));
        let _ = tx.send(out);
    };
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(work);
    #[cfg(target_arch = "wasm32")]
    work();
    rx.await.map_err(|_| err("internal", "voice masking stopped"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoEvents;
    impl EventSink for NoEvents {
        fn emit(&self, _: &str, _: Value) {}
    }

    fn temp_base(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("chatapp-profiles-{name}-{}-{}", std::process::id(), new_id()));
        crate::platform::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A secret store in memory, as the store itself (to inspect) and as a host passes it.
    fn memory_secrets() -> (Arc<crate::secrets::MemorySecrets>, Secrets) {
        let secrets = Arc::new(crate::secrets::MemorySecrets::default());
        (secrets.clone(), Some(secrets as Arc<dyn crate::secrets::SecretStore>))
    }

    fn start_with(base: &Path, store: &Secrets) -> Profiles {
        Profiles::start_with_secrets(base.to_path_buf(), String::new(), "test".into(), Arc::new(NoEvents), store.clone()).unwrap()
    }

    /// Entries deleted in the background (crate::secrets::delete_in_background) are gone.
    async fn wait_empty(secrets: &crate::secrets::MemorySecrets) {
        for _ in 0..200 {
            if secrets.snapshot().is_empty() {
                return;
            }
            crate::platform::rt::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the saved key is still in the secret store");
    }

    fn entry(id: &str, dir: &str) -> ProfileEntry {
        ProfileEntry { id: id.into(), dir: dir.into(), ..Default::default() }
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    #[test]
    fn registry_is_written_atomically() {
        let base = temp_base("atomic");
        let mut reg = Registry::default();
        reg.profiles.push(ProfileEntry { label: Some("Ana".into()), last4: Some("1234".into()), last_used: 5, ..entry("a", "profiles/a") });
        reg.save(&base).unwrap();
        assert!(!base.join(format!("{REGISTRY_FILE}.tmp")).exists(), "temporary file renamed");
        let loaded = Registry::load(&base);
        assert_eq!(loaded.profiles, reg.profiles);
        assert_eq!(loaded.version, 1);
        // A leftover temporary file from a crash never replaces the registry.
        crate::platform::fs::write(base.join(format!("{REGISTRY_FILE}.tmp")), b"{garbage").unwrap();
        assert_eq!(Registry::load(&base).profiles, reg.profiles);
        reg.profiles.push(entry("b", "profiles/b"));
        reg.save(&base).unwrap();
        assert_eq!(Registry::load(&base).profiles.len(), 2);
        // Nothing secret is stored.
        let raw = crate::platform::fs::read_to_string(base.join(REGISTRY_FILE)).unwrap();
        assert!(!raw.contains("password") && !raw.contains("key"));
        // A corrupt file reads as empty instead of failing the app start.
        crate::platform::fs::write(base.join(REGISTRY_FILE), b"not json").unwrap();
        assert!(Registry::load(&base).profiles.is_empty());
        let _ = crate::platform::fs::remove_dir_all(&base);
    }

    #[test]
    fn hidden_profile_found_by_number_hash() {
        let number = "1234567812345678";
        let salt = hex::encode([7u8; 16]);
        let hash = number_hash(number, &salt).unwrap();
        let mut reg = Registry::default();
        let mut hidden = ProfileEntry {
            hidden: true,
            label: Some("Ana".into()),
            last4: Some("5678".into()),
            number_salt: Some(salt),
            number_hash: Some(hash.clone()),
            ..entry("h", "profiles/h")
        };
        hidden.scrub_if_hidden();
        assert_eq!((hidden.label.as_deref(), hidden.last4.as_deref()), (None, None));
        reg.profiles.push(hidden);
        reg.profiles.push(ProfileEntry { label: Some("Bob".into()), last_used: 3, ..entry("v", "profiles/v") });
        // Only the visible one is listed; the hidden one is found by its full number.
        assert_eq!(reg.visible().iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["v"]);
        assert_eq!(reg.find_by_number(number).as_deref(), Some("h"));
        assert_eq!(reg.find_by_number("1234567812345679"), None);
        // The registry holds the hash, never the number.
        let base = temp_base("hidden");
        reg.save(&base).unwrap();
        let raw = crate::platform::fs::read_to_string(base.join(REGISTRY_FILE)).unwrap();
        assert!(!raw.contains(number) && raw.contains(&hash));
        let _ = crate::platform::fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_base_dir_is_a_profile() {
        let base = temp_base("legacy");
        // An account of an older version: data directly in the base directory, next to files
        // of the app itself (mobile keeps its preferences there).
        crate::platform::fs::write(base.join("chat.db"), b"db").unwrap();
        crate::platform::fs::write(base.join("chat.db.lock"), b"{}").unwrap();
        crate::platform::fs::write(base.join("prefs.json"), b"{}").unwrap();
        crate::platform::fs::create_dir_all(base.join("media")).unwrap();
        // A profile directory whose registry entry was lost, and an empty one (never set up).
        crate::platform::fs::create_dir_all(base.join("profiles/p1")).unwrap();
        crate::platform::fs::write(base.join("profiles/p1/chat.db.lock"), b"{}").unwrap();
        crate::platform::fs::create_dir_all(base.join("profiles/empty/media")).unwrap();
        let mut reg = Registry::default();
        reg.profiles.push(entry("gone", "profiles/gone"));
        reg.profiles.push(entry("evil", "../outside"));
        assert!(reg.reconcile(&base));
        let dirs: Vec<(&str, &str)> = reg.profiles.iter().map(|p| (p.id.as_str(), p.dir.as_str())).collect();
        assert_eq!(dirs, [(LEGACY_ID, ""), ("p1", "profiles/p1")]);
        assert!(!reg.reconcile(&base), "stable");
        remove_orphans(&base, &reg, None, &None);
        assert!(!base.join("profiles/empty").exists());
        assert!(base.join("profiles/p1").exists());
        // The legacy data was not moved or touched.
        assert!(base.join("chat.db").exists() && base.join("media").exists());
        // Forgetting the legacy profile deletes only its own files from the base directory.
        reg.save(&base).unwrap();
        delete_profile_data(&base, "", &None);
        assert!(!base.join("chat.db").exists() && !base.join("chat.db.lock").exists() && !base.join("media").exists());
        assert!(base.join(REGISTRY_FILE).exists() && base.join("profiles/p1/chat.db.lock").exists() && base.join("prefs.json").exists());
        assert!(reg.reconcile(&base));
        assert_eq!(reg.profiles.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["p1"]);
        let _ = crate::platform::fs::remove_dir_all(&base);
    }

    /// Opening a profile swaps the core: wrong password leaves the start screen as it was, the
    /// right one unlocks the profile's data; closing goes back to a blank profile.
    #[test]
    fn open_and_close_profiles() {
        let base = temp_base("switch");
        let profiles = Profiles::start(base.clone(), String::new(), "test".into(), Arc::new(NoEvents)).unwrap();
        block_on(async {
            // Make the blank profile hold some locked data, as an account set up there would.
            let first = profiles.current();
            first.core.run(|i| async move { i.db.borrow().kv_set_json("marker", &42) }).await.unwrap();
            first.core.run(|i| async move { i.lock_with_password("pass word 1").await }).await.unwrap();
            profiles.store.update(|r| {
                r.profiles.push(ProfileEntry { label: Some("Ana".into()), ..entry(&first.id, &first.rel) });
                true
            });
            profiles.close().await.unwrap();
            let blank = profiles.current();
            assert_ne!(blank.rel, first.rel);
            assert!(first.core.run(|_| async move { Ok(()) }).await.is_err(), "previous core stopped");
            assert_eq!(profiles.list().len(), 1);

            let wrong = profiles.open(&first.id, "nope", false).await.unwrap_err();
            assert!(wrong.starts_with("invalid_password"), "{wrong}");
            assert_eq!(profiles.current().rel, blank.rel, "unchanged after a wrong password");
            profiles.open(&first.id, "pass word 1", false).await.unwrap();
            let opened = profiles.current();
            assert_eq!(opened.rel, first.rel);
            assert_eq!(profiles.data_dir(), base.join(&first.rel));
            let marker: Option<i32> = opened.core.run(|i| async move { i.db.borrow().kv_get_json("marker") }).await.unwrap();
            assert_eq!(marker, Some(42));
            // The blank profile left no directory behind.
            assert!(!base.join(&blank.rel).exists());
            assert!(profiles.forget(&first.id).await.is_err(), "the active profile is not forgotten");
            profiles.close().await.unwrap();
            profiles.forget(&first.id).await.unwrap();
            assert!(!base.join(&first.rel).exists());
            assert!(profiles.list().is_empty());
            profiles.core().shutdown().await;
        });
        let _ = crate::platform::fs::remove_dir_all(&base);
    }

    /// "Remember the password on this device": on with the password as proof, the profile
    /// then opens at startup without it; off again, the password is required.
    #[test]
    fn remembered_profile_opens_without_password() {
        let base = temp_base("auto");
        let (secrets, store) = memory_secrets();
        let profiles = start_with(&base, &store);
        block_on(async {
            let first = profiles.current();
            first.core.run(|i| async move { i.db.borrow().kv_set_json("marker", &7) }).await.unwrap();
            first.core.run(|i| async move { i.lock_with_password("pass word 1").await }).await.unwrap();
            profiles.store.update(|r| {
                r.profiles.push(ProfileEntry { label: Some("Ana".into()), last_used: 1, ..entry(&first.id, &first.rel) });
                true
            });
            // Off by default: nothing opens by itself, and opening without the password fails.
            assert!(!profiles.list()[0].auto_unlock);
            profiles.close().await.unwrap();
            assert!(!profiles.auto_open_at_start().await);
            let e = profiles.open_auto(&first.id).await.unwrap_err();
            assert!(e.starts_with("password_required"), "{e}");
            // Turned on while opening with the password.
            profiles.open(&first.id, "pass word 1", true).await.unwrap();
            let auto_file = base.join(&first.rel).join(local_lock::AUTO_FILE);
            assert!(profiles.list()[0].auto_unlock);
            let state = profiles.invoke("get_state", Value::Null).await.unwrap();
            assert_eq!(state["auto_unlock"], true);
            assert_eq!(state["auto_unlock_plain"], false);
            // The key is in the secret store and nowhere on disk: the file only names the entry.
            let key = profiles.core().run(|i| async move { Ok(i.open_data_key()) }).await.unwrap().unwrap();
            let saved = secrets.snapshot();
            assert_eq!(saved.len(), 1);
            let (name, value) = saved.iter().next().unwrap();
            assert_eq!(*value, crate::crypto::b64(key.to_vec()));
            let file: Value = serde_json::from_slice(&crate::platform::fs::read(&auto_file).unwrap()).unwrap();
            assert_eq!(file["v"], 2);
            assert!(file.get("key").is_none());
            assert_eq!(*name, format!("auto-unlock.{}", file["id"].as_str().unwrap()));
            assert!(!String::from_utf8(crate::platform::fs::read(&auto_file).unwrap()).unwrap().contains(value.as_str()));
            // Next app start: a fresh Profiles on the same directory opens it without a password.
            profiles.core().shutdown().await;
            let again = start_with(&base, &store);
            assert!(again.auto_open_at_start().await);
            assert!(!again.auto_open_at_start().await, "only once per run");
            let opened = again.current();
            assert_eq!(opened.rel, first.rel);
            let marker: Option<i32> = opened.core.run(|i| async move { i.db.borrow().kv_get_json("marker") }).await.unwrap();
            assert_eq!(marker, Some(7));
            // Turning it off needs no password; turning it on needs the right one.
            again.invoke("set_auto_unlock", serde_json::json!({ "enabled": false })).await.unwrap();
            assert!(!auto_file.exists());
            assert!(secrets.snapshot().is_empty(), "turning it off deletes the entry");
            let e = again.invoke("set_auto_unlock", serde_json::json!({ "enabled": true, "password": "nope" })).await.unwrap_err();
            assert!(e.starts_with("invalid_password"), "{e}");
            let e = again.invoke("set_auto_unlock", serde_json::json!({ "enabled": true })).await.unwrap_err();
            assert!(e.starts_with("invalid_password"), "{e}");
            again.invoke("set_auto_unlock", serde_json::json!({ "enabled": true, "password": "pass word 1" })).await.unwrap();
            assert!(auto_file.exists());
            // Turned on again while on: one entry, the earlier one is not left behind.
            again.invoke("set_auto_unlock", serde_json::json!({ "enabled": true, "password": "pass word 1" })).await.unwrap();
            assert_eq!(secrets.snapshot().len(), 1);
            again.invoke("set_auto_unlock", serde_json::json!({ "enabled": false })).await.unwrap();
            assert!(secrets.snapshot().is_empty());
            // Off: the next start lands on the start screen and the password is asked again.
            again.close().await.unwrap();
            let e = again.open_auto(&first.id).await.unwrap_err();
            assert!(e.starts_with("password_required"), "{e}");
            again.core().shutdown().await;
            let third = start_with(&base, &store);
            assert!(!third.auto_open_at_start().await);
            // A stale saved key (the data was re-keyed) is dropped instead of opening anything.
            crate::platform::fs::write(base.join(&first.rel).join(local_lock::AUTO_FILE), serde_json::json!({ "v": 1, "key": crate::crypto::b64(vec![9u8; 32]) }).to_string()).unwrap();
            let e = third.open_auto(&first.id).await.unwrap_err();
            assert!(e.starts_with("password_required"), "{e}");
            assert!(!auto_file.exists());
            // The same for a stale key in the secret store: the entry goes too.
            let stale = "0123456789abcdef0123456789abcdef";
            store.as_ref().unwrap().set(&format!("auto-unlock.{stale}"), &crate::crypto::b64(vec![9u8; 32])).await.unwrap();
            crate::platform::fs::write(&auto_file, serde_json::json!({ "v": 2, "id": stale }).to_string()).unwrap();
            let e = third.open_auto(&first.id).await.unwrap_err();
            assert!(e.starts_with("password_required"), "{e}");
            assert!(!auto_file.exists());
            assert!(secrets.snapshot().is_empty());
            // An entry that is gone (the data was copied to another device): the option is off.
            crate::platform::fs::write(&auto_file, serde_json::json!({ "v": 2, "id": stale }).to_string()).unwrap();
            let e = third.open_auto(&first.id).await.unwrap_err();
            assert!(e.starts_with("password_required"), "{e}");
            assert!(!auto_file.exists());
            third.core().shutdown().await;
        });
        let _ = crate::platform::fs::remove_dir_all(&base);
    }

    /// A locked profile "Ana" with the marker 7 in its data; returns its id, directory and key.
    async fn locked_profile(profiles: &Profiles) -> (String, String, [u8; 32]) {
        let first = profiles.current();
        first.core.run(|i| async move { i.db.borrow().kv_set_json("marker", &7) }).await.unwrap();
        first.core.run(|i| async move { i.lock_with_password("pass word 1").await }).await.unwrap();
        profiles.store.update(|r| {
            r.profiles.push(ProfileEntry { label: Some("Ana".into()), last_used: 1, ..entry(&first.id, &first.rel) });
            true
        });
        let key = first.core.run(|i| async move { Ok(i.open_data_key()) }).await.unwrap().unwrap();
        (first.id, first.rel, key)
    }

    /// A key saved in clear by a version before the secret store: the profile still opens at
    /// startup, and the key moves to the secret store (the file no longer holds it).
    #[test]
    fn saved_key_of_an_older_version_moves_to_the_secret_store() {
        let base = temp_base("auto-migrate");
        let (secrets, store) = memory_secrets();
        let profiles = start_with(&base, &store);
        block_on(async {
            let (id, rel, key) = locked_profile(&profiles).await;
            profiles.core().shutdown().await;
            let auto_file = base.join(&rel).join(local_lock::AUTO_FILE);
            let old = serde_json::json!({ "v": 1, "key": crate::crypto::b64(key.to_vec()) }).to_string();
            crate::platform::fs::write(&auto_file, &old).unwrap();

            // No secret store answers (a Linux session without a keyring service): the user
            // stays logged in on the old file, nothing else is written, and the state says so.
            secrets.fail.store(true, Ordering::SeqCst);
            let offline = start_with(&base, &store);
            assert!(offline.auto_open_at_start().await);
            assert_eq!(crate::platform::fs::read_to_string(&auto_file).unwrap(), old);
            let state = offline.invoke("get_state", Value::Null).await.unwrap();
            assert_eq!((state["auto_unlock"].clone(), state["auto_unlock_plain"].clone()), (Value::Bool(true), Value::Bool(true)));
            offline.core().shutdown().await;
            // The same for a build without a secret store.
            let none = Profiles::start(base.clone(), String::new(), "test".into(), Arc::new(NoEvents)).unwrap();
            assert!(none.auto_open_at_start().await);
            assert_eq!(crate::platform::fs::read_to_string(&auto_file).unwrap(), old);
            none.core().shutdown().await;

            // The secret store answers: the profile opens and the key moves.
            secrets.fail.store(false, Ordering::SeqCst);
            let again = start_with(&base, &store);
            assert!(again.auto_open_at_start().await);
            let marker: Option<i32> = again.core().run(|i| async move { i.db.borrow().kv_get_json("marker") }).await.unwrap();
            assert_eq!(marker, Some(7));
            let file: Value = serde_json::from_slice(&crate::platform::fs::read(&auto_file).unwrap()).unwrap();
            assert_eq!(file["v"], 2);
            assert!(file.get("key").is_none());
            let saved = secrets.snapshot();
            assert_eq!(saved.get(&format!("auto-unlock.{}", file["id"].as_str().unwrap())), Some(&crate::crypto::b64(key.to_vec())));
            assert_eq!(saved.len(), 1);
            assert!(!base.join(&rel).join("chat.db.auto.part").exists());
            let state = again.invoke("get_state", Value::Null).await.unwrap();
            assert_eq!(state["auto_unlock_plain"], false);
            again.core().shutdown().await;

            // And the start after that opens it from the secret store.
            let third = start_with(&base, &store);
            assert!(third.auto_open_at_start().await);
            assert_eq!(third.current().id, id);
            third.core().shutdown().await;

            // Opened with the password instead (not the newest profile at startup): it moves too.
            let before = secrets.snapshot();
            crate::platform::fs::write(&auto_file, &old).unwrap();
            let fourth = start_with(&base, &store);
            fourth.open(&id, "pass word 1", false).await.unwrap();
            let file: Value = serde_json::from_slice(&crate::platform::fs::read(&auto_file).unwrap()).unwrap();
            assert_eq!(file["v"], 2);
            assert_eq!(secrets.snapshot().len(), before.len() + 1);
            fourth.core().shutdown().await;
        });
        let _ = crate::platform::fs::remove_dir_all(&base);
    }

    /// Without a secret store the option cannot be turned on, and the key is not written in
    /// clear instead; while the store does not answer, a saved key stays saved.
    #[test]
    fn no_secret_store_means_no_saved_key() {
        let base = temp_base("auto-none");
        let (secrets, store) = memory_secrets();
        let profiles = Profiles::start(base.clone(), String::new(), "test".into(), Arc::new(NoEvents)).unwrap();
        block_on(async {
            let (id, rel, _) = locked_profile(&profiles).await;
            let auto_file = base.join(&rel).join(local_lock::AUTO_FILE);
            let e = profiles.invoke("set_auto_unlock", serde_json::json!({ "enabled": true, "password": "pass word 1" })).await.unwrap_err();
            assert!(e.starts_with("keystore_unavailable"), "{e}");
            assert!(!auto_file.exists());
            profiles.core().shutdown().await;

            // A store that fails: the same answer, also when asked while opening the profile.
            secrets.fail.store(true, Ordering::SeqCst);
            let failing = start_with(&base, &store);
            let e = failing.open(&id, "pass word 1", true).await.unwrap_err();
            assert!(e.starts_with("keystore_unavailable"), "{e}");
            assert!(!auto_file.exists());
            failing.open(&id, "pass word 1", false).await.unwrap();
            assert!(!failing.list()[0].auto_unlock);

            // Saved while the store works; a start at which it does not answer asks for the
            // password and leaves the option on, so the next start opens the profile again.
            secrets.fail.store(false, Ordering::SeqCst);
            failing.invoke("set_auto_unlock", serde_json::json!({ "enabled": true, "password": "pass word 1" })).await.unwrap();
            failing.core().shutdown().await;
            secrets.fail.store(true, Ordering::SeqCst);
            let down = start_with(&base, &store);
            assert!(!down.auto_open_at_start().await);
            assert!(auto_file.exists());
            down.core().shutdown().await;
            secrets.fail.store(false, Ordering::SeqCst);
            let up = start_with(&base, &store);
            assert!(up.auto_open_at_start().await);
            up.core().shutdown().await;
        });
        let _ = crate::platform::fs::remove_dir_all(&base);
    }

    /// Deleting a profile's data (forgotten password, logout) deletes its saved key from the
    /// secret store.
    #[test]
    fn deleting_a_profile_deletes_its_saved_key() {
        let base = temp_base("auto-forget");
        let (secrets, store) = memory_secrets();
        let profiles = start_with(&base, &store);
        block_on(async {
            let (id, _, _) = locked_profile(&profiles).await;
            profiles.invoke("set_auto_unlock", serde_json::json!({ "enabled": true, "password": "pass word 1" })).await.unwrap();
            assert_eq!(secrets.snapshot().len(), 1);
            // Not the active profile: forgotten from the start screen.
            profiles.close().await.unwrap();
            profiles.forget(&id).await.unwrap();
            wait_empty(&secrets).await;

            // The active profile: its data is wiped (logout).
            let (_, rel, _) = locked_profile(&profiles).await;
            profiles.invoke("set_auto_unlock", serde_json::json!({ "enabled": true, "password": "pass word 1" })).await.unwrap();
            assert_eq!(secrets.snapshot().len(), 1);
            profiles.core().run(|i| async move { i.wipe_local("test") }).await.unwrap();
            wait_empty(&secrets).await;
            assert!(!base.join(&rel).join(local_lock::AUTO_FILE).exists());
            profiles.core().shutdown().await;
        });
        let _ = crate::platform::fs::remove_dir_all(&base);
    }

    /// A profile locked with `password` holding `marker`, registered (hidden or listed), then
    /// closed (the start screen is back). Returns its id, directory and database key.
    async fn add_locked(profiles: &Profiles, password: &'static str, hidden: bool, marker: i32) -> (String, String, [u8; 32]) {
        let cur = profiles.current();
        cur.core.run(move |i| async move { i.db.borrow().kv_set_json("marker", &marker) }).await.unwrap();
        cur.core.run(move |i| async move { i.lock_with_password(password).await }).await.unwrap();
        let key = cur.core.run(|i| async move { Ok(i.open_data_key()) }).await.unwrap().unwrap();
        profiles.store.update(|r| {
            r.profiles.push(ProfileEntry { hidden, label: (!hidden).then(|| "Ana".into()), last_used: 1, ..entry(&cur.id, &cur.rel) });
            true
        });
        profiles.close().await.unwrap();
        (cur.id, cur.rel, key)
    }

    async fn marker(profiles: &Profiles) -> Option<i32> {
        profiles.core().run(|i| async move { i.db.borrow().kv_get_json("marker") }).await.unwrap()
    }

    fn set_duress(profiles: &Profiles, pw: &str) {
        let slot = Guard::duress_slot(pw).unwrap();
        profiles.store.update(|r| {
            r.guard.set_duress(slot);
            true
        });
    }

    fn failed_on_disk(base: &Path) -> u32 {
        Registry::load(base).guard.failed
    }

    /// The emergency password, typed on the start screen: every hidden profile is destroyed
    /// (keys, files, registry entry); the listed profile it was typed for opens when this
    /// device can open it without its password, and otherwise the answer is the one of a wrong
    /// password. The real passwords keep working.
    #[test]
    fn emergency_password_destroys_hidden_profiles() {
        let base = temp_base("duress");
        let profiles = Profiles::start(base.clone(), String::new(), "test".into(), Arc::new(NoEvents)).unwrap();
        block_on(async {
            // The guard is in the registry from the start, with filler of the same shape as a
            // set emergency password.
            let filler = Registry::load(&base).guard;
            assert_eq!((filler.salt.len(), filler.hash.len()), (32, 64));
            let (v_id, v_rel, v_key) = add_locked(&profiles, "visible pass 1", false, 1).await;
            let (h_id, h_rel, _) = add_locked(&profiles, "hidden pass 2", true, 2).await;
            let (h2_id, h2_rel, _) = add_locked(&profiles, "hidden pass 3", true, 3).await;
            set_duress(&profiles, "help 1234");
            let set = Registry::load(&base).guard;
            assert_eq!((set.salt.len(), set.hash.len()), (32, 64));
            assert_ne!((set.salt, set.hash), (filler.salt, filler.hash));
            let raw = std::fs::read_to_string(base.join(REGISTRY_FILE)).unwrap();
            assert!(!raw.contains("help 1234"));
            // A wrong password first: counted, nothing destroyed.
            let e = profiles.open(&v_id, "nope", false).await.unwrap_err();
            assert!(e.starts_with("invalid_password"), "{e}");
            assert_eq!(failed_on_disk(&base), 1);

            // The listed profile cannot be opened without its password in this run: the
            // emergency password answers like a wrong one, and the hidden profiles are gone.
            let wrong = profiles.open(&v_id, "nope", false).await.unwrap_err();
            let e = profiles.open(&v_id, "help 1234", false).await.unwrap_err();
            assert_eq!(e, wrong, "the same answer as a wrong password");
            profiles.wait_cleanup();
            for rel in [&h_rel, &h2_rel] {
                assert!(!base.join(rel).exists(), "{rel} deleted");
            }
            let reg = Registry::load(&base);
            assert!(reg.get(&h_id).is_none() && reg.get(&h2_id).is_none(), "registry entries gone");
            assert_eq!(reg.guard.failed, 0, "the emergency password resets the count");
            assert_eq!(profiles.list().iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), [v_id.as_str()]);
            assert!(base.join(&v_rel).join("chat.db.lock").exists());
            // A hidden profile's number no longer opens anything (its entry is gone), and a
            // fresh start does not bring it back.
            let again = Registry::load(&base);
            let mut again2 = again.clone();
            assert!(!again2.reconcile(&base), "nothing left on disk to find again");

            // The real password still opens the listed profile, its data intact.
            profiles.open(&v_id, "visible pass 1", false).await.unwrap();
            assert_eq!(marker(&profiles).await, Some(1));

            // With its key still in memory (opened earlier in this run), the emergency
            // password opens it as the real one would.
            let (h3_id, h3_rel, _) = {
                profiles.close().await.unwrap();
                add_locked(&profiles, "hidden pass 4", true, 4).await
            };
            profiles.keys.lock().unwrap().insert(v_id.clone(), zeroize::Zeroizing::new(v_key));
            profiles.open(&v_id, "help 1234", false).await.unwrap();
            assert_eq!(profiles.current().rel, v_rel);
            assert_eq!(marker(&profiles).await, Some(1));
            profiles.wait_cleanup();
            assert!(!base.join(&h3_rel).exists() && Registry::load(&base).get(&h3_id).is_none());

            // Typed for a hidden profile (by its id), it destroys that one too.
            profiles.close().await.unwrap();
            let (h4_id, h4_rel, _) = add_locked(&profiles, "hidden pass 5", true, 5).await;
            assert!(profiles.open(&h4_id, "help 1234", false).await.unwrap_err().starts_with("invalid_password"));
            profiles.wait_cleanup();
            assert!(!base.join(&h4_rel).exists() && Registry::load(&base).get(&h4_id).is_none());
            profiles.core().shutdown().await;
        });
        let _ = std::fs::remove_dir_all(&base);
    }

    /// [`check_both`]: the same results either way; one at a time, the emergency password first
    /// and never both at once, whatever each one finds.
    #[test]
    fn both_passwords_are_checked_one_at_a_time_or_together() {
        use std::cell::RefCell;
        async fn check(log: &RefCell<Vec<&'static str>>, begins: &'static str, ends: &'static str, found: bool) -> bool {
            log.borrow_mut().push(begins);
            tokio::task::yield_now().await;
            log.borrow_mut().push(ends);
            found
        }
        for (real, duress) in [(false, false), (true, false), (false, true), (true, true)] {
            let run = |one_at_a_time| {
                let log = RefCell::new(Vec::new());
                let found = block_on(check_both(check(&log, "real", "/real", real), check(&log, "duress", "/duress", duress), one_at_a_time));
                (found, log.into_inner())
            };
            assert_eq!(run(true), ((real, duress), vec!["duress", "/duress", "real", "/real"]));
            let (found, log) = run(false);
            assert_eq!(found, (real, duress));
            assert!(!log[0].starts_with('/') && !log[1].starts_with('/'), "both begin before one ends: {log:?}");
        }
    }

    /// On a device short of memory the start screen gives the same answers as elsewhere, and
    /// every attempt costs the same two derivations in the same order: a wrong password, the
    /// right one, the emergency password, with or without one set, and a number no profile has.
    #[test]
    fn low_memory_checks_every_password_the_same_way() {
        const ONE_BY_ONE: [(&str, bool); 4] = [("duress", true), ("duress", false), ("local", true), ("local", false)];
        // The other tests give the same results whichever way this is set meanwhile.
        struct Normal;
        impl Drop for Normal {
            fn drop(&mut self) {
                crate::device::set_low_memory(false);
            }
        }
        let _normal = Normal;
        let answers = |low: bool| {
            crate::device::set_low_memory(low);
            let runs = move |pw: &str| {
                let log = crate::crypto::runs::take(pw);
                if low {
                    assert_eq!(log, ONE_BY_ONE, "{pw}");
                }
            };
            let base = temp_base("low-memory");
            let profiles = Profiles::start(base.clone(), String::new(), "test".into(), Arc::new(NoEvents)).unwrap();
            let out = block_on(async {
                let mut out = Vec::new();
                let (v_id, _, _) = add_locked(&profiles, "low visible 1", false, 1).await;
                let (h_id, h_rel, _) = add_locked(&profiles, "low hidden 2", true, 2).await;
                crate::crypto::runs::take("low visible 1");
                out.push(profiles.open(&v_id, "low wrong 1", false).await);
                runs("low wrong 1");
                set_duress(&profiles, "low help 1");
                crate::crypto::runs::take("low help 1");
                out.push(profiles.open(&v_id, "low wrong 2", false).await);
                runs("low wrong 2");
                out.push(profiles.open_by_number("1234567812345678", "low wrong 3", false).await);
                if low {
                    runs("low wrong 3");
                }
                crate::crypto::runs::take("low wrong 3");
                assert_eq!(failed_on_disk(&base), 3);
                out.push(profiles.open(&v_id, "low visible 1", false).await);
                runs("low visible 1");
                assert_eq!((marker(&profiles).await, failed_on_disk(&base)), (Some(1), 0));
                profiles.close().await.unwrap();
                profiles.keys.lock().unwrap().clear();
                assert!(base.join(&h_rel).exists());
                out.push(profiles.open(&v_id, "low help 1", false).await);
                runs("low help 1");
                profiles.wait_cleanup();
                assert!(!base.join(&h_rel).exists() && Registry::load(&base).get(&h_id).is_none(), "the emergency password did its work");
                profiles.core().shutdown().await;
                out
            });
            let _ = std::fs::remove_dir_all(&base);
            out
        };
        let normal = answers(false);
        assert_eq!(normal.iter().map(|r| r.is_ok()).collect::<Vec<_>>(), [false, false, false, true, false]);
        assert_eq!(answers(true), normal);
    }

    /// Local backups (engine/backup.rs) of the accounts whose user chose "the emergency
    /// password deletes them": the wipe after wrong passwords takes those of the profiles it
    /// destroys; the emergency password takes those of every profile, also of one that stays
    /// locked. Finished or cut short, never another account's, never with the option off.
    /// What only the app can reach (Android) is named in an event.
    #[test]
    fn destroyed_profiles_and_the_emergency_password_take_the_backups() {
        use crate::engine::backup::test_support::{names, write_purge_record, Events};
        let base = temp_base("backups");
        let folder = temp_base("backups-out");
        let events = Arc::new(Events::default());
        let profiles = Profiles::start(base.clone(), String::new(), "test".into(), events.clone()).unwrap();
        let files = |tag: &str| vec![format!("dialog-backup-{tag}-20260101-000000.dlgbackup"), format!("dialog-backup-{tag}-20260102-000000.dlgbackup.part")];
        let put = |tag: &str| {
            for name in files(tag) {
                std::fs::write(folder.join(name), b"x").unwrap();
            }
        };
        block_on(async {
            // A listed account and a hidden one with the option on, a listed one with it off.
            let (v_id, v_rel, _) = add_locked(&profiles, "visible pass 1", false, 1).await;
            let (h_id, h_rel, _) = add_locked(&profiles, "hidden pass 2", true, 2).await;
            let (_, w_rel, _) = add_locked(&profiles, "visible pass 3", false, 3).await;
            write_purge_record(&base.join(&v_rel), Some(&folder), "aaaaaaaa", None);
            write_purge_record(&base.join(&h_rel), Some(&folder), "bbbbbbbb", Some("content://tree/1"));
            for tag in ["aaaaaaaa", "bbbbbbbb", "cccccccc"] {
                put(tag);
            }

            // The wipe after wrong passwords destroys the hidden profile: its backups go too.
            profiles.store.update(|r| r.guard.set_attempts(3, WipeScope::Hidden));
            for _ in 0..3 {
                assert!(profiles.open(&v_id, "nope", false).await.is_err());
            }
            profiles.wait_cleanup();
            assert!(!base.join(&h_rel).exists() && Registry::load(&base).get(&h_id).is_none());
            assert_eq!(names(&folder), [files("aaaaaaaa"), files("cccccccc")].concat(), "the destroyed profile's backups, and only those");
            let asked = events.named(backup::PURGE_EVENT);
            assert_eq!(asked, [serde_json::json!({ "platform_folder": "content://tree/1", "prefix": "dialog-backup-bbbbbbbb-" })]);

            // The emergency password, typed for the listed account, which this device cannot
            // open without its password: the answer of a wrong password, the hidden profile
            // destroyed, and the backups of both gone.
            let (_, h2_rel, _) = add_locked(&profiles, "hidden pass 4", true, 4).await;
            write_purge_record(&base.join(&h2_rel), Some(&folder), "dddddddd", None);
            put("dddddddd");
            set_duress(&profiles, "help 1234");
            assert!(profiles.open(&v_id, "help 1234", false).await.unwrap_err().starts_with("invalid_password"));
            profiles.wait_cleanup();
            assert!(!base.join(&h2_rel).exists());
            assert_eq!(names(&folder), files("cccccccc"), "with the option off the backups stay");
            assert!(base.join(&v_rel).join(backup::PURGE_FILE).exists(), "the account that stays keeps its record");
            assert!(base.join(&w_rel).join("chat.db.lock").exists());
            assert_eq!(events.named(backup::PURGE_EVENT).len(), 1, "nothing more for the app");
            // The account itself is intact.
            profiles.open(&v_id, "visible pass 1", false).await.unwrap();
            assert_eq!(marker(&profiles).await, Some(1));
            profiles.core().shutdown().await;
        });
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The emergency password typed for an account this device can open without its password
    /// (its key is in memory): by default only its disappearing messages go; with "also delete
    /// all conversations" (`duress_all`) every conversation goes and the account opens empty,
    /// with its own data intact. The real password deletes nothing either way.
    #[test]
    fn emergency_password_can_delete_all_conversations() {
        let base = temp_base("duress-all");
        let profiles = Profiles::start(base.clone(), String::new(), "test".into(), Arc::new(NoEvents)).unwrap();
        block_on(async {
            let (id, rel, key) = add_locked(&profiles, "visible pass 1", false, 7).await;
            set_duress(&profiles, "help 1234");
            let fill = |profiles: &Profiles| {
                let core = profiles.core();
                async move {
                    core.run(|i| async move {
                        let db = i.db.borrow();
                        db.conn.execute_batch(
                            "DELETE FROM messages; DELETE FROM conversations;
                             INSERT INTO conversations (id, kind, peer_account_id, created_at, updated_at, draft) VALUES ('a', 'direct', 'peer-a', 0, 0, 'a draft'), ('b', 'direct', 'peer-b', 0, 0, NULL);
                             INSERT INTO messages (id, conversation_id, sender_account_id, outgoing, kind, body, status, sent_at, received_at, expires_in) VALUES
                               ('m1', 'a', 'peer-a', 0, 'text', 'kept by default', 'received', 1, 1, 0),
                               ('m2', 'a', 'peer-a', 0, 'text', 'disappearing', 'received', 2, 2, 60),
                               ('m3', 'b', 'peer-b', 0, 'text', 'another chat', 'received', 3, 3, 0);",
                        )?;
                        Ok(())
                    })
                    .await
                    .unwrap();
                }
            };
            let counts = |profiles: &Profiles| {
                let core = profiles.core();
                async move {
                    core.run(|i| async move {
                        let db = i.db.borrow();
                        let n = |sql: &str| db.conn.query_row(sql, [], |r| r.get::<_, i64>(0));
                        Ok((n("SELECT COUNT(*) FROM messages")?, n("SELECT COUNT(*) FROM conversations")?))
                    })
                    .await
                    .unwrap()
                }
            };
            // Each round: the account is opened with its password and filled, the start screen
            // comes back with its key still in memory, then `password` is typed for it.
            let round = |password: &'static str| {
                let (profiles, id, rel) = (&profiles, id.clone(), rel.clone());
                async move {
                    profiles.open(&id, "visible pass 1", false).await.unwrap();
                    fill(profiles).await;
                    profiles.close().await.unwrap();
                    profiles.keys.lock().unwrap().insert(id.clone(), zeroize::Zeroizing::new(key));
                    profiles.open(&id, password, false).await.unwrap();
                    assert_eq!(profiles.current().rel, rel);
                    assert_eq!(marker(profiles).await, Some(7), "the account itself is intact");
                    let left = counts(profiles).await;
                    profiles.close().await.unwrap();
                    left
                }
            };
            assert!(!profiles.guard_settings().duress_all, "off unless chosen");
            assert_eq!(round("visible pass 1").await, (3, 2), "the real password deletes nothing");
            assert_eq!(round("help 1234").await, (2, 2), "the disappearing message only");

            // The choice is kept on disk, and says nothing about an emergency password being set.
            profiles.store.update(|r| {
                r.guard.duress_all = true;
                true
            });
            assert!(Registry::load(&base).guard.duress_all);
            assert!(profiles.guard_settings().duress_all);
            assert_eq!(round("visible pass 1").await, (3, 2), "still nothing for the real password");
            assert_eq!(round("help 1234").await, (0, 0), "every conversation is gone");
            profiles.core().shutdown().await;
        });
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The wipe after N wrong passwords: counted on disk before each check (a restart of the
    /// app does not reset it), reset by a right password, and destroys the hidden profiles or
    /// every profile when the limit is reached.
    #[test]
    fn wrong_passwords_wipe_after_the_limit() {
        let base = temp_base("attempts");
        let profiles = Profiles::start(base.clone(), String::new(), "test".into(), Arc::new(NoEvents)).unwrap();
        block_on(async {
            let (v_id, v_rel, _) = add_locked(&profiles, "visible pass 1", false, 1).await;
            let (h_id, h_rel, _) = add_locked(&profiles, "hidden pass 2", true, 2).await;
            profiles.store.update(|r| r.guard.set_attempts(3, WipeScope::Hidden));
            // Off by default elsewhere; here 3. Two wrong, then the right one: back to 0.
            for _ in 0..2 {
                assert!(profiles.open(&v_id, "nope", false).await.is_err());
            }
            assert_eq!(failed_on_disk(&base), 2);
            profiles.open(&v_id, "visible pass 1", false).await.unwrap();
            assert_eq!(failed_on_disk(&base), 0);
            profiles.close().await.unwrap();
            // Two wrong (one of them an unknown account number), then the app is restarted.
            assert!(profiles.open(&v_id, "nope", false).await.is_err());
            let e = profiles.open_by_number("1234567812345678", "nope", false).await.unwrap_err();
            assert!(e.starts_with("invalid_password"), "{e}");
            assert_eq!(failed_on_disk(&base), 2);
            profiles.core().shutdown().await;
            let profiles = Profiles::start(base.clone(), String::new(), "test".into(), Arc::new(NoEvents)).unwrap();
            assert_eq!(failed_on_disk(&base), 2, "a restart keeps the count");
            assert!(base.join(&h_rel).exists());
            // The third: the hidden profile is destroyed, the listed one stays.
            assert!(profiles.open(&v_id, "nope", false).await.is_err());
            profiles.wait_cleanup();
            assert!(!base.join(&h_rel).exists() && Registry::load(&base).get(&h_id).is_none());
            assert!(base.join(&v_rel).join("chat.db.lock").exists());
            assert_eq!(failed_on_disk(&base), 0);
            profiles.open(&v_id, "visible pass 1", false).await.unwrap();
            assert_eq!(marker(&profiles).await, Some(1));
            profiles.close().await.unwrap();

            // "Every account on this device": all of them go.
            let (h2_id, h2_rel, _) = add_locked(&profiles, "hidden pass 3", true, 3).await;
            profiles.store.update(|r| r.guard.set_attempts(3, WipeScope::All));
            for _ in 0..3 {
                assert!(profiles.open(&h2_id, "nope", false).await.is_err());
            }
            profiles.wait_cleanup();
            assert!(!base.join(&v_rel).exists() && !base.join(&h2_rel).exists());
            assert!(Registry::load(&base).profiles.is_empty());
            assert!(profiles.list().is_empty());
            profiles.core().shutdown().await;
        });
        let _ = std::fs::remove_dir_all(&base);
    }

    /// What the settings read of the guard never tells whether an emergency password is set,
    /// and changing the guard needs the open account's password.
    #[test]
    fn guard_settings_need_an_open_account() {
        let base = temp_base("guard-settings");
        let profiles = Profiles::start(base.clone(), String::new(), "test".into(), Arc::new(NoEvents)).unwrap();
        block_on(async {
            let before = profiles.invoke("guard_get", Value::Null).await.unwrap();
            assert_eq!(before, serde_json::json!({ "max_attempts": 0, "wipe": "hidden", "options": [0, 3, 5, 10, 20], "duress_all": false }));
            set_duress(&profiles, "help 1234");
            assert_eq!(profiles.invoke("guard_get", Value::Null).await.unwrap(), before);
            // No account here: the password cannot be checked, nothing changes.
            let e = profiles.invoke("guard_set_attempts", serde_json::json!({ "password": "x", "max_attempts": 3, "wipe": "all" })).await.unwrap_err();
            assert!(!e.is_empty());
            assert!(profiles.invoke("guard_set_attempts", serde_json::json!({ "password": "x", "max_attempts": 4 })).await.unwrap_err().starts_with("invalid_input"));
            assert!(profiles.invoke("guard_set_duress", serde_json::json!({ "password": "x", "duress": "abc" })).await.unwrap_err().starts_with("invalid_input"));
            assert!(!profiles.invoke("guard_set_duress_all", serde_json::json!({ "password": "x", "all": true })).await.unwrap_err().is_empty());
            assert!(!Registry::load(&base).guard.duress_all);
            assert_eq!(Registry::load(&base).guard.max_attempts, 0);
            // Biometrics reset the count.
            profiles.store.update(|r| {
                r.guard.failed = 2;
                true
            });
            profiles.invoke("app_lock_biometric_ok", Value::Null).await.unwrap();
            assert_eq!(failed_on_disk(&base), 0);
            profiles.core().shutdown().await;
        });
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The generic entry point (mobile bridge) routes profile commands and core commands.
    #[test]
    fn invoke_routes_profile_and_core_commands() {
        let base = temp_base("invoke");
        let profiles = Profiles::start(base.clone(), String::new(), "test".into(), Arc::new(NoEvents)).unwrap();
        block_on(async {
            assert_eq!(profiles.invoke("profiles_list", Value::Null).await.unwrap(), serde_json::json!([]));
            let current = profiles.invoke("profile_current", Value::Null).await.unwrap();
            assert_eq!(current, serde_json::json!({ "registered": false, "visible": true }));
            let state = profiles.invoke("get_state", Value::Null).await.unwrap();
            assert_eq!(state["status"], "no_account");
            let e = profiles.invoke("profile_open", serde_json::json!({ "id": "nope", "password": "x" })).await.unwrap_err();
            assert!(e.starts_with("not_found"), "{e}");
            let e = profiles.invoke("profile_open", serde_json::json!({ "id": 1 })).await.unwrap_err();
            assert!(e.starts_with("invalid_input"), "{e}");
            let e = profiles.invoke("profile_open_by_number", serde_json::json!({ "number": "1234567812345678", "password": "x" })).await.unwrap_err();
            assert!(e.starts_with("invalid_password"), "{e}");
            // Voice masking works without an account (stateless).
            use base64::Engine as _;
            let b64 = base64::engine::general_purpose::STANDARD;
            let wav = crate::voice_mask::encode_wav(&vec![0.1; 8000], 16_000);
            let out = profiles.invoke("voice_mask", serde_json::json!({ "data_base64": b64.encode(&wav) })).await.unwrap();
            let masked = b64.decode(out["data_base64"].as_str().unwrap()).unwrap();
            assert_eq!(&masked[0..4], b"RIFF");
            let e = profiles.invoke("voice_mask", serde_json::json!({ "data_base64": b64.encode(b"not audio") })).await.unwrap_err();
            assert!(e.starts_with("invalid_input"), "{e}");
            profiles.core().shutdown().await;
        });
        let _ = crate::platform::fs::remove_dir_all(&base);
    }
}
