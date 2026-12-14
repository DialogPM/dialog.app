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
//! Native builds only re-export what they used before: their behaviour does not change.

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::*;

#[cfg(target_arch = "wasm32")]
pub mod web;
#[cfg(target_arch = "wasm32")]
pub use web::{afs, fs, http, rt, time};
