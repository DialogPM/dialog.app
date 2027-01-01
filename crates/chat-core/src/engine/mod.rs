//! The core engine.
//!
//! libsignal's store traits produce `!Send` futures, so all protocol and database work runs
//! on one dedicated thread with a single-threaded tokio runtime and a `LocalSet`. The rest of
//! the application talks to it through [`Core`], a cheap `Send + Sync` handle that ships
//! closures to that thread (see [`Core::run`]).

mod account;
pub mod assistant;
mod attachments;
mod attachment_transfer;
pub mod attachment_backfill;
pub mod backup;
mod attest;
mod bots;
mod auto_answer;
mod call_checks;
mod call_privacy;
mod call_rules;
mod call_settings;
mod call_log;
pub mod chat_folders;
mod calls;
mod open_line;
pub mod call_links;
pub mod conferences;
pub mod recordings;
mod default_timer;
pub mod file_transfers;
mod dnd;
pub mod chat_alerts;
pub mod chat_lock;
pub mod notification_profiles;
mod group_calls;
mod ice_servers;
pub mod sfu_keys;
mod temporary;
mod wipe;
mod zk;
mod contacts;
mod conversations;
mod edits;
mod everyone;
pub mod export;
mod integrity;
mod group_admin;
mod groups;
mod groups_v2;
pub mod group_bans;
pub mod invites;
pub mod keytrans;
mod link;
mod media;
pub mod media_settings;
mod private_replies;
pub mod phone_confirm;
pub mod public_stories;
pub mod stories;
pub(crate) mod local_lock;
mod local_ui;
mod mark_unread;
mod marks;
mod messages;
pub mod nearby;
mod net;
pub mod operator;
pub mod passkey;
mod receive;
mod requests;
pub mod retention;
mod sealed;
pub mod security;
pub mod sensitive;
mod scheduled;
mod send;
pub mod storage;
pub mod transcripts;
pub mod translations;
pub mod trust;
mod vault;
pub mod view_once;
pub mod screen_capture;
mod profile_key;
pub mod polls;
pub mod live_location;
pub mod maps;
pub mod prompts;
pub mod sessions;
mod spoiler;
pub mod agent_control;
pub mod aliases;
pub mod username_link;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

use libsignal_protocol::{DeviceId, ProtocolAddress};
use serde::Serialize;
use tokio::sync::{mpsc, oneshot, Notify};
use crate::platform::rt::JoinHandle;

use crate::api::{ApiClient, RecipientDto};
use crate::crypto::{AccountKeys, AccountSecret};
use crate::db::Db;
use crate::error::{CoreError, ErrorCode, Result};
use crate::model::AccountInfo;
use crate::store::SignalStore;

pub use auto_answer::{AutoAnswer, AutoAnswerAccount, AutoAnswerPatch, AutoAnswerWho};
pub use call_rules::{CallRules, VideoModel};
pub use call_settings::{CallSettings, CallSettingsPatch, LowData, RelayPolicy};
pub use open_line::{OpenLine, OpenLinePatch};
pub use call_log::{CallLogDeleteRequest, CallLogEntry, CallLogRequest, CallLogState};
pub use calls::{CallFeedbackRequest, CallSignalRequest, RecordCallRequest};
pub use default_timer::DefaultDisappearing;
pub use dnd::{DndState, DND_FOREVER};
pub use group_calls::{GroupCallInfo, GroupCallJoinRequest, GroupCallKeyEvent, GroupCallKeyRequest, GroupCallPrivacy, GroupCallPrivacyRequest, GroupCallRoomEvent, GroupCallSfuAccess, GroupCallSfuAnswer, GroupCallSfuJoinRequest, SFU_MAX_PARTICIPANTS, GroupCallRecordingRequest, GroupCallSignalRequest, GroupCallStartRequest, MAX_PARTICIPANTS as MAX_GROUP_CALL_PARTICIPANTS};
pub use net::ConnState;

