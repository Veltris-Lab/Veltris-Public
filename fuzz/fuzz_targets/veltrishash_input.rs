#![no_main]
//! libFuzzer target for `veltris::fuzz::veltrishash_input` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run veltrishash_input`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::veltrishash_input(data);
});
