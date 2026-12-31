//! What the host says about the device the core runs on.
//!
//! One thing so far: whether the device is short of memory (a cheap phone). The phone apps say
//! so before they start the core (mobile/rust/src/api/core.rs, command `set_low_memory`); every
//! other host leaves the default, a normal device. It changes how work is scheduled, never what
//! it computes: no key derivation gets cheaper because of it.

use std::sync::atomic::{AtomicBool, Ordering};

static LOW_MEMORY: AtomicBool = AtomicBool::new(false);

/// Threads for blocking work (decryption, thumbnails, password derivations) one core may have at
/// once on a device short of memory; more work waits its turn. Each such job holds its data in
/// memory, and none of them waits for another.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const LOW_MEMORY_BLOCKING_THREADS: usize = 8;

/// Says whether the device is short of memory. A core already running keeps its threads.
pub fn set_low_memory(on: bool) {
    LOW_MEMORY.store(on, Ordering::Relaxed);
}

pub fn low_memory() -> bool {
    LOW_MEMORY.load(Ordering::Relaxed)
}
