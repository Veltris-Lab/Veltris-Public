#![no_main]
//! libFuzzer target for `veltris::fuzz::rpc_route` (Phase 52).
//! Linux/macOS: `cargo +nightly fuzz run rpc_route`.
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    veltris::fuzz::rpc_route(data);
});
