#![no_main]
//! libFuzzer target for `veltris::fuzz::pool_share` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run pool_share`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::pool_share(data);
});
