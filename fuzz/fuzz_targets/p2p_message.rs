#![no_main]
//! libFuzzer target for `veltris::fuzz::p2p_message` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run p2p_message`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::p2p_message(data);
});
