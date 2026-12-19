//! `veltris-ops genesis-verify` — the public genesis ceremony's verifier — must
//! agree byte for byte with the shipped public-testnet profile, whatever proof
//! of work this build carries. Each case hashes at most a couple of candidates,
//! so it stays cheap even at the full 16 MiB proof of work in a debug build.
//! (`tests/genesis_ceremony_cli.rs` covers the refusals; the accepting path at a
//! low difficulty is proven in `econ_node::ceremony`.)

use std::process::Command;

use veltris::block_validation::header_pow_hash;
use veltris::econ_node::public_testnet;
use veltris::pow_compare::hash_meets_target;

const OPS: &str = env!("CARGO_BIN_EXE_veltris-ops");
const TS: u64 = 1_800_000_000;

fn verify(nonce: u64, hash: &str) -> (i32, String) {
    let out = Command::new(OPS)
        .args([
            "genesis-verify",
            "--network",
            public_testnet::NETWORK_ID,
            "--timestamp",
            &TS.to_string(),
            "--nonce",
            &nonce.to_string(),
            "--hash",
            hash,
        ])
        .output()
        .expect("run veltris-ops genesis-verify");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn field<'a>(out: &'a str, name: &str) -> &'a str {
    out.lines()
        .find_map(|l| l.strip_prefix(name))
        .map(str::trim)
        .unwrap_or_else(|| panic!("no `{name}` line in:\n{out}"))
}

#[test]
fn verify_agrees_with_the_shipped_profile_and_its_verdict() {
    for nonce in [0u64, 1] {
        let header = public_testnet::genesis_header_at(TS, nonce);
        let digest = header_pow_hash(
            public_testnet::NETWORK_MAGIC,
            &header.serialize(),
            &public_testnet::pow_params(),
        );
        let meets = hash_meets_target(&digest, public_testnet::GENESIS_TARGET);
        let hex_digest = hex::encode(digest);

        let (code, out) = verify(nonce, &hex_digest);
        assert_eq!(field(&out, "network"), public_testnet::NETWORK_ID);
        if meets {
            assert_eq!(code, 0, "nonce {nonce}:\n{out}");
            assert_eq!(field(&out, "hash"), hex_digest);
            assert_eq!(field(&out, "header"), hex::encode(header.serialize()));
        } else {
            assert_eq!(code, 2, "nonce {nonce}:\n{out}");
            assert!(out.contains("INVALID"), "nonce {nonce}:\n{out}");
        }

        // A published hash that is not exact lowercase hex is refused.
        let (code, out) = verify(nonce, &hex_digest.to_uppercase());
        assert_eq!(code, 2, "uppercase hash accepted for nonce {nonce}:\n{out}");
    }
}

#[test]
fn the_verifier_reports_the_shipped_proof_of_work() {
    let (_, out) = verify(0, &"0".repeat(64));
    assert_eq!(field(&out, "target"), "2^248", "{out}");
}
