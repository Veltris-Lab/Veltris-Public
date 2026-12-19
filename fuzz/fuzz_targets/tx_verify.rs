#![no_main]
//! libFuzzer target for `veltris::fuzz::tx_verify` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run tx_verify`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::tx_verify(data);
});
