//! The operating system's secret store, as the host application gives it to the core.
//!
//! Used for one thing only: the database key saved by "remember the password on this device"
//! (engine/local_lock.rs). Everything else stays derived from the account password, and a
//! profile that never turns the option on writes nothing here.
//!
//! The hosts implement it: the desktop app with the system keyring (macOS Keychain, Windows
//! Credential Manager, the Secret Service on Linux; app/src-tauri/src/keystore.rs), the mobile
//! app with the iOS Keychain and the Android Keystore (mobile/lib/services/secret_store.dart,
//! reached through mobile/rust/src/secrets.rs). A host without one passes `None`: the option
//! then cannot be turned on, the key is never written in clear instead.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

/// Named secrets kept by the operating system for this app and this user. Errors are plain
/// messages for the log ("no keyring service", "access denied").
#[async_trait]
pub trait SecretStore: Send + Sync + 'static {
    /// Saves `secret` under `name`, replacing an earlier value.
    async fn set(&self, name: &str, secret: &str) -> Result<(), String>;
    /// The secret saved under `name`; `Ok(None)` when the store works and has no such entry.
    async fn get(&self, name: &str) -> Result<Option<String>, String>;
    /// Deletes the entry; a missing entry is not an error.
    async fn delete(&self, name: &str) -> Result<(), String>;
}

pub type Secrets = Option<Arc<dyn SecretStore>>;

/// Deletes an entry without waiting for it (callers that are not async: wiping a profile).
/// A failure leaves an entry that opens nothing, since the data it was for is gone.
pub fn delete_in_background(store: &Arc<dyn SecretStore>, name: String) {
    let store = store.clone();
    #[cfg(target_arch = "wasm32")]
    {
        crate::platform::rt::spawn_local(async move {
            if let Err(e) = store.delete(&name).await {
                log::warn!("could not delete a saved key from the secret store: {e}");
            }
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let spawned = std::thread::Builder::new().name("secret-delete".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            if let Err(e) = rt.block_on(store.delete(&name)) {
                log::warn!("could not delete a saved key from the system's secret store: {e}");
            }
        });
        if let Err(e) = spawned {
            log::warn!("could not delete a saved key from the system's secret store: {e}");
        }
    }
}

/// A store in memory, for tests (also of the host applications). `fail` makes every call
/// answer like a system without a keyring service.
#[derive(Default)]
pub struct MemorySecrets {
    entries: Mutex<HashMap<String, String>>,
    pub fail: std::sync::atomic::AtomicBool,
}

impl MemorySecrets {
    pub fn snapshot(&self) -> HashMap<String, String> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn check(&self) -> Result<(), String> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("no secret store".into());
        }
        Ok(())
    }
}

#[async_trait]
impl SecretStore for MemorySecrets {
    async fn set(&self, name: &str, secret: &str) -> Result<(), String> {
        self.check()?;
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).insert(name.into(), secret.into());
        Ok(())
    }

    async fn get(&self, name: &str) -> Result<Option<String>, String> {
        self.check()?;
        Ok(self.entries.lock().unwrap_or_else(|e| e.into_inner()).get(name).cloned())
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        self.check()?;
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).remove(name);
        Ok(())
    }
}
