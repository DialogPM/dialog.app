//! The thread that recognizes. There is one, started by the first request; the recognizer adds a
//! few of its own (crate::cpu). Requests take turns, except that dictation goes first: a recording
//! being transcribed is put back and started again afterwards.
//!
//! The model is loaded by the request that needs it and freed when nothing was asked for a while
//! ([`IDLE`]), or at once when the device runs short of memory ([`Engine::unload`]).

use std::collections::{HashSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, TrySendError};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::probe::Speed;
use crate::{err, Result};

/// How long the model stays in memory after its last use.
const IDLE: Duration = Duration::from_secs(45);
/// A dictation that gets no sound for this long is over: the app forgot about it.
const SILENT_APP: Duration = Duration::from_secs(30);
/// Pieces of sound that may wait for a dictation (about 30 s of them).
const WAITING: usize = 300;

/// What is written so far of a dictation: `done` no longer changes, `open` still may.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Live {
    pub done: String,
    pub open: String,
}

/// Told while a request runs; the id is the one the request came with.
pub trait Listener: Send + Sync + 'static {
    /// A recording is being transcribed: the text so far, and how much of it was heard (0 to 1).
    fn progress(&self, id: &str, text: &str, part: f64);
    fn dictation(&self, id: &str, live: &Live);
    /// The thread is about to recognize something (true), or is done with it. Called on that
    /// thread, which waits for the return: what else takes much memory or processor, translation,
    /// makes room here.
    fn working(&self, _on: bool) {}
}

/// Tells the listener for as long as one request is worked on, also when that panics.
struct Working<'a>(&'a dyn Listener);

impl<'a> Working<'a> {
    fn start(listener: &'a dyn Listener) -> Self {
        listener.working(true);
        Self(listener)
    }
}

impl Drop for Working<'_> {
    fn drop(&mut self) {
        self.0.working(false);
    }
}

enum Sound {
    Samples(Vec<f32>),
    Finish(oneshot::Sender<Result<String>>),
}

enum Job {
    Transcribe { id: String, dir: PathBuf, lang: String, recording: Arc<Vec<u8>>, reply: oneshot::Sender<Result<String>> },
    Dictate { id: String, dir: PathBuf, lang: String, sound: Receiver<Sound>, ready: oneshot::Sender<Result<()>> },
    Probe { dir: PathBuf, lang: String, reply: oneshot::Sender<Result<Speed>> },
    Wake,
}

#[derive(Default)]
struct Shared {
    /// Transcriptions no longer wanted.
    cancelled: Mutex<HashSet<String>>,
    /// Someone waits to dictate: a transcription makes room.
    dictate: AtomicBool,
    unload: AtomicBool,
}

pub struct Engine {
    listener: Arc<dyn Listener>,
    shared: Arc<Shared>,
    jobs: Mutex<Option<Sender<Job>>>,
    live: Mutex<Option<(String, SyncSender<Sound>)>>,
    threads: Option<usize>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

const GONE: &str = "cancelled: stopped";

impl Engine {
    /// Starts nothing yet.
    pub fn new(listener: Arc<dyn Listener>) -> Self {
        Self { listener, shared: Arc::default(), jobs: Mutex::default(), live: Mutex::default(), threads: None }
    }

    /// With this many threads, whatever the processor has: to measure on a computer what a phone does.
    pub fn with_threads(listener: Arc<dyn Listener>, threads: usize) -> Self {
        Self { threads: Some(threads), ..Self::new(listener) }
    }

    fn submit(&self, job: Job) -> Result<()> {
        let mut jobs = lock(&self.jobs);
        if jobs.is_none() {
            let (tx, rx) = mpsc::channel();
            let (listener, shared, threads) = (self.listener.clone(), self.shared.clone(), self.threads);
            let started = std::thread::Builder::new().name("voice-text".into()).stack_size(4 << 20).spawn(move || work(rx, listener, shared, threads));
            if let Err(e) = started {
                return err("internal", format!("no thread for speech recognition: {e}"));
            }
            *jobs = Some(tx);
        }
        if jobs.as_ref().is_some_and(|tx| tx.send(job).is_err()) {
            // Never expected: the thread survives a panic of the recognizer.
            *jobs = None;
            return err("internal", "speech recognition stopped");
        }
        Ok(())
    }