/// Receives events for the UI (implemented by the Tauri shell).
pub trait EventSink: Send + Sync + 'static {
    fn emit(&self, event: &str, payload: serde_json::Value);
}

/// Configuration supplied by the host application.
pub struct CoreConfig {
    /// Directory for the database and decrypted media.
    pub data_dir: PathBuf,
    /// 32-byte key of the local SQLCipher database (kept in the OS keystore by the host).
    pub db_key: [u8; 32],
    /// The built-in default server URL.
    pub default_server_url: String,
    /// Human-readable device name used for new logins when the UI does not provide one.
    pub platform: String,
    pub events: Arc<dyn EventSink>,
}

type Job = Box<dyn FnOnce(Rc<Inner>) -> Pin<Box<dyn Future<Output = ()>>> + Send>;

/// Thread-safe handle to the engine.
#[derive(Clone)]
pub struct Core {
    tx: mpsc::UnboundedSender<Job>,
    /// Completes when the engine thread has exited (database closed); see [`Core::shutdown`].
    stopped: Arc<std::sync::Mutex<Option<oneshot::Receiver<()>>>>,
}

/// A process that exits while an engine thread is closing its database crashed now and then:
/// the database library frees its memory in a step it registers to run at exit, on the main
/// thread, while the engine thread is still using that memory to close the database (seen as
/// a segmentation fault at the end of test programs whose tests had passed). This registers a
/// step that runs before the library's (the last registered runs first; the library registers
/// its own when the first database is opened, which has happened by then) and waits, for a
/// few seconds at most, for the engines that are closing.
#[cfg(not(target_arch = "wasm32"))]
mod exit_guard {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    /// One engine thread: whether a handle to it is left, and whether it has closed its
    /// database.
    struct Engine {
        handles: tokio::sync::mpsc::WeakUnboundedSender<super::Job>,
        closing: Arc<AtomicBool>,
        closed: Arc<AtomicBool>,
    }

    static ENGINES: Mutex<Vec<Engine>> = Mutex::new(Vec::new());

    /// The engine's own marks: `closing` once it leaves its loop, `closed` once its database
    /// is closed.
    pub(super) struct Marks {
        pub closing: Arc<AtomicBool>,
        pub closed: Arc<AtomicBool>,
    }

    extern "C" {
        fn atexit(step: extern "C" fn()) -> i32;
    }

    /// True while an engine is closing, or is about to because its last handle is gone.
    fn any_closing() -> bool {
        let Ok(engines) = ENGINES.lock() else { return false };
        engines.iter().any(|e| {
            !e.closed.load(Ordering::SeqCst) && (e.closing.load(Ordering::SeqCst) || e.handles.upgrade().is_none())
        })
    }

