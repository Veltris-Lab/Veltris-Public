#![no_main]
//! libFuzzer target for `veltris::fuzz::block_json` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run block_json`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::block_json(data);
});
