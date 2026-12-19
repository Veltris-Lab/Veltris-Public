#![no_main]
//! libFuzzer target for `veltris::fuzz::mining_template` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run mining_template`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::mining_template(data);
});
