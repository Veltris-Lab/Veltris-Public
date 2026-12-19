#![cfg(cuda)]

use veltris::block_validation::header_pow_hash;
use veltris::economic_gpu::header_pow_hash_gpu;
use veltris::header::CanonicalHeader;
use veltris::veltrishash::VeltrisHashParams;

#[test]
fn economic_header_gpu_matches_consensus() {
    let header = CanonicalHeader {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        nonce: 12345,
    };

    let params = VeltrisHashParams::new(256 * 1024, 4096);
    let serialized = header.serialize();
    let network_magic = 0x564C_5443;

    let cpu = header_pow_hash(network_magic, &serialized, &params);
    let gpu = header_pow_hash_gpu(network_magic, &serialized, &params)
        .expect("Economic GPU header hashing failed");

    assert_eq!(gpu, cpu, "GPU and CPU economic header hashes differ");

    println!("Canonical economic GPU hash matches CPU consensus!");
}
