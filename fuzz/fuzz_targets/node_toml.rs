#![no_main]
//! libFuzzer target for `veltris::fuzz::shipped::node_toml` (shipped `veltris-node` stack).
//! Linux/macOS: `cargo +nightly fuzz run node_toml`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::shipped::node_toml(data);
});
