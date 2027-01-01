//! The thread that translates. There is one, started by the first request, and requests take
//! turns.
//!
//! The models are loaded by the request that needs them, two at most (a language through English),
//! and freed when nothing was asked for a while ([`IDLE`]), or at once when the device runs short
//! of memory ([`Engine::unload`]).
//!
//! It never works at the same time as speech recognition: that one holds it meanwhile
//! ([`Engine::hold`]), which also frees the models.

use std::collections::HashSet;
use std::ops::Range;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::message::{self, Translated};
use crate::packs::{self, Model};
use crate::{err, probe, Result};

/// How long the models stay in memory after their last use.
const IDLE: Duration = Duration::from_secs(45);
/// Requests that may wait. The app sends one at a time for what it translates by itself.
const WAITING: usize = 32;
const MAX_LOADED: usize = 2;

const GONE: &str = "cancelled: stopped";

enum Job {
    Translate { id: String, dir: PathBuf, from: String, to: String, text: String, mentions: Vec<Range<usize>>, reply: oneshot::Sender<Result<Translated>> },
    Probe { dir: PathBuf, from: String, to: String, reply: oneshot::Sender<Result<f64>> },
    Wake,
}

/// Who may work: the translator between two calls of `step`, or whoever holds it.
#[derive(Default)]
struct Turn {
    held: bool,
    working: bool,
}

#[derive(Default)]
struct Shared {
    /// Translations asked for and not finished; the others cannot be cancelled.
    open: Mutex<HashSet<String>>,
    cancelled: Mutex<HashSet<String>>,
    unload: AtomicBool,
    turn: Mutex<Turn>,
    turned: Condvar,
}

/// What this thread needs of the device: its priority and cores, and a clock of its own work, in
/// seconds. The same as for speech recognition (voice_text::cpu).
#[derive(Clone, Copy)]
pub struct Device {
    pub prepare_thread: fn(),
    pub thread_seconds: fn() -> f64,
}

pub struct Engine {
    device: Device,
    shared: Arc<Shared>,
    jobs: Mutex<Option<SyncSender<Job>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Engine {
    /// Starts nothing yet.
    pub fn new(device: Device) -> Self {
        Self { device, shared: Arc::default(), jobs: Mutex::default() }
    }

    fn submit(&self, job: Job) -> Result<()> {
        let mut jobs = lock(&self.jobs);
        if jobs.is_none() {
            let (tx, rx) = mpsc::sync_channel(WAITING);
            let (shared, device) = (self.shared.clone(), self.device);
            let started = std::thread::Builder::new().name("translate-text".into()).stack_size(4 << 20).spawn(move || work(&rx, &shared, device));
            if let Err(e) = started {
                return err("internal", format!("no thread for translation: {e}"));
            }
            *jobs = Some(tx);
        }
        let Some(tx) = jobs.as_ref() else { return err("internal", "translation stopped") };
        match tx.try_send(job) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => err("busy", "too many translations at once"),
            Err(TrySendError::Disconnected(_)) => {
                // Never expected: the thread survives a panic of the engine.
                *jobs = None;
                err("internal", "translation stopped")
            }
        }
    }

    /// Translates a message. `dir` holds the packs; `mentions` are places in the text, in bytes.
    #[allow(clippy::too_many_arguments)]
    pub async fn translate(&self, id: &str, dir: &Path, from: &str, to: &str, text: &str, mentions: Vec<Range<usize>>) -> Result<Translated> {
        if text.chars().count() > message::MAX_CHARS {
            return err("too_long", "the message is too long to translate here");
        }
        if !lock(&self.shared.open).insert(id.into()) {
            return err("busy", "this message is being translated");
        }
        let (reply, answer) = oneshot::channel();
        let job = Job::Translate { id: id.into(), dir: dir.into(), from: from.into(), to: to.into(), text: text.into(), mentions, reply };
        if let Err(e) = self.submit(job) {
            lock(&self.shared.open).remove(id);
            return Err(e);
        }
        // The reply is dropped when the engine failed on this text.
        answer.await.unwrap_or_else(|_| err("failed", "this text could not be translated"))
    }

