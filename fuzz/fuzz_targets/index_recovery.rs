#![no_main]
//! libFuzzer target for `veltris::fuzz::index_recovery` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run index_recovery`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::index_recovery(data);
});
