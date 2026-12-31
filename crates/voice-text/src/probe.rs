//! Whether this device recognizes fast enough: a few seconds of made-up speech, timed. No recording
//! is needed for it: a buzz shaped like a row of syllables passes for a voice, and the work
//! depends on the length of the speech far more than on the words.

use crate::audio::RATE;

/// Times faster than the speech itself. The full pass has to be done soon after a long message is
/// opened; live dictation has to keep up with the speaker with room for the rest of the app.
pub const MIN_FULL: f64 = 3.0;
pub const MIN_LIVE: f64 = 2.0;

pub const SECONDS: usize = 8;

/// The speech of the first run, which is not counted: it pays for what only happens once (the model
/// read into memory, the threads started, the processor speeding up).
const WARM_UP: usize = 3;
/// Runs of each kind at most; the best one counts. Whatever else the device does can only slow one down.
const RUNS: usize = 3;
/// This many times over what is needed is clear at once: no further run.
const CLEARLY: f64 = 1.5;
/// Seconds of work after which nothing is repeated, so that a slow device is not kept busy for long.
const BUDGET: f64 = 20.0;

/// What is timed: the full pass over a recording, and dictation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Full,
    Live,
}

#[derive(Debug, Clone, Copy)]
pub struct Speed {
    pub full: f64,
    pub live: f64,
}

impl Speed {
    /// Voice messages can be transcribed.
    pub fn transcribes(&self) -> bool {
        self.full >= MIN_FULL
    }

    /// Dictation works as well, which asks more of the processor.
    pub fn dictates(&self) -> bool {
        self.transcribes() && self.live >= MIN_LIVE
    }
}

/// Measures both speeds. `run` recognizes the samples it is given and says how many seconds of
/// work that took.
pub fn measure<E>(mut run: impl FnMut(Kind, &[f32]) -> Result<f64, E>) -> Result<Speed, E> {
    let x = speech();
    for kind in [Kind::Full, Kind::Live] {
        run(kind, &x[..WARM_UP * RATE as usize])?;
    }
    let mut spent = 0.0;
    let mut best = |kind, needed: f64| {
        let mut best = 0.0f64;
        for n in 0..RUNS {
            if n > 0 && (best >= needed * CLEARLY || spent >= BUDGET) {
                break;
            }
            let took = run(kind, &x)?.max(1e-6);
            spent += took;
            best = best.max(SECONDS as f64 / took);
        }
        Ok(best)
    };
    Ok(Speed { full: best(Kind::Full, MIN_FULL)?, live: best(Kind::Live, MIN_LIVE)? })
}

/// Syllables of a hiss and a vowel, in a voice that rises and falls, with a pause in the middle.
pub fn speech() -> Vec<f32> {
    // The first three resonances of five vowels, in Hz.
    const VOWELS: [[f64; 3]; 5] = [[730.0, 1090.0, 2440.0], [270.0, 2290.0, 3010.0], [300.0, 870.0, 2240.0], [530.0, 1840.0, 2480.0], [570.0, 840.0, 2410.0]];
    let rate = RATE as f64;
    let syllable = rate * 0.2;
    let mut noise = 0x2545_F491u32;
    let mut state = [[0.0f64; 2]; 3];
    let (mut phase, mut out) = (0.0, Vec::with_capacity(SECONDS * RATE as usize));
    for n in 0..SECONDS * RATE as usize {
        let t = n as f64 / rate;
        let (k, within) = ((n as f64 / syllable) as usize, (n as f64 % syllable) / syllable);
        let pause = k % 20 >= 17;
        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        let hiss = noise as f64 / u32::MAX as f64 * 2.0 - 1.0;
        phase += (125.0 + 25.0 * (t * 1.7).sin()) / rate;
        let buzz = if phase >= 1.0 { phase -= 1.0; 1.0 } else { -0.01 };
        let source = if within < 0.2 { hiss * 0.12 } else { buzz + hiss * 0.02 };
        let vowel = VOWELS[(k * 7 + k / 5) % 5];
        let mut y = 0.0;
        for (i, (s, hz)) in state.iter_mut().zip(vowel).enumerate() {
            let r = (-std::f64::consts::PI * (60.0 + 40.0 * i as f64) / rate).exp();
            let v = source + 2.0 * r * (std::f64::consts::TAU * hz / rate).cos() * s[0] - r * r * s[1];
            *s = [v, s[0]];
            y += v / (1.0 + i as f64);
        }
        let loud = if pause { 0.0 } else { (std::f64::consts::PI * within).sin().sqrt() };
        out.push((y * loud) as f32);
    }
    let peak = out.iter().fold(1e-6f32, |m, v| m.max(v.abs()));
    out.iter_mut().for_each(|v| *v *= 0.5 / peak);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_speech_has_its_length_and_level() {
        let x = speech();
        assert_eq!(x.len(), SECONDS * RATE as usize);
        assert!(x.iter().all(|v| v.is_finite() && v.abs() <= 0.5));
    }

    #[test]
    fn transcription_needs_less_than_dictation() {
        let can = |full, live| (Speed { full, live }.transcribes(), Speed { full, live }.dictates());
        assert_eq!(can(3.0, 2.0), (true, true));
        assert_eq!(can(9.0, 1.9), (true, false));
        assert_eq!(can(2.9, 9.0), (false, false));
    }

    /// Runs that take the given times, warm-up included; what was measured and the runs made.
    fn timed(full: &[f64], live: &[f64]) -> (Speed, Vec<(Kind, usize)>) {
        let mut made = Vec::new();
        let speed = measure(|kind, x| {
            let n = made.iter().filter(|(k, _)| *k == kind).count();
            made.push((kind, x.len() / RATE as usize));
            Ok::<_, ()>(if kind == Kind::Full { full[n] } else { live[n] })
        });
        (speed.unwrap(), made)
    }

    #[test]
    fn the_first_run_is_not_counted_and_a_fast_phone_is_done_after_the_second() {
        let (speed, made) = timed(&[60.0, 0.5], &[60.0, 1.0]);
        assert_eq!((speed.full, speed.live), (16.0, 8.0));
        assert_eq!(made, [(Kind::Full, 3), (Kind::Live, 3), (Kind::Full, 8), (Kind::Live, 8)]);
        // Nor does it count when it was the fast one.
        assert_eq!(timed(&[0.1, 8.0, 8.0, 8.0], &[0.1, 8.0]).0.full, 1.0);
    }

    #[test]
    fn the_best_run_counts_and_each_kind_is_repeated_by_itself() {
        let (speed, made) = timed(&[1.0, 4.0, 2.5, 3.0], &[1.0, 5.0, 1.0]);
        assert_eq!((speed.full, speed.live), (3.2, 8.0));
        assert_eq!(made.len(), 2 + 3 + 2);
        assert!(speed.dictates());
    }

    #[test]
    fn a_slow_phone_is_not_kept_busy() {
        let (speed, made) = timed(&[4.0, 16.0, 16.0], &[8.0, 32.0]);
        assert_eq!((speed.full, speed.live), (0.5, 0.25));
        assert_eq!(made.len(), 2 + 2 + 1);
    }

    #[test]
    fn a_failure_is_an_error_not_a_speed() {
        assert_eq!(measure(|_, _| Err("bad_pack")).unwrap_err(), "bad_pack");
    }
}