    extern "C" fn wait_for_closing_engines() {
        for _ in 0..500 {
            if !any_closing() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Called on the engine thread once its database is open.
    pub(super) fn register(handles: tokio::sync::mpsc::WeakUnboundedSender<super::Job>) -> Marks {
        static ONCE: std::sync::Once = std::sync::Once::new();
        // SAFETY: `atexit` is the C library's; the step is a plain function that reads a
        // list behind a mutex and sleeps.
        ONCE.call_once(|| unsafe {
            atexit(wait_for_closing_engines);
        });
        let marks = Marks { closing: Arc::new(AtomicBool::new(false)), closed: Arc::new(AtomicBool::new(false)) };
        if let Ok(mut engines) = ENGINES.lock() {
            engines.retain(|e| !e.closed.load(Ordering::SeqCst));
            engines.push(Engine { handles, closing: marks.closing.clone(), closed: marks.closed.clone() });
        }
        marks
    }
}

impl Core {
    /// Starts the engine thread. Fails if the database cannot be opened. Without a secret
    /// store: "remember the password on this device" cannot be turned on.
    pub fn start(config: CoreConfig) -> Result<Self> {
        Self::start_with_secrets(config, None)
    }

    /// The browser (wasm32): no threads. The engine runs on the worker's event loop, which is
    /// as single-threaded as the native engine thread; the handle works the same way.
    #[cfg(target_arch = "wasm32")]
    pub fn start_with_secrets(config: CoreConfig, secrets: crate::secrets::Secrets) -> Result<Self> {
        crate::platform::fs::create_dir_all(&config.data_dir)?;
        let (tx, mut rx) = mpsc::unbounded_channel::<Job>();
        let (stopped_tx, stopped_rx) = oneshot::channel::<()>();
        let inner = Rc::new(Inner::new(config, secrets)?);
        if inner.session().is_ok() {
            inner.clone().start_background();
        }
        crate::platform::rt::spawn_local(async move {
            loop {
                tokio::select! {
                    job = rx.recv() => match job {
                        Some(job) => {
                            crate::platform::rt::spawn_local(job(inner.clone()));
                        }
                        None => break,
                    },
                    _ = inner.shutdown.notified() => break,
                }
            }
            inner.stop_background();
            drop(inner);
            let _ = stopped_tx.send(());
        });
        Ok(Self { tx, stopped: Arc::new(std::sync::Mutex::new(Some(stopped_rx))) })
    }

    /// [`Core::start`] with the operating system's secret store (crate::secrets), used only
    /// for the key saved by "remember the password on this device" (engine/local_lock.rs).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_with_secrets(config: CoreConfig, secrets: crate::secrets::Secrets) -> Result<Self> {
        crate::platform::fs::create_dir_all(&config.data_dir)?;
        let (tx, mut rx) = mpsc::unbounded_channel::<Job>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
        let (stopped_tx, stopped_rx) = oneshot::channel::<()>();
        let handles = tx.downgrade();
        std::thread::Builder::new()
            .name("chat-core".into())
            .spawn(move || {
                let mut builder = tokio::runtime::Builder::new_current_thread();
                builder.enable_all();
                if crate::device::low_memory() {
                    builder.max_blocking_threads(crate::device::LOW_MEMORY_BLOCKING_THREADS);
                }
                let rt = match builder.build() {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(CoreError::internal(e.to_string())));
                        return;
                    }
                };
                let local = tokio::task::LocalSet::new();
                let marks = local.block_on(&rt, async move {
                    let inner = match Inner::new(config, secrets) {
                        Ok(i) => Rc::new(i),
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return None;
                        }
                    };
                    let _ = ready_tx.send(Ok(()));
                    let marks = exit_guard::register(handles);
                    if inner.session().is_ok() {
                        inner.clone().start_background();
                    }
                    loop {
                        tokio::select! {
                            job = rx.recv() => match job {
                                Some(job) => {
                                    crate::platform::rt::spawn_local(job(inner.clone()));
                                }
                                None => break,
                            },
                            _ = inner.shutdown.notified() => break,
                        }
                    }
                    marks.closing.store(true, std::sync::atomic::Ordering::SeqCst);
                    inner.stop_background();
                    Some(marks)
                });
                // Dropping the LocalSet drops the remaining tasks and with them the last
                // references to `Inner` (and its database connection), before the runtime.
                drop(local);
                if let Some(marks) = marks {
                    marks.closed.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                // Bounded wait for blocking work still running (e.g. a password derivation).
                rt.shutdown_timeout(std::time::Duration::from_secs(5));
                let _ = stopped_tx.send(());
            })
            .map_err(|e| CoreError::internal(e.to_string()))?;
        ready_rx.recv().map_err(|_| CoreError::internal("engine thread died"))??;
        Ok(Self { tx, stopped: Arc::new(std::sync::Mutex::new(Some(stopped_rx))) })
    }

    /// Stops the engine: networking and background work end, pending requests fail, and the
    /// database is closed. Returns once the engine thread has exited (immediately for the
    /// other handles if several call it). Requests on any handle fail afterwards.
    pub async fn shutdown(&self) {
        let _ = self
            .run(|i| async move {
                i.stop_background();
                i.shutdown.notify_one();
                Ok(())
            })
            .await;
        let stopped = self.stopped.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(stopped) = stopped {
            let _ = stopped.await;
        }
    }

    /// Runs `f` on the engine thread and returns its result.
    pub async fn run<R, F, Fut>(&self, f: F) -> Result<R>
    where
        R: Send + 'static,
        F: FnOnce(Rc<Inner>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<R>> + 'static,
    {
        let (otx, orx) = oneshot::channel();
        let job: Job = Box::new(move |inner| {
            Box::pin(async move {
                let _ = otx.send(f(inner).await);
            })
        });
        self.tx.send(job).map_err(|_| CoreError::internal("engine stopped"))?;
        orx.await.map_err(|_| CoreError::internal("engine dropped the request"))?
    }
}

