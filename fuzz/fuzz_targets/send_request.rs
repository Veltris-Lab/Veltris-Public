#![no_main]
//! libFuzzer target for `veltris::fuzz::shipped::send_request` (shipped `veltris-node` stack).
//! Linux/macOS: `cargo +nightly fuzz run send_request`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::shipped::send_request(data);
});
