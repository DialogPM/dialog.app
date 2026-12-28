//! What differs between the native builds (desktop, mobile) and the browser (wasm32).
//!
//! The core is written against this module instead of tokio's runtime, `std::fs` and the
//! clock directly:
//! - `rt`: spawning tasks, timers, blocking work. Native: tokio's current-thread runtime and
//!   `LocalSet` (engine/mod.rs), unchanged. Browser: the page's event loop
//!   (wasm-bindgen-futures) and `setTimeout`; there are no threads, so "blocking" work runs in
//!   place (the core runs in a Web Worker, never on the page's thread).
//! - `time::now`: the wall clock. `SystemTime::now()` panics on wasm32-unknown-unknown.
//! - `fs` / `afs`: files (sync / async). Native: `std::fs` / `tokio::fs`. Browser: a SQLite
//!   database on the Origin Private File System holding the core's files (web/fs.rs).
//!
//! Native builds re-export what they used before, except that the files the core writes for
//! itself are readable by their owner only (`fs::write`, `restrict_to_owner`).

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::*;

#[cfg(target_arch = "wasm32")]
pub mod web;
#[cfg(target_arch = "wasm32")]
pub use web::{afs, fs, http, rt, time};

/// Makes an existing file readable and writable by its owner only, where the OS has file modes
/// (nothing to do elsewhere). By path, never through a descriptor: closing one on a database
/// SQLite has open would drop its locks. A file that is not there, or a file system without
/// modes, is not an error.
pub fn restrict_to_owner(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_cores_own_files_are_for_the_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state");
        let mode = || std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        super::fs::write(&p, b"one, longer").unwrap();
        assert_eq!(mode(), 0o600);
        // A file of an older version is tightened when it is written again.
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        super::fs::write(&p, b"two").unwrap();
        assert_eq!(mode(), 0o600);
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
    }
}
