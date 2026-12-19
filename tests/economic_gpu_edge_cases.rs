use std::sync::atomic::AtomicBool;
use veltris::block_template::{GrindOutcome, MiningTemplate};
use veltris::economic_gpu::grind_gpu;
use veltris::u256::U256;
use veltris::veltrishash::VeltrisHashParams;

fn template() -> MiningTemplate {
    MiningTemplate {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        target: U256::ZERO,
        network_magic: 0x564C_5443,
        pow_params: VeltrisHashParams::new(16 * 1024 * 1024, 524_288),
    }
}

#[test]
fn zero_budget_returns_exhausted() {
    let stop = AtomicBool::new(false);
    let result = grind_gpu(&template(), 0, 0, &stop).unwrap();
    assert!(matches!(result, GrindOutcome::Exhausted { hashes: 0 }));
}

#[test]
fn pre_cancelled_returns_interrupted() {
    let stop = AtomicBool::new(true);
    let result = grind_gpu(&template(), 0, 100, &stop).unwrap();
    assert!(matches!(result, GrindOutcome::Interrupted { hashes: 0 }));
}
