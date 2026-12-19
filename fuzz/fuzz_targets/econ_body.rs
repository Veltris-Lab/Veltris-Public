#![no_main]
//! libFuzzer target for `veltris::fuzz::shipped::econ_body` (shipped `veltris-node` stack).
//! Linux/macOS: `cargo +nightly fuzz run econ_body`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::shipped::econ_body(data);
});