/// Logged-in account state.
pub struct Session {
    pub account: AccountInfo,
    pub api: ApiClient,
    pub keys: AccountKeys,
    pub registration_id: u32,
}

/// Signal device ids are one byte, 1..=127 (libsignal `DeviceId::new`).
pub fn valid_device_id(id: u32) -> bool {
    (1..=127).contains(&id)
}

impl Session {
    pub fn local_address(&self) -> ProtocolAddress {
        ProtocolAddress::new(
            self.account.account_id.clone(),
            DeviceId::new(self.account.device_id as u8).expect("valid device id"),
        )
    }
}

/// Engine state. Lives on the engine thread only.
pub struct Inner {
    pub data_dir: PathBuf,
    /// Key from the host's keystore: opens the database while it is not password-locked.
    device_key: [u8; 32],
    /// Key the database is currently encrypted with.
    db_key: Cell<[u8; 32]>,
    /// Waiting for the password (see local_lock.rs); `db` is an empty in-memory database.
    pub locked: Cell<bool>,
    pub default_server_url: String,
    pub platform: String,
    events: Arc<dyn EventSink>,
    /// The operating system's secret store, if the host has one (crate::secrets).
    secrets: crate::secrets::Secrets,
    pub db: Rc<RefCell<Db>>,
    session: RefCell<Option<Rc<Session>>>,
    pub identity_conflicts: Rc<RefCell<Vec<String>>>,
    /// Frames to send on the WebSocket (None while disconnected).
    pub ws_out: RefCell<Option<mpsc::UnboundedSender<String>>>,
    pub conn_state: Cell<ConnState>,
    pub outbox_notify: Rc<Notify>,
    /// Wakes the expiry loop when a disappearing message is stored.
    pub expiry_notify: Rc<Notify>,
    /// Wakes `scheduled_loop` when the scheduled messages change (engine/scheduled.rs).
    pub scheduled_notify: Rc<Notify>,
    pub vault_notify: Rc<Notify>,
    /// The vault versions the device that links this one vouched for (engine/link.rs), kept
    /// until the login stores them.
    pub(crate) link_floor: RefCell<Option<vault::VaultFloor>>,
    /// When each vault record was last uploaded again because the server returned an older
    /// copy (engine/vault.rs): not more than once in a while, whatever the server does.
    pub(crate) vault_healed: RefCell<HashMap<String, i64>>,
    /// Added to the time given to libsignal for its sessions. Zero, except in tests of what
    /// happens to a session after weeks (see `insecure_advance_session_clock`).
    pub(crate) session_clock_ahead: Cell<std::time::Duration>,
    /// When the own aliases were last asked of the server because of a claim (engine/aliases.rs).
    pub(crate) aliases_refreshed_at: Cell<i64>,
    /// When `/v1/info` was last read (ms), 0: not yet (engine/net.rs `server_info_loop`).
    pub(crate) server_info_at: Cell<i64>,
    /// The STUN / TURN servers of calls (engine/ice_servers.rs), and one request for them at a time.
    pub(crate) ice_servers: RefCell<ice_servers::IceServers>,
    pub(crate) ice_servers_lock: tokio::sync::Mutex<()>,
    /// A push said messages are waiting: reconnect now, or check that the socket still lives.
    pub net_wake: Rc<Notify>,
    pub(crate) network: net::Network,
    pub(crate) net_timing: Cell<net::Timing>,
    /// Mobile app in the background (engine/net.rs): the socket closes at this deadline and opens
    /// again only for pushes (until the next deadline) or when the app comes back. None: foreground.
    pub bg_deadline: Cell<Option<crate::platform::rt::Instant>>,
    /// The user is at this device (engine/net.rs `set_presence_active`); when not, the time
    /// they went away (ms). The account shows online only while one of its devices is active.
    pub away_since: Cell<Option<i64>>,
    /// The foreground/background state changed.
    pub bg_changed: Rc<Notify>,
    pub presence_watch: RefCell<HashSet<String>>,
    /// group_id -> recipients (all devices of all members except ours), refreshed on 409/410.
    pub group_devices: RefCell<HashMap<String, Vec<RecipientDto>>>,
    background: RefCell<Vec<JoinHandle<()>>>,
    /// Serializes Signal-session-mutating send operations.
    pub send_lock: Rc<tokio::sync::Mutex<()>>,
    /// Serializes the steps that read our key transparency head, ask the server about it and
    /// store the next one (engine/keytrans.rs).
    pub kt_lock: Rc<tokio::sync::Mutex<()>>,
    /// One download of a notice's video at a time (engine/operator.rs).
    pub(crate) notice_media_lock: Rc<tokio::sync::Mutex<()>>,
    /// One reading of the list of public stories at a time (engine/public_stories.rs).
    pub(crate) public_stories_lock: Rc<tokio::sync::Mutex<()>>,
    /// The server said the list changed, and it is about to be read for that.
    pub(crate) public_stories_due: Cell<bool>,
    /// The server refused the report of the notices read here (an older one does not know it):
    /// not tried again until the next connection (engine/operator.rs).
    pub(crate) notice_reads_refused: Cell<bool>,
    /// Set after a send to our own account succeeded with no other devices.
    pub no_other_devices: Cell<bool>,
    /// Device linking in progress on this device (either side).
    pub link: RefCell<Option<link::LinkSession>>,
    /// Recent call offers per caller: (call id, time), for the limit in calls.rs.
    pub call_offers: RefCell<HashMap<String, Vec<(String, i64)>>>,
    /// Whether the recent calls' offers said video, by call id (calls.rs, for their entries).
    pub call_video: RefCell<HashMap<String, bool>>,
    /// Which one-to-one calls are kept out of captures (call_privacy.rs).
    call_privacy: RefCell<call_privacy::CallPrivacies>,
    /// The notification profile last announced as on (engine/notification_profiles.rs).
    profile_last_active: RefCell<Option<String>>,
    /// Group calls in progress, by group id (group_calls.rs).
    pub group_calls: RefCell<HashMap<String, group_calls::GroupCall>>,
    /// Recent in-call signals (reactions, mute requests, raised hands) per sender and kind,
    /// for their burst limits (group_calls.rs `call_burst_ok`).
    pub call_bursts: RefCell<HashMap<String, Vec<i64>>>,
    /// A password login of this device waiting for approval (security.rs).
    pub pending_login: RefCell<Option<security::PendingLogin>>,
    /// The virtual assistant's running and waiting answers (engine/assistant).
    pub(crate) assistant: assistant::Runtime,
    /// A local backup or restore in progress (engine/backup.rs).
    pub(crate) backup_rt: backup::Runtime,
    /// Attachments asked of our other devices, and the uploads done for them
    /// (engine/attachment_backfill.rs).
    pub(crate) backfill: attachment_backfill::Runtime,
    /// Uploads and downloads that go on after a break (engine/attachment_transfer.rs).
    pub(crate) transfers: attachment_transfer::Runtime,
    /// Links to phones nearby (engine/nearby.rs).
    pub(crate) nearby: nearby::Runtime,
    /// Ends the engine loop ([`Core::shutdown`]).
    shutdown: Notify,
}