    /// The text of a recording. `lang` is a code of the app; `dir` holds the packs.
    pub async fn transcribe(&self, id: &str, dir: &Path, lang: &str, recording: Vec<u8>) -> Result<String> {
        lock(&self.shared.cancelled).remove(id);
        let (reply, answer) = oneshot::channel();
        self.submit(Job::Transcribe { id: id.into(), dir: dir.into(), lang: lang.into(), recording: Arc::new(recording), reply })?;
        answer.await.unwrap_or_else(|_| Err(GONE.into()))
    }

    /// Stops a transcription, also one that waits for its turn.
    pub fn cancel(&self, id: &str) {
        lock(&self.shared.cancelled).insert(id.into());
        self.wake();
    }

    /// Starts listening; returns once the model is ready. Sound may be sent before that. A
    /// dictation still open is dropped.
    pub async fn dictate(&self, id: &str, dir: &Path, lang: &str) -> Result<()> {
        let (tx, sound) = mpsc::sync_channel(WAITING);
        *lock(&self.live) = Some((id.into(), tx));
        self.shared.dictate.store(true, Ordering::SeqCst);
        let (ready, answer) = oneshot::channel();
        self.submit(Job::Dictate { id: id.into(), dir: dir.into(), lang: lang.into(), sound, ready })?;
        answer.await.unwrap_or_else(|_| Err(GONE.into()))
    }

    /// The next piece of 16 kHz sound of a dictation.
    pub fn hear(&self, id: &str, samples: Vec<f32>) -> Result<()> {
        match lock(&self.live).as_ref() {
            Some((live, tx)) if live == id => match tx.try_send(Sound::Samples(samples)) {
                Ok(()) => Ok(()),
                Err(TrySendError::Full(_)) => err("too_slow", "this device does not keep up"),
                Err(TrySendError::Disconnected(_)) => Err(GONE.into()),
            },
            _ => Err(GONE.into()),
        }
    }

    /// Ends a dictation; the whole text, in its final form.
    pub async fn finish(&self, id: &str) -> Result<String> {
        let Some(tx) = self.take_live(id) else { return Err(GONE.into()) };
        let (reply, answer) = oneshot::channel();
        match tx.try_send(Sound::Finish(reply)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => return err("too_slow", "this device does not keep up"),
            Err(TrySendError::Disconnected(_)) => return Err(GONE.into()),
        }
        answer.await.unwrap_or_else(|_| Err(GONE.into()))
    }

    /// Ends a dictation without a result.
    pub fn drop_dictation(&self, id: &str) {
        self.take_live(id);
    }

    fn take_live(&self, id: &str) -> Option<SyncSender<Sound>> {
        let mut live = lock(&self.live);
        if live.as_ref().is_some_and(|(l, _)| l == id) { live.take().map(|(_, tx)| tx) } else { None }
    }

    /// How fast this device is with a language that is on it (crate::probe).
    pub async fn probe(&self, dir: &Path, lang: &str) -> Result<Speed> {
        let (reply, answer) = oneshot::channel();
        self.submit(Job::Probe { dir: dir.into(), lang: lang.into(), reply })?;
        answer.await.unwrap_or_else(|_| Err(GONE.into()))
    }

    /// Frees the model, after what is running.
    pub fn unload(&self) {
        self.shared.unload.store(true, Ordering::SeqCst);
        self.wake();
    }

    /// Makes a thread that waits look at what changed. One that never started has nothing to do.
    fn wake(&self) {
        if let Some(tx) = lock(&self.jobs).as_ref() {
            let _ = tx.send(Job::Wake);
        }
    }
}

struct Loaded {
    pack: PathBuf,
    model: Model,
}

/// The model for a language, loaded unless it already is; and the language's code inside it.
fn ready<'a>(loaded: &'a mut Option<Loaded>, threads: usize, dir: &Path, lang: &str) -> Result<(&'a Model, &'static str)> {
    let paths = crate::packs::paths(dir, lang)?;
    if loaded.as_ref().is_none_or(|l| l.pack != paths.pack) {
        // The old one goes first: never two in memory.
        *loaded = None;
        let model = Model::load(&paths, threads)?;
        *loaded = Some(Loaded { pack: paths.pack, model });
    }
    Ok((&loaded.as_ref().expect("just loaded").model, paths.model_lang))
}

