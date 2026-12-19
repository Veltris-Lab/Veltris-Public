#![no_main]
//! libFuzzer target for `veltris::fuzz::shipped::vwlt_wallet` (shipped `veltris-node` stack).
//! Linux/macOS: `cargo +nightly fuzz run vwlt_wallet`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::shipped::vwlt_wallet(data);
});