impl Inner {
    fn new(config: CoreConfig, secrets: crate::secrets::Secrets) -> Result<Self> {
        let db_path = config.data_dir.join("chat.db");
        local_lock::finish_interrupted_lock(&config.data_dir, &config.db_key);
        let locked = local_lock::is_locked_on_disk(&config.data_dir);
        // On disk only once locked with the account password (local_lock.rs); until then the
        // data stays in memory. An older unprotected database that the given key cannot open
        // (it was keyed by the OS keystore, which is no longer used) is discarded.
        let db = if locked {
            Db::open_in_memory()?
        } else if crate::platform::fs::exists(&db_path) {
            match Db::open(&db_path, &config.db_key) {
                Ok(db) => db,
                Err(e) => {
                    log::warn!("discarding an unprotected local database that cannot be opened: {e}");
                    for f in ["chat.db", "chat.db-wal", "chat.db-shm", "db.key"] {
                        let _ = crate::platform::fs::remove_file(config.data_dir.join(f));
                    }
                    Db::open_in_memory()?
                }
            }
        } else {
            Db::open_in_memory()?
        };
        crate::platform::fs::create_dir_all(config.data_dir.join("media"))?;
        let inner = Self {
            data_dir: config.data_dir,
            device_key: config.db_key,
            db_key: Cell::new(config.db_key),
            locked: Cell::new(locked),
            default_server_url: config.default_server_url,
            platform: config.platform,
            events: config.events,
            secrets,
            db: Rc::new(RefCell::new(db)),
            session: RefCell::new(None),
            identity_conflicts: Rc::new(RefCell::new(Vec::new())),
            ws_out: RefCell::new(None),
            conn_state: Cell::new(ConnState::Offline),
            outbox_notify: Rc::new(Notify::new()),
            expiry_notify: Rc::new(Notify::new()),
            scheduled_notify: Rc::new(Notify::new()),
            vault_notify: Rc::new(Notify::new()),
            link_floor: RefCell::new(None),
            vault_healed: RefCell::new(HashMap::new()),
            session_clock_ahead: Cell::new(std::time::Duration::ZERO),
            aliases_refreshed_at: Cell::new(0),
            server_info_at: Cell::new(0),
            ice_servers: Default::default(),
            ice_servers_lock: Default::default(),
            net_wake: Rc::new(Notify::new()),
            network: net::Network::default(),
            net_timing: Cell::new(net::Timing::default()),
            bg_deadline: Cell::new(None),
            away_since: Cell::new(None),
            bg_changed: Rc::new(Notify::new()),
            presence_watch: RefCell::new(HashSet::new()),
            group_devices: RefCell::new(HashMap::new()),
            background: RefCell::new(Vec::new()),
            send_lock: Rc::new(tokio::sync::Mutex::new(())),
            kt_lock: Rc::new(tokio::sync::Mutex::new(())),
            notice_media_lock: Rc::new(tokio::sync::Mutex::new(())),
            public_stories_lock: Rc::new(tokio::sync::Mutex::new(())),
            public_stories_due: Cell::new(false),
            notice_reads_refused: Cell::new(false),
            no_other_devices: Cell::new(false),
            link: RefCell::new(None),
            call_offers: RefCell::new(HashMap::new()),
            call_video: RefCell::new(HashMap::new()),
            call_privacy: RefCell::default(),
            profile_last_active: RefCell::new(None),
            group_calls: RefCell::new(HashMap::new()),
            call_bursts: RefCell::new(HashMap::new()),
            pending_login: RefCell::new(None),
            assistant: assistant::Runtime::default(),
            backup_rt: backup::Runtime::default(),
            backfill: attachment_backfill::Runtime::default(),
            transfers: attachment_transfer::Runtime::default(),
            nearby: nearby::Runtime::default(),
            shutdown: Notify::new(),
        };
        if !locked {
            inner.load_session()?;
            inner.adopt_data_dir_at_open();
            inner.start_temporary_mode()?;
        }
        Ok(inner)
    }

