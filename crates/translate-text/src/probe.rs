//! Whether this device translates fast enough: one short sentence, timed.

/// Twelve words, about the length of a message. The time depends on the length, hardly on the
/// words, so the models into English get it too.
pub const SENTENCE: &str = "We will meet tomorrow evening at the station and go home together.";

/// Seconds of work for that sentence at most. Two models take twice as long, and a message has a
/// few sentences.
/// PROVISIONAL: to be settled by measurements on real phones.
pub const MAX_SECONDS: f64 = 1.5;

/// Runs at most after the first one, which is not counted: it pays for what only happens once.
const RUNS: usize = 3;

/// The best time of a few runs: whatever else the device does can only slow one down.
pub fn measure<E>(mut run: impl FnMut() -> Result<f64, E>) -> Result<f64, E> {
    run()?;
    let mut best = f64::INFINITY;
    for _ in 0..RUNS {
        best = best.min(run()?);
        // Clear at once: no further run.
        if best * 1.5 < MAX_SECONDS {
            break;
        }
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timed(times: &[f64]) -> (f64, usize) {
        let mut n = 0;
        let best = measure(|| {
            n += 1;
            Ok::<_, ()>(times[n - 1])
        });
        (best.unwrap(), n)
    }

    #[test]
    fn the_first_run_does_not_count_and_a_fast_device_is_done_after_the_second() {
        assert_eq!(timed(&[9.0, 0.1]), (0.1, 2));
        assert_eq!(timed(&[0.1, 3.0, 2.0, 4.0]), (2.0, 4));
        assert_eq!(measure(|| Err::<f64, _>("x")), Err("x"));
    }
}
