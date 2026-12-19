#![no_main]
//! libFuzzer target for `veltris::fuzz::shipped::econ_tx` (shipped `veltris-node` stack).
//! Linux/macOS: `cargo +nightly fuzz run econ_tx`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::shipped::econ_tx(data);
});
