//! Translation of received messages on the device. A text comes in, its translation goes out, and
//! neither leaves this process: the only thing that uses the network is the download of a language
//! ([`packs`]).
//!
//! - [`packs`]: the languages there are, their files, and getting, checking and deleting them.
//! - [`detect`]: what language a text is in, and whether to offer its translation.
//! - [`message`]: what of a message goes to the engine, and putting the rest back around it.
//! - [`engine`]: the one thread that translates.
//! - [`probe`]: whether this device is fast enough.
//!
//! Languages are named by the codes of the app ("ro", "sr-Latn", "zh-Hant"). Every model
//! translates to or from English, so any other pair goes through English, with two of them.
//!
//! Errors are strings of the form "<code>: <message>", like those of the core.

pub mod detect;
pub mod engine;
pub mod message;
pub mod packs;
pub mod probe;

pub type Result<T> = std::result::Result<T, String>;

pub(crate) fn err<T>(code: &str, message: impl std::fmt::Display) -> Result<T> {
    Err(format!("{code}: {message}"))
}

/// With less memory than this translation is not offered. Two models take about 150 MB between
/// them. Phones sold with 3 GB say they have some 2.7 to 2.9.
/// PROVISIONAL: to be settled by measurements on real phones.
pub const MIN_MEMORY: u64 = 2_600 << 20;

/// What this device lacks for translating, or None: a 64-bit processor with one of the fast
/// kernels, and memory. `memory` is None where the system does not say.
pub fn missing(memory: Option<u64>) -> Option<&'static str> {
    if !cfg!(target_pointer_width = "64") || fxtranslate::gemm::backend() == "scalar" {
        return Some("processor");
    }
    memory.is_some_and(|m| m < MIN_MEMORY).then_some("memory")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The build for these processors must have the fast kernels: without them the app would hide
    /// translation from everyone and nobody would notice.
    #[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
    #[test]
    fn the_fast_kernels_are_in_the_build() {
        assert_ne!(fxtranslate::gemm::backend(), "scalar");
    }

    #[test]
    fn three_gigabytes_are_enough_and_two_are_not() {
        if cfg!(target_pointer_width = "64") && fxtranslate::gemm::backend() != "scalar" {
            assert_eq!(missing(Some(2_750 << 20)), None);
            assert_eq!(missing(None), None);
        }
        assert!(missing(Some(1_900 << 20)).is_some());
    }
}
