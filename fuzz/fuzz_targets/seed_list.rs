#![no_main]
//! libFuzzer target for `veltris::fuzz::shipped::seed_list` (shipped `veltris-node` stack).
//! Linux/macOS: `cargo +nightly fuzz run seed_list`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::shipped::seed_list(data);
});