    pub fn media_dir(&self) -> PathBuf {
        self.data_dir.join("media")
    }

    pub fn emit<T: Serialize>(&self, event: &str, payload: &T) {
        match serde_json::to_value(payload) {
            Ok(v) => self.events.emit(event, v),
            Err(e) => log::error!("cannot serialize event {event}: {e}"),
        }
    }

    pub fn session(&self) -> Result<Rc<Session>> {
        self.session
            .borrow()
            .clone()
            .ok_or_else(|| CoreError::new(ErrorCode::NotLoggedIn, "not logged in"))
    }

    pub fn me(&self) -> Result<String> {
        Ok(self.session()?.account.account_id.clone())
    }

    pub fn signal_store(&self) -> Result<SignalStore> {
        let s = self.session()?;
        Ok(SignalStore {
            db: self.db.clone(),
            identity: s.keys.identity,
            registration_id: s.registration_id,
            account_id: s.account.account_id.clone(),
            identity_conflicts: self.identity_conflicts.clone(),
        })
    }

    /// Restores the session persisted in the database, if any.
    fn load_session(&self) -> Result<()> {
        let db = self.db.borrow();
        let account: Option<AccountInfo> = db.kv_get_json("account")?;
        let token: Option<String> = db.kv_get_json("token")?;
        let secret = db.kv_get("account_secret")?;
        let reg: Option<u32> = db.kv_get_json("registration_id")?;
        if let (Some(mut account), Some(token), Some(secret), Some(reg)) = (account, token, secret, reg) {
            // An account made when the official server had its old address: same server, same
            // account, under the current address (so its codes and links match everyone's).
            if let Some(url) = crate::util::normalize_server_url(&account.server_url).filter(|u| *u != account.server_url) {
                log::info!("the account's server address is now {url}");
                account.server_url = url;
                db.kv_set_json("account", &account)?;
            }
            if !valid_device_id(account.device_id) {
                log::error!("stored session has an invalid device id ({}); a new login is needed", account.device_id);
                return Ok(());
            }
            let secret = AccountSecret(crate::crypto::key32(&secret)?);
            let keys = AccountKeys::derive(&secret)?;
            let api = ApiClient::new(&account.server_url, Some(token));
            *self.session.borrow_mut() = Some(Rc::new(Session { account, api, keys, registration_id: reg }));
        }
        Ok(())
    }

