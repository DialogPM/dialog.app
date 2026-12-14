//! Tasks and timers on the browser's event loop (the core runs in a dedicated Web Worker).

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::future::{AbortHandle, Abortable};
use tokio::sync::oneshot;

pub use web_time::Instant;

/// A spawned task that was aborted before it finished.
#[derive(Debug)]
pub struct JoinError;

impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("task cancelled")
    }
}

impl std::error::Error for JoinError {}

/// Handle of a task started with [`spawn_local`]: await it for its result, or abort it.
pub struct JoinHandle<T> {
    rx: oneshot::Receiver<T>,
    abort: AbortHandle,
}

impl<T> JoinHandle<T> {
    pub fn abort(&self) {
        self.abort.abort();
    }

    pub fn is_finished(&self) -> bool {
        self.abort.is_aborted() || self.rx.is_terminated()
    }
}

impl<T> Future for JoinHandle<T> {
    type Output = Result<T, JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.rx).poll(cx).map(|r| r.map_err(|_| JoinError))
    }
}

/// Runs a future on the worker's event loop.
pub fn spawn_local<F>(f: F) -> JoinHandle<F::Output>
where
    F: Future + 'static,
    F::Output: 'static,
{
    let (tx, rx) = oneshot::channel();
    let (abort, reg) = AbortHandle::new_pair();
    wasm_bindgen_futures::spawn_local(async move {
        if let Ok(v) = Abortable::new(f, reg).await {
            let _ = tx.send(v);
        }
    });
    JoinHandle { rx, abort }
}

/// There is only one thread: same as [`spawn_local`].
pub fn spawn<F>(f: F) -> JoinHandle<F::Output>
where
    F: Future + 'static,
    F::Output: 'static,
{
    spawn_local(f)
}

/// There are no threads to move CPU-bound work to: it runs right here, in the worker (the
/// page stays responsive; the core's other tasks wait meanwhile).
pub fn spawn_blocking<F, R>(f: F) -> std::future::Ready<Result<R, JoinError>>
where
    F: FnOnce() -> R,
{
    std::future::ready(Ok(f()))
}

/// `setTimeout` takes a 32-bit millisecond delay: longer waits are made of several.
const MAX_STEP: Duration = Duration::from_secs(24 * 3600);

pub async fn sleep(d: Duration) {
    let mut left = d;
    loop {
        let step = left.min(MAX_STEP);
        gloo_timers::future::sleep(step).await;
        left -= step;
        if left.is_zero() {
            return;
        }
    }
}

pub async fn sleep_until(deadline: Instant) {
    sleep(deadline.saturating_duration_since(Instant::now())).await
}

/// The time given to [`timeout`] ran out.
#[derive(Debug)]
pub struct Elapsed;

impl fmt::Display for Elapsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("deadline has elapsed")
    }
}

impl std::error::Error for Elapsed {}

pub async fn timeout<F: Future>(d: Duration, f: F) -> Result<F::Output, Elapsed> {
    tokio::select! {
        v = f => Ok(v),
        _ = sleep(d) => Err(Elapsed),
    }
}
