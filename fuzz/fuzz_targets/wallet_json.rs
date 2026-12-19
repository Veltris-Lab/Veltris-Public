#![no_main]
//! libFuzzer target for `veltris::fuzz::wallet_json` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run wallet_json`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::wallet_json(data);
});
