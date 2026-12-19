use veltris::veltrishash::{VeltrisHashParams, veltris_hash_from_seed};

#[test]
fn gpu_seed_reference() {
    let seed = std::array::from_fn(|i| i as u8);
    let params = VeltrisHashParams::new(256 * 1024, 4096);

    let digest = veltris_hash_from_seed(&seed, &params);

    let hex_digest: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();

    println!("Rust CPU hash: {hex_digest}");

    assert_eq!(
        hex_digest, "6f493db7ac7aaa3530fd89752661ce4d76e51a53695f3444260825087f6ead4c",
        "CPU and GPU VeltrisHash outputs differ"
    );
}