    /// Stops a translation, also one that waits for its turn.
    pub fn cancel(&self, id: &str) {
        if lock(&self.shared.open).contains(id) {
            lock(&self.shared.cancelled).insert(id.into());
            let _turn = lock(&self.shared.turn);
            self.shared.turned.notify_all();
        }
    }

    /// The seconds of work [`probe::SENTENCE`] takes with a model that is on the device.
    pub async fn probe(&self, dir: &Path, from: &str, to: &str) -> Result<f64> {
        let (reply, answer) = oneshot::channel();
        self.submit(Job::Probe { dir: dir.into(), from: from.into(), to: to.into(), reply })?;
        answer.await.unwrap_or_else(|_| err("failed", "the check did not run"))
    }

    /// Frees the models, after what is running.
    pub fn unload(&self) {
        self.shared.unload.store(true, Ordering::SeqCst);
        // A full queue has something in it that will look at it.
        if let Some(tx) = lock(&self.jobs).as_ref() {
            let _ = tx.try_send(Job::Wake);
        }
    }

    /// While held (true) nothing is translated and no model is in memory; what was asked for
    /// waits. Holding returns when the sentence being translated is done.
    pub fn hold(&self, on: bool) {
        let mut turn = lock(&self.shared.turn);
        turn.held = on;
        if on {
            self.unload();
            while turn.working {
                turn = self.shared.turned.wait(turn).unwrap_or_else(|e| e.into_inner());
            }
        } else {
            self.shared.turned.notify_all();
        }
    }
}

struct Loaded {
    model: &'static Model,
    engine: fxtranslate::engine::Engine,
}

struct Worker<'a> {
    shared: &'a Shared,
    device: Device,
    loaded: Vec<Loaded>,
    /// Models whose files were read and compared with the table since the app started.
    verified: Vec<(PathBuf, &'static Model)>,
}

impl Worker<'_> {
    /// Runs one piece of work when nobody holds the thread. While somebody does, it waits without
    /// any model in memory.
    fn step<T>(&mut self, cancelled: &impl Fn() -> bool, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let mut turn = lock(&self.shared.turn);
        while turn.held && !cancelled() {
            self.loaded.clear();
            turn = self.shared.turned.wait(turn).unwrap_or_else(|e| e.into_inner());
        }
        if cancelled() {
            return Err(GONE.into());
        }
        turn.working = true;
        drop(turn);
        /// Says that the work is over, also when it panicked.
        struct Over<'a>(&'a Shared);
        impl Drop for Over<'_> {
            fn drop(&mut self) {
                lock(&self.0.turn).working = false;
                self.0.turned.notify_all();
            }
        }
        let _over = Over(self.shared);
        f(self)
    }

    /// One sentence with one model, which is loaded unless it already is. `legs` are the models
    /// this translation needs: the others make room.
    fn sentence(&mut self, legs: &[&'static Model], n: usize, dir: &Path, text: &str) -> Result<String> {
        let wanted = legs[n];
        if let Some(l) = self.loaded.iter().find(|l| std::ptr::eq(l.model, wanted)) {
            return Ok(l.engine.translate_long(text));
        }
        if self.loaded.len() >= MAX_LOADED {
            self.loaded.retain(|l| legs.iter().any(|m| std::ptr::eq(*m, l.model)));
        }
        if !self.verified.iter().any(|(d, m)| d == dir && std::ptr::eq(*m, wanted)) {
            wanted.verify(dir)?;
            self.verified.push((dir.to_path_buf(), wanted));
        }
        let [model, source, target] = wanted.paths(dir);
        let engine = fxtranslate::engine::Engine::load_mmapped(model, source, target).or_else(|e| err("bad_pack", e))?;
        self.loaded.push(Loaded { model: wanted, engine });
        Ok(self.loaded.last().expect("just loaded").engine.translate_long(text))
    }

    fn legs(from: &str, to: &str, dir: &Path) -> Result<Vec<&'static Model>> {
        let legs = packs::legs(from, to).map_or_else(|| err("no_pack", "there is no translation between these languages"), Ok)?;
        if legs.iter().all(|m| m.installed(dir)) { Ok(legs) } else { err("no_pack", "the language is not on this device") }
    }

    fn run(&mut self, job: Job) {
        match job {
            Job::Wake => {}
            Job::Translate { id, dir, from, to, text, mentions, reply } => {
                let shared = self.shared;
                let cancelled = || lock(&shared.cancelled).contains(&id);
                let result = Self::legs(&from, &to, &dir).and_then(|legs| {
                    message::translate(&text, &mentions, &to, |sentence| {
                        let mut s = sentence.to_string();
                        for n in 0..legs.len() {
                            s = self.step(&cancelled, |w| w.sentence(&legs, n, &dir, &s))?;
                        }
                        Ok(s)
                    })
                });
                let _ = reply.send(result);
            }
            Job::Probe { dir, from, to, reply } => {
                let clock = self.device.thread_seconds;
                let result = Self::legs(&from, &to, &dir).and_then(|legs| {
                    probe::measure(|| {
                        self.step(&|| false, |w| {
                            let start = clock();
                            w.sentence(&legs, 0, &dir, probe::SENTENCE)?;
                            Ok(clock() - start)
                        })
                    })
                });
                let _ = reply.send(result);
            }
        }
    }
}