    /// Persists a new session and makes it current.
    fn set_session(&self, account: AccountInfo, token: String, secret: &AccountSecret, reg: u32) -> Result<()> {
        // The server chooses our device id; the protocol only has room for 1..=127, and a
        // value outside it would make every envelope handler fail (`local_address`).
        if !valid_device_id(account.device_id) {
            return Err(CoreError::invalid(format!("the server assigned an invalid device id ({})", account.device_id)));
        }
        {
            let db = self.db.borrow();
            db.kv_set_json("account", &account)?;
            db.kv_set_json("token", &token)?;
            db.kv_set("account_secret", &secret.0)?;
            db.kv_set_json("registration_id", &reg)?;
        }
        let keys = AccountKeys::derive(secret)?;
        let api = ApiClient::new(&account.server_url, Some(token));
        *self.session.borrow_mut() = Some(Rc::new(Session { account, api, keys, registration_id: reg }));
        Ok(())
    }

    /// Starts the WebSocket loop, the outbox worker and periodic maintenance.
    pub fn start_background(self: Rc<Self>) {
        self.stop_background();
        // Of this account's server, not of the one before.
        self.server_info_at.set(0);
        if let Err(e) = self.reset_stuck_downloads() {
            log::warn!("interrupted downloads: {e}");
        }
        if let Err(e) = self.reset_story_downloads() {
            log::warn!("interrupted story downloads: {e}");
        }
        let mut tasks = Vec::new();
        tasks.push(crate::platform::rt::spawn_local(self.clone().connection_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().outbox_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().expiry_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().scheduled_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().maintenance_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().vault_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().media_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().kt_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().view_once_loop()));
        self.resume_profile_key_rotation();
        tasks.push(crate::platform::rt::spawn_local(self.clone().group_call_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().notification_profile_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().conference_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().revocation_setup()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().assistant_loop()));
        tasks.push(crate::platform::rt::spawn_local(self.clone().local_backup_loop()));
        let me = self.clone();
        tasks.push(crate::platform::rt::spawn_local(async move {
            if let Err(e) = me.zk_setup().await {
                log::warn!("zkgroup setup: {e}");
            }
            if let Err(e) = me.sealed_setup().await {
                log::warn!("sealed sender setup: {e}");
            }
            if let Err(e) = me.operator_setup().await {
                log::warn!("operator keys setup: {e}");
            }
        }));
        *self.background.borrow_mut() = tasks;
    }

