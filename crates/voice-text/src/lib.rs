//! Speech to text on the device, a phone or a computer. Audio comes in, text goes out, and neither leaves this process:
//! the only thing that uses the network is the download of a language pack ([`packs`]).
//!
//! - [`packs`]: the languages there are, their files, and getting, checking and deleting them.
//! - [`audio`]: a voice message (AAC in MP4, or WAV) as the 16 kHz mono samples recognition takes.
//! - [`engine`]: the one thread that recognizes, for finished recordings and for live dictation.
//! - [`cpu`]: whether this processor and memory are enough, and which cores to use.
//!
//! Errors are strings of the form "<code>: <message>", like those of the core.

pub mod audio;
pub mod cpu;
pub mod engine;
pub mod packs;
pub mod probe;

pub type Result<T> = std::result::Result<T, String>;

pub(crate) fn err<T>(code: &str, message: impl std::fmt::Display) -> Result<T> {
    Err(format!("{code}: {message}"))
}