fn work(jobs: &Receiver<Job>, shared: &Shared, device: Device) {
    (device.prepare_thread)();
    let mut w = Worker { shared, device, loaded: Vec::new(), verified: Vec::new() };
    loop {
        if shared.unload.swap(false, Ordering::SeqCst) {
            w.loaded.clear();
        }
        let next = if w.loaded.is_empty() { jobs.recv().map_err(|_| RecvTimeoutError::Disconnected) } else { jobs.recv_timeout(IDLE) };
        let job = match next {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => {
                w.loaded.clear();
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let id = if let Job::Translate { id, .. } = &job { Some(id.clone()) } else { None };
        // The engine reads files from outside; if it panics, that request fails (its reply is
        // dropped) and the next one starts with the models loaded again.
        if catch_unwind(AssertUnwindSafe(|| w.run(job))).is_err() {
            log::error!("translation panicked");
            w.loaded.clear();
        }
        if let Some(id) = id {
            lock(&shared.open).remove(&id);
            lock(&shared.cancelled).remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        Engine::new(Device { prepare_thread: || {}, thread_seconds: || 0.0 })
    }

    #[tokio::test]
    async fn without_the_language_every_request_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let e = engine();
        for (from, to) in [("en", "ro"), ("de", "ro"), ("xx", "ro"), ("sw", "en")] {
            assert!(e.translate("1", dir.path(), from, to, "hello", vec![]).await.unwrap_err().starts_with("no_pack: "));
            assert!(e.probe(dir.path(), from, to).await.unwrap_err().starts_with("no_pack: "));
        }
        let long = "a ".repeat(message::MAX_CHARS);
        assert!(e.translate("1", dir.path(), "en", "ro", &long, vec![]).await.unwrap_err().starts_with("too_long: "));
        e.cancel("nobody");
        e.unload();
    }

    #[tokio::test]
    async fn a_file_that_is_not_the_right_one_translates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let m = packs::legs("en", "ro").unwrap()[0];
        for (p, f) in m.paths(dir.path()).iter().zip([&m.files[0], &m.files[1], &m.files[1]]) {
            std::fs::File::create(p).unwrap().set_len(f.unpacked).unwrap();
        }
        assert_eq!(packs::pair_status(dir.path(), "en", "ro"), packs::Status::Installed);
        let e = engine();
        assert!(e.translate("1", dir.path(), "en", "ro", "hello", vec![]).await.unwrap_err().starts_with("damaged: "));
        // It is gone, so the app offers the download again.
        assert!(matches!(packs::pair_status(dir.path(), "en", "ro"), packs::Status::NeedsDownload { .. }));
    }
}
