//! The threads that run what the Dart side asks for, in place of flutter_rust_bridge's default
//! handler (`frb_generated.rs`, section "executor", names this one; a regenerated file that goes
//! back to the default does not compile, see the end of this file).
//!
//! The default handler is built by the first call into Rust. It starts one thread per processor
//! core for ordinary calls and as many again for a multi-thread tokio runtime, and it panics
//! when the system refuses one of them. That happens outside the bridge's own panic guard, in a
//! function called from Dart, where a panic cannot unwind: the whole app is aborted.
//!
//! Here building the handler starts nothing. The threads are started by the first call that needs
//! them, inside the guard, so that a refusal reaches Dart as the error of that call, and the next
//! call tries again:
//!
//! - async calls ([`invoke`](crate::api::core::invoke)) run on [`LANES`] threads, each with a
//!   single-thread tokio runtime. Not one multi-thread runtime: tokio panics when a worker
//!   cannot be started, and then waits forever for the workers that could. The work itself is
//!   the core's, which has its own thread (chat-core engine/mod.rs); these mostly wait for it.
//! - ordinary calls (`events` and `start_core`, once each at app start) get a thread of their own
//!   for as long as they last.

use std::future::{pending, Future};
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};

use flutter_rust_bridge::handler::{NoOpErrorListener, SimpleExecutor, SimpleHandler};
use flutter_rust_bridge::{BaseAsyncRuntime, BaseThreadPool, JoinHandle};
use tokio::runtime::{Builder, Handle};

/// Threads for async calls.
const LANES: usize = 3;

/// Threads one lane may add for blocking work (looking up a server's address).
const LANE_BLOCKING_THREADS: usize = 4;

type BridgeHandler = SimpleHandler<SimpleExecutor<NoOpErrorListener, CallThreads, Lanes>, NoOpErrorListener>;

pub static FLUTTER_RUST_BRIDGE_HANDLER: LazyLock<BridgeHandler> =
    LazyLock::new(|| SimpleHandler::new(SimpleExecutor::new(NoOpErrorListener, CallThreads, Lanes::default()), NoOpErrorListener));

/// A thread for each ordinary call. Panics (for the bridge's guard, which reports it to Dart) when
/// the system has none to give.
pub struct CallThreads;

impl BaseThreadPool for CallThreads {
    fn execute<F>(&self, job: F)
    where
        F: FnOnce() + Send + 'static,
    {
        if let Err(e) = std::thread::Builder::new().name("bridge-call".into()).spawn(job) {
            panic!("no thread for the call: {e}");
        }
    }
}

/// The threads of the async calls, which take turns.
#[derive(Default)]
pub struct Lanes {
    started: Mutex<Vec<Handle>>,
    next: AtomicUsize,
}

impl Lanes {
    /// The lane of the next call. The first call starts them; fewer than [`LANES`] do when the
    /// system refuses the rest, and an error when it refuses all.
    fn lane(&self, start: impl Fn(usize) -> io::Result<Handle>) -> io::Result<Handle> {
        let mut lanes = self.started.lock().unwrap_or_else(|e| e.into_inner());
        if lanes.is_empty() {
            for n in 0..LANES {
                match start(n) {
                    Ok(lane) => lanes.push(lane),
                    Err(e) if lanes.is_empty() => return Err(e),
                    Err(_) => break,
                }
            }
        }
        Ok(lanes[self.next.fetch_add(1, Ordering::Relaxed) % lanes.len()].clone())
    }
}

fn start_lane(n: usize) -> io::Result<Handle> {
    let rt = Builder::new_current_thread().enable_all().max_blocking_threads(LANE_BLOCKING_THREADS).build()?;
    let handle = rt.handle().clone();
    std::thread::Builder::new().name(format!("bridge-{n}")).spawn(move || rt.block_on(pending::<()>()))?;
    Ok(handle)
}

impl BaseAsyncRuntime for Lanes {
    fn spawn<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        match self.lane(start_lane) {
            Ok(lane) => lane.spawn(future),
            Err(e) => panic!("no thread for the calls to the core: {e}"),
        }
    }
}

/// The generated code uses this handler.
const _: fn() -> &'static LazyLock<BridgeHandler> = || &crate::frb_generated::FLUTTER_RUST_BRIDGE_HANDLER;

#[cfg(test)]
mod tests {
    use super::*;

    fn refused() -> io::Error {
        io::Error::from(io::ErrorKind::WouldBlock)
    }

    #[test]
    fn calls_run_on_a_few_threads() {
        let lanes = Lanes::default();
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..50 {
            let tx = tx.clone();
            lanes.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                tx.send(std::thread::current().name().map(str::to_string)).unwrap();
            });
        }
        drop(tx);
        let names: std::collections::BTreeSet<_> = rx.iter().flatten().collect();
        assert_eq!(names.into_iter().collect::<Vec<_>>(), ["bridge-0", "bridge-1", "bridge-2"]);
    }

    #[test]
    fn a_refused_thread_is_an_error_and_tried_again() {
        let lanes = Lanes::default();
        assert!(lanes.lane(|_| Err(refused())).is_err());
        // Some threads are enough.
        assert!(lanes.lane(|n| if n == 0 { start_lane(n) } else { Err(refused()) }).is_ok());
        assert_eq!(lanes.started.lock().unwrap().len(), 1);
        assert!(lanes.lane(|_| Err(refused())).is_ok(), "nothing more is started");
    }

    #[test]
    fn a_call_that_panics_leaves_the_others() {
        let lanes = Lanes::default();
        let (tx, rx) = std::sync::mpsc::channel();
        for n in 0..2 * LANES {
            let tx = tx.clone();
            lanes.spawn(async move {
                if n < LANES {
                    panic!("one call");
                }
                tx.send(n).unwrap();
            });
        }
        drop(tx);
        assert_eq!(rx.iter().count(), LANES);
    }
}
