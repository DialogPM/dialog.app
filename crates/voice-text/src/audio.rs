//! A voice message as the samples recognition takes: 16 kHz, mono, f32. Decoded in memory, piece
//! by piece, so that a long recording is never held unpacked at its full rate.

use std::io::Cursor;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::{err, Result};

pub const RATE: u32 = 16_000;

/// Longest recording that is transcribed.
pub const MAX_SECONDS: usize = 2 * 3600;

/// Decodes a recording; the samples are handed to `out` as they come, with the length of the whole
/// recording in seconds where the file says it, until `out` returns false. "unsupported" when the
/// format is not one the app records.
pub fn decode(bytes: impl AsRef<[u8]> + Send + Sync + 'static, mut out: impl FnMut(&[f32], Option<f64>) -> bool) -> Result<()> {
    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let probed = symphonia::default::get_probe().format(&Hint::new(), stream, &FormatOptions::default(), &MetadataOptions::default());
    let mut format = match probed {
        Ok(p) => p.format,
        Err(e) => return err("unsupported", e),
    };
    let Some(track) = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL) else {
        return err("unsupported", "no audio in the file");
    };
    let id = track.id;
    let seconds = track.codec_params.n_frames.zip(track.codec_params.sample_rate).map(|(n, rate)| n as f64 / rate as f64);
    let mut decoder = match symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()) {
        Ok(d) => d,
        Err(e) => return err("unsupported", e),
    };
    let mut resampler: Option<Resampler> = None;
    let (mut mono, mut resampled) = (Vec::new(), Vec::new());
    let mut total = 0;
    // Until the end of the file, also of one that was cut short.
    while let Ok(packet) = format.next_packet() {
        if packet.track_id() != id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            // A damaged packet is left out.
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return err("unsupported", e),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let mut samples = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        samples.copy_interleaved_ref(decoded);
        mono.clear();
        mono.extend(samples.samples().chunks_exact(channels).map(|f| f.iter().sum::<f32>() / channels as f32));
        if resampler.as_ref().is_none_or(|r| r.from != spec.rate) {
            let Some(r) = Resampler::new(spec.rate) else {
                return err("unsupported", format!("{} Hz", spec.rate));
            };
            resampler = Some(r);
        }
        resampled.clear();
        resampler.as_mut().expect("just made").push(&mono, &mut resampled);
        total += resampled.len();
        if total > MAX_SECONDS * RATE as usize {
            return err("too_long", "the recording is too long");
        }
        if !out(&resampled, seconds) {
            return Ok(());
        }
    }
    if total == 0 {
        return err("unsupported", "no audio in the file");
    }
    Ok(())
}

/// Little-endian 16-bit samples, as the microphone gives them.
pub fn from_pcm16(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect()
}

/// Lobes of the filter on each side of a sample.
const LOBES: f64 = 12.0;

/// Any usual rate to 16 kHz: a windowed sinc, with its values computed once for every position a
/// new sample can have between two old ones.
pub struct Resampler {
    from: u32,
    /// Old samples per new one, as a fraction.
    num: usize,
    den: usize,
    half: usize,
    /// `den` filters of `2 * half` values.
    filters: Vec<f32>,
    buf: Vec<f32>,
    /// The next new sample, in 1/den of an old one from the start of `buf`.
    at: usize,
}

impl Resampler {
    /// None for a rate no microphone or recording has.
    pub fn new(from: u32) -> Option<Self> {
        if !(8_000..=192_000).contains(&from) {
            return None;
        }
        let gcd = |mut a: usize, mut b: usize| {
            while b != 0 {
                (a, b) = (b, a % b);
            }
            a
        };
        let g = gcd(from as usize, RATE as usize);
        let (num, den) = (from as usize / g, RATE as usize / g);
        // Going down in rate, what the new one cannot carry is filtered out first.
        let cut = (RATE as f64 / from as f64).min(1.0) * 0.95;
        let half = (LOBES / cut).ceil() as usize;
        let mut filters = Vec::with_capacity(den * 2 * half);
        for phase in 0..den {
            let shift = phase as f64 / den as f64;
            let start = filters.len();
            for k in 0..2 * half {
                let x = k as f64 - (half - 1) as f64 - shift;
                let sinc = if x == 0.0 { 1.0 } else { (std::f64::consts::PI * x * cut).sin() / (std::f64::consts::PI * x * cut) };
                let window = (std::f64::consts::PI * x / (2.0 * half as f64)).cos().max(0.0).powi(2);
                filters.push((sinc * window) as f32);
            }
            let sum: f32 = filters[start..].iter().sum();
            filters[start..].iter_mut().for_each(|v| *v /= sum);
        }
        // Silence before the first sample, for the filter to reach into.
        Some(Self { from, num, den, half, filters, buf: vec![0.0; half - 1], at: 0 })
    }

