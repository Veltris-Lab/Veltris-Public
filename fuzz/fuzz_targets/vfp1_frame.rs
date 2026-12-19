#![no_main]
//! libFuzzer target for `veltris::fuzz::shipped::vfp1_frame` (shipped `veltris-node` stack).
//! Linux/macOS: `cargo +nightly fuzz run vfp1_frame`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::shipped::vfp1_frame(data);
});
