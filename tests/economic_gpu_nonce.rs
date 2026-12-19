#![cfg(cuda)]

use veltris::block_template::MiningTemplate;
use veltris::economic_gpu::check_nonce_gpu;
use veltris::u256::U256;
use veltris::veltrishash::VeltrisHashParams;

#[test]
fn gpu_nonce_validation_matches_cpu() {
    let mut template = MiningTemplate {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        target: U256::MAX,
        network_magic: 0x564C_5443,
        pow_params: VeltrisHashParams::new(256 * 1024, 4096),
    };

    let nonce = 12345;

    // Maximum target: every digest should qualify.
    let gpu = check_nonce_gpu(&template, nonce)
        .expect("CUDA hashing failed")
        .expect("Maximum target should accept the nonce");

    assert_eq!(gpu, template.pow_hash(nonce));

    // Zero target: this particular nonzero digest must be rejected.
    template.target = U256::ZERO;

    assert!(
        check_nonce_gpu(&template, nonce)
            .expect("CUDA hashing failed")
            .is_none()
    );

    println!("GPU nonce acceptance and rejection match CPU consensus!");
}
