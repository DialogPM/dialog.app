//! Metadata removal from outgoing videos and HEIC / AVIF photos (files a user picks, which may
//! come from anywhere): never panic; a cleaned file keeps its length and stays as it is when
//! cleaned again.
#![no_main]

use chat_core::media_scrub::{clean_heif, clean_video};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    for clean in [clean_video, clean_heif] {
        let mut out = data.to_vec();
        if clean(&mut out) {
            assert_eq!(out.len(), data.len());
            let mut again = out.clone();
            assert!(clean(&mut again) && again == out, "cleaning is idempotent");
        }
    }
});