fn work(jobs: Receiver<Job>, listener: Arc<dyn Listener>, shared: Arc<Shared>, threads: Option<usize>) {
    let suited = crate::cpu::prepare_thread();
    let threads = threads.unwrap_or(suited);
    let mut loaded: Option<Loaded> = None;
    let mut queue: VecDeque<Job> = VecDeque::new();
    loop {
        loop {
            match jobs.try_recv() {
                Ok(job) => queue.push_back(job),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        if shared.unload.swap(false, Ordering::SeqCst) {
            loaded = None;
        }
        let first = queue.iter().position(|j| matches!(j, Job::Dictate { .. })).unwrap_or(0);
        let Some(job) = queue.remove(first) else {
            let next = if loaded.is_some() { jobs.recv_timeout(IDLE) } else { jobs.recv().map_err(|_| RecvTimeoutError::Disconnected) };
            match next {
                Ok(job) => queue.push_back(job),
                Err(RecvTimeoutError::Timeout) => loaded = None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
            continue;
        };
        // The recognizer reads files from outside; if it panics, that request fails (its reply is
        // dropped) and the next one starts with a model loaded again.
        let working = (!matches!(job, Job::Wake)).then(|| Working::start(&*listener));
        let done = catch_unwind(AssertUnwindSafe(|| run(job, &mut loaded, threads, &*listener, &shared)));
        drop(working);
        match done {
            Ok(Some(again)) => queue.push_front(again),
            Ok(None) => {}
            Err(_) => {
                log::error!("speech recognition panicked");
                loaded = None;
            }
        }
    }
}

/// Does one job; returns it when it has to be done again later.
fn run(job: Job, loaded: &mut Option<Loaded>, threads: usize, listener: &dyn Listener, shared: &Shared) -> Option<Job> {
    match job {
        Job::Wake => {}
        Job::Probe { dir, lang, reply } => {
            let _ = reply.send(ready(loaded, threads, &dir, &lang).and_then(|(m, lang)| m.probe(lang)));
        }
        Job::Transcribe { id, dir, lang, recording, reply } => {
            let cancelled = || lock(&shared.cancelled).contains(&id);
            let mut make_room = false;
            let result = if cancelled() {
                Err(GONE.into())
            } else {
                ready(loaded, threads, &dir, &lang).and_then(|(m, lang)| {
                    m.transcribe(lang, recording.clone(), |text, part| {
                        listener.progress(&id, text, part);
                        make_room = shared.dictate.load(Ordering::SeqCst);
                        !make_room && !cancelled()
                    })
                })
            };
            match result {
                Ok(None) if make_room && !cancelled() => return Some(Job::Transcribe { id, dir, lang, recording, reply }),
                Ok(None) => drop(reply),
                Ok(Some(text)) => drop(reply.send(Ok(text))),
                Err(e) => drop(reply.send(Err(e))),
            }
            lock(&shared.cancelled).remove(&id);
        }
        Job::Dictate { id, dir, lang, sound, ready: tell_ready } => {
            shared.dictate.store(false, Ordering::SeqCst);
            match ready(loaded, threads, &dir, &lang) {
                Ok((m, lang)) => {
                    let _ = tell_ready.send(Ok(()));
                    if let Err(e) = m.dictate(lang, &sound, |live| listener.dictation(&id, live)) {
                        log::warn!("dictation: {e}");
                    }
                }
                Err(e) => drop(tell_ready.send(Err(e))),
            }
        }
    }
    None
}

#[cfg(target_pointer_width = "64")]
use recognizer::Model;

/// The recognizer behind the few calls the thread needs.
#[cfg(target_pointer_width = "64")]
mod recognizer {
    use std::time::Instant;

    use tinyasr::{Event, Models, Options, Session, Transcription, Word, DEFAULT_BEAM};

    use super::*;
    use crate::audio::{self, RATE};
    use crate::cpu::thread_seconds;
    use crate::packs::Paths;
    use crate::probe::{self, Kind};

    pub struct Model(Models);

    /// The recording, kept by the job as well, in case it has to start again.
    struct Bytes(Arc<Vec<u8>>);

    impl AsRef<[u8]> for Bytes {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }

    pub(super) fn append(text: &mut String, words: &[Word]) {
        for w in words {
            if w.text.starts_with('\n') {
                text.truncate(text.trim_end().len());
            } else if !w.join && !text.is_empty() && !text.ends_with('\n') {
                text.push(' ');
            }
            text.push_str(&w.text);
        }
    }

    impl Model {
        pub fn load(paths: &Paths, threads: usize) -> Result<Self> {
            let load = || {
                let mut m = Models::load_file(&paths.pack, &paths.vad)?;
                m.set_para_file(Some(&paths.paragraphs))?;
                m.set_threads(threads);
                Ok(Self(m))
            };
            load().or_else(|e: &str| err("bad_pack", e))
        }

        /// The full pass over a recording. `go_on` gets the text so far and the part heard, and says
        /// whether to continue; None when it did not.
        pub fn transcribe(&self, lang: &str, recording: Arc<Vec<u8>>, mut go_on: impl FnMut(&str, f64) -> bool) -> Result<Option<String>> {
            let mut t = Transcription::new(&self.0, lang, DEFAULT_BEAM).or_else(|e| err("bad_pack", e))?;
            let mut text = String::new();
            let mut wanted = true;
            audio::decode(Bytes(recording), |samples, seconds| {
                t.push(samples);
                // A second at a time: the recognizer looks at all it has on every call.
                if t.duration() - t.position() < 1.0 {
                    return true;
                }
                while let Some(words) = t.next() {
                    append(&mut text, &words);
                    let part = seconds.map_or(0.0, |s| t.position() as f64 / s);
                    wanted = go_on(text.trim(), part.clamp(0.0, 1.0));
                    if !wanted {
                        return false;
                    }
                }
                true
            })?;
            if !wanted {
                return Ok(None);
            }
            t.finish();
            while let Some(words) = t.next() {
                append(&mut text, &words);
                if !go_on(text.trim(), (t.position() / t.duration().max(0.1)).clamp(0.0, 1.0) as f64) {
                    return Ok(None);
                }
            }
            Ok(Some(text.trim().to_string()))
        }

        /// Listens until told to finish, or until nobody sends sound any more.
        pub(super) fn dictate(&self, lang: &str, sound: &Receiver<Sound>, tell: impl Fn(&Live)) -> Result<()> {
            let mut s = self.session(lang)?;
            let mut live = Live::default();
            loop {
                let (mut samples, mut finish) = match sound.recv_timeout(SILENT_APP) {
                    Ok(Sound::Samples(v)) => (v, None),
                    Ok(Sound::Finish(reply)) => (Vec::new(), Some(reply)),
                    Err(_) => return Ok(()),
                };
                // What came in meanwhile goes along, so that it catches up.
                while finish.is_none() && samples.len() < RATE as usize {
                    match sound.try_recv() {
                        Ok(Sound::Samples(v)) => samples.extend(v),
                        Ok(Sound::Finish(reply)) => finish = Some(reply),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => return Ok(()),
                    }
                }
                let before = live.clone();
                apply(&mut live, s.push(&samples));
                if let Some(reply) = finish {
                    apply(&mut live, s.finish());
                    let _ = reply.send(Ok(live.done.trim().to_string()));
                    return Ok(());
                }
                if live != before {
                    tell(&live);
                }
            }
        }

        fn session(&self, lang: &str) -> Result<Session<'_>> {
            let start = Instant::now();
            // "low_cpu" does with a good third less work for hardly a word of difference; on a phone
            // that is battery and heat.
            let options = Options { clock: Some(Box::new(move || start.elapsed().as_secs_f64())), low_cpu: true, ..Default::default() };
            Session::new(&self.0, lang, options).or_else(|e| err("bad_pack", e))
        }

        /// Times the work of this thread, which has a part in every step of the recognizer.
        pub fn probe(&self, lang: &str) -> Result<Speed> {
            probe::measure(|kind, x| {
                let (clock, start) = (Instant::now(), thread_seconds());
                match kind {
                    Kind::Full => {
                        let mut t = Transcription::new(&self.0, lang, DEFAULT_BEAM).or_else(|e| err("bad_pack", e))?;
                        t.push(x);
                        t.finish();
                        while t.next().is_some() {}
                    }
                    Kind::Live => {
                        let mut s = self.session(lang)?;
                        for piece in x.chunks(RATE as usize / 10) {
                            s.push(piece);
                        }
                        s.finish();
                    }
                }
                let worked = thread_seconds() - start;
                log::info!("speech recognition: {kind:?}, {} s of speech: {worked:.2} s of work in {:.2} s", x.len() / RATE as usize, clock.elapsed().as_secs_f64());
                Ok(worked)
            })
        }
    }

    pub(super) fn apply(live: &mut Live, events: Vec<Event>) {
        for e in events {
            match e {
                Event::Commit(words) => append(&mut live.done, &words),
                Event::Replace(words) => {
                    live.done.clear();
                    append(&mut live.done, &words);
                }
                Event::Partial { open, tail } => {
                    live.open.clear();
                    append(&mut live.open, &open);
                    append(&mut live.open, &tail);
                }
                Event::Eou { .. } => {}
            }
        }
    }
}

/// 32-bit phones: the app never offers the feature there (crate::cpu::missing).
#[cfg(not(target_pointer_width = "64"))]
struct Model;

#[cfg(not(target_pointer_width = "64"))]
#[allow(clippy::unused_self)]
impl Model {
    fn load(_: &crate::packs::Paths, _: usize) -> Result<Self> {
        err("unsupported_device", "speech recognition needs a 64-bit processor")
    }
    fn transcribe(&self, _: &str, _: Arc<Vec<u8>>, _: impl FnMut(&str, f64) -> bool) -> Result<Option<String>> {
        Ok(None)
    }
    fn dictate(&self, _: &str, _: &Receiver<Sound>, _: impl Fn(&Live)) -> Result<()> {
        Ok(())
    }
    fn probe(&self, _: &str) -> Result<Speed> {
        err("unsupported_device", "speech recognition needs a 64-bit processor")
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::recognizer::{append, apply};
    use super::*;
    use tinyasr::{Event, Word};

    struct Quiet;
    impl Listener for Quiet {
        fn progress(&self, _: &str, _: &str, _: f64) {}
        fn dictation(&self, _: &str, _: &Live) {}
    }

    fn word(text: &str, join: bool) -> Word {
        Word { text: text.into(), start: 0.0, end: 0.0, join }
    }

    #[test]
    fn words_become_text() {
        let mut t = String::new();
        append(&mut t, &[word("Bună", false), word("ziua.", false), word("\n\n", false), word("你", false), word("好", true)]);
        assert_eq!(t, "Bună ziua.\n\n你好");
    }

    #[test]
    fn dictation_keeps_final_words_and_replaces_open_ones() {
        let mut live = Live::default();
        apply(&mut live, vec![Event::Partial { open: vec![word("Ne", false)], tail: vec![word("vedem", false)] }]);
        assert_eq!((live.done.as_str(), live.open.as_str()), ("", "Ne vedem"));
        apply(&mut live, vec![Event::Commit(vec![word("Ne", false), word("vedem.", false)]), Event::Partial { open: vec![], tail: vec![] }]);
        assert_eq!((live.done.as_str(), live.open.as_str()), ("Ne vedem.", ""));
        apply(&mut live, vec![Event::Replace(vec![word("Ne", false), word("vedem!", false)])]);
        assert_eq!(live.done, "Ne vedem!");
    }

    #[tokio::test]
    async fn without_a_pack_every_request_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let e = Engine::new(Arc::new(Quiet));
        for r in [
            e.transcribe("1", dir.path(), "ro", vec![1, 2, 3]).await.map(drop),
            e.dictate("2", dir.path(), "ro").await,
            e.probe(dir.path(), "xx").await.map(drop),
        ] {
            assert!(r.unwrap_err().starts_with("no_pack: "));
        }
        assert!(e.hear("other", vec![]).unwrap_err().starts_with("cancelled: "));
        assert!(e.finish("other").await.is_err());
        e.unload();
    }

    #[tokio::test]
    async fn others_are_told_while_something_is_worked_on() {
        #[derive(Default)]
        struct Told(Mutex<Vec<bool>>);
        impl Listener for Told {
            fn progress(&self, _: &str, _: &str, _: f64) {}
            fn dictation(&self, _: &str, _: &Live) {}
            fn working(&self, on: bool) {
                self.0.lock().unwrap().push(on);
            }
        }
        let (dir, told) = (tempfile::tempdir().unwrap(), Arc::new(Told::default()));
        let e = Engine::new(told.clone());
        for _ in 0..2 {
            e.unload();
            let _ = e.transcribe("1", dir.path(), "ro", vec![]).await;
        }
        // The last "done" may still be on its way; waking the thread is not work.
        assert_eq!(told.0.lock().unwrap()[..3], [true, false, true]);
    }

    #[tokio::test]
    async fn a_damaged_pack_is_an_error_not_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        for f in ["ro-sq.tzf", crate::packs::VAD.name, crate::packs::PARAGRAPHS.name] {
            std::fs::write(dir.path().join(f), [7u8; 4000]).unwrap();
        }
        let e = Engine::new(Arc::new(Quiet));
        let r = e.transcribe("1", dir.path(), "ro", vec![1, 2, 3]).await.unwrap_err();
        assert!(r.starts_with("bad_pack: ") || r.starts_with("cancelled: "), "{r}");
        // The thread is still there.
        assert!(e.transcribe("1", dir.path(), "xx", vec![]).await.unwrap_err().starts_with("no_pack: "));
    }
}