    /// The next piece at the old rate; what it gives at the new one is added to `out`.
    pub fn push(&mut self, x: &[f32], out: &mut Vec<f32>) {
        if self.from == RATE {
            out.extend_from_slice(x);
            return;
        }
        self.buf.extend_from_slice(x);
        let taps = 2 * self.half;
        loop {
            let (i, phase) = (self.at / self.den, self.at % self.den);
            let Some(old) = self.buf.get(i..i + taps) else { break };
            let f = &self.filters[phase * taps..][..taps];
            out.push(old.iter().zip(f).map(|(a, b)| a * b).sum());
            self.at += self.num;
        }
        let done = (self.at / self.den).min(self.buf.len());
        self.buf.drain(..done);
        self.at -= done * self.den;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let data = samples.len() as u32 * 2;
        let mut b = b"RIFF".to_vec();
        b.extend((36 + data).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(channels.to_le_bytes());
        b.extend(rate.to_le_bytes());
        b.extend((rate * channels as u32 * 2).to_le_bytes());
        b.extend((channels * 2).to_le_bytes());
        b.extend(16u16.to_le_bytes());
        b.extend(b"data");
        b.extend(data.to_le_bytes());
        b.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        b
    }

    fn tone(rate: u32, hz: f64, seconds: f64) -> Vec<i16> {
        (0..(rate as f64 * seconds) as usize).map(|n| ((n as f64 * hz * std::f64::consts::TAU / rate as f64).sin() * 16000.0) as i16).collect()
    }

    fn all(bytes: Vec<u8>) -> Vec<f32> {
        let mut v = Vec::new();
        decode(bytes, |s, _| {
            v.extend_from_slice(s);
            true
        })
        .unwrap();
        v
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn a_recording_at_any_rate_keeps_its_length_and_loudness() {
        for rate in [8000, 16000, 22050, 44100, 48000] {
            let x = all(wav(rate, 1, &tone(rate, 440.0, 1.0)));
            assert!((x.len() as i64 - 16000).abs() < 40, "{rate}: {}", x.len());
            let mid = &x[2000..14000];
            assert!((rms(mid) - 0.345).abs() < 0.01, "{rate}: {}", rms(mid));
            // A 440 Hz tone still crosses zero 880 times a second.
            let crossings = mid.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count();
            assert!((crossings as i64 - 660).abs() <= 2, "{rate}: {crossings}");
        }
    }

    #[test]
    fn what_the_new_rate_cannot_carry_is_filtered_out() {
        let x = all(wav(48000, 1, &tone(48000, 11000.0, 1.0)));
        assert!(rms(&x[2000..14000]) < 0.01);
    }

    #[test]
    fn channels_are_mixed_and_a_cut_file_gives_what_it_has() {
        let stereo: Vec<i16> = tone(16000, 440.0, 1.0).into_iter().flat_map(|s| [s, 0]).collect();
        let mut file = wav(16000, 2, &stereo);
        assert!((rms(&all(file.clone())) - 0.1725).abs() < 0.01);
        file.truncate(file.len() / 2);
        assert!(!all(file).is_empty());
    }

    #[test]
    fn other_files_are_refused() {
        for bytes in [vec![], b"OggS and so on, not a format that is read".to_vec(), vec![0; 5000]] {
            assert!(decode(bytes, |_, _| true).unwrap_err().starts_with("unsupported: "));
        }
    }

    #[test]
    fn microphone_samples() {
        assert_eq!(from_pcm16(&[0, 0, 0, 0x80, 0, 0x40, 9]), [0.0, -1.0, 0.5]);
    }
}
