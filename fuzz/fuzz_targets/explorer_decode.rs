#![no_main]
//! libFuzzer target for `veltris::fuzz::explorer_decode` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run explorer_decode`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::explorer_decode(data);
});