    /// Registers this device's remote-wipe secret with the server (crate::revocation), retrying
    /// while offline.
    async fn revocation_setup(self: Rc<Self>) {
        let mut wait = std::time::Duration::from_secs(30);
        loop {
            let api = match self.session() {
                Ok(s) => s.api.clone(),
                Err(_) => return,
            };
            match crate::revocation::ensure_registered(&self.data_dir, &api).await {
                Ok(()) => return,
                Err(e) => log::warn!("remote wipe setup: {e}"),
            }
            crate::platform::rt::sleep(wait).await;
            wait = (wait * 2).min(std::time::Duration::from_secs(3600));
        }
    }

    pub fn stop_background(&self) {
        for t in self.background.borrow_mut().drain(..) {
            t.abort();
        }
        self.assistant_stop();
        self.nearby_close_all("stopped");
        *self.ws_out.borrow_mut() = None;
    }

    /// Wipes all local data (after logout / device removal / account deletion).
    pub fn wipe_local(&self, reason: &str) -> Result<()> {
        self.stop_background();
        *self.session.borrow_mut() = None;
        self.ice_servers.borrow_mut().clear();
        self.group_devices.borrow_mut().clear();
        self.presence_watch.borrow_mut().clear();
        self.group_calls.borrow_mut().clear();
        self.transfers.clear();
        {
            // Swap in a throwaway DB so the file can be deleted.
            let mut db = self.db.borrow_mut();
            *db = Db::open_in_memory()?;
        }
        for f in ["chat.db", "chat.db-wal", "chat.db-shm"] {
            let _ = crate::platform::fs::remove_file(self.data_dir.join(f));
        }
        let _ = crate::platform::fs::remove_dir_all(self.media_dir());
        let _ = crate::platform::fs::remove_dir_all(self.data_dir.join("media-temp"));
        crate::revocation::forget(&self.data_dir);
        let _ = crate::platform::fs::remove_file(self.data_dir.join(backup::PURGE_FILE));
        crate::platform::fs::create_dir_all(self.media_dir())?;
        self.remove_lock_files();
        // Back to memory until the next login locks the data with the password.
        *self.db.borrow_mut() = Db::open_in_memory()?;
        self.set_conn_state(ConnState::Offline);
        self.emit("logged_out", &serde_json::json!({ "reason": reason }));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoEvents;
    impl EventSink for NoEvents {
        fn emit(&self, _: &str, _: serde_json::Value) {}
    }

    /// After shutdown the engine thread is gone: requests fail instead of hanging.
    #[test]
    fn shutdown_stops_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::start(CoreConfig {
            data_dir: dir.path().to_path_buf(),
            db_key: [5u8; 32],
            default_server_url: String::new(),
            platform: "test".into(),
            events: Arc::new(NoEvents),
        })
        .unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            assert!(core.run(|i| async move { Ok(i.locked.get()) }).await.is_ok());
            let other = core.clone();
            core.shutdown().await;
            other.shutdown().await;
            assert!(other.run(|_| async move { Ok(()) }).await.is_err());
        });
    }
}
