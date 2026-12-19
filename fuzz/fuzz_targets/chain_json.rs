#![no_main]
//! libFuzzer target for `veltris::fuzz::chain_json` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run chain_json`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::chain_json(data);
});
