#![no_main]
//! libFuzzer target for `veltris::fuzz::tx_json` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run tx_json`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::tx_json(data);
});
