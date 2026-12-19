#![no_main]
//! libFuzzer target for `veltris::fuzz::merkle_proof` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run merkle_proof`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::merkle_proof(data);
});
