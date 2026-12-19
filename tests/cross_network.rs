//! Cross-network isolation tests (Phase 62).
//!
//! The private `beta` network must be fully isolated from devnet, public
//! testnet, and mainnet: a distinct genesis, and data written on one network
//! can never be loaded as another. These tests prove that beta blocks and
//! balances can never masquerade as public-network data, and vice versa.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use veltris::chain::Chain;
use veltris::network::Network;
use veltris::types::Block;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("vltr_xnet_{tag}_{}_{}", std::process::id(), n));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn beta_genesis_and_identity_are_distinct_from_public_networks() {
    let beta = Block::genesis_for(Network::Beta);
    for other in [Network::Devnet, Network::Testnet] {
        let g = Block::genesis_for(other);
        assert_ne!(
            beta.hash,
            g.hash,
            "beta genesis must differ from {}",
            other.name()
        );
        assert_ne!(Network::Beta.genesis_timestamp(), other.genesis_timestamp());
        // Ports are all distinct too.
        assert_ne!(Network::Beta.default_p2p_port(), other.default_p2p_port());
        assert_ne!(Network::Beta.default_rpc_port(), other.default_rpc_port());
        assert_ne!(
            Network::Beta.default_explorer_port(),
            other.default_explorer_port()
        );
    }
    // Canonical identity only, so legacy mainnet is included: it keeps its
    // chain id and magic, while its launch values are retired.
    for other in [Network::Devnet, Network::Testnet, Network::Mainnet] {
        assert_ne!(Network::Beta.network_magic(), other.network_magic());
        assert_ne!(Network::Beta.chain_id(), other.chain_id());
    }
}

#[test]
fn beta_data_directory_cannot_load_as_any_other_network() {
    // Create a beta chain on disk (writes chain.json with the beta genesis).
    let dir = temp_dir("beta_src");
    let beta_chain = Chain::load_on_network(&dir, Network::Beta).expect("create beta chain");
    assert_eq!(
        beta_chain.genesis_hash(),
        Block::genesis_for(Network::Beta).hash
    );
    drop(beta_chain);

    // Loading that exact directory as any public network must be rejected —
    // the stored genesis is beta's and cannot match another network's.
    for other in [Network::Devnet, Network::Testnet, Network::Mainnet] {
        let res = Chain::load_on_network(&dir, other);
        assert!(
            res.is_err(),
            "beta data must not load as {} — cross-network contamination",
            other.name()
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn public_network_data_cannot_load_as_beta() {
    // Build a testnet and a devnet directory, then try to open each as beta.
    for source in [Network::Devnet, Network::Testnet] {
        let dir = temp_dir("pub_src");
        let chain = Chain::load_on_network(&dir, source).expect("create source chain");
        assert_eq!(chain.genesis_hash(), Block::genesis_for(source).hash);
        drop(chain);

        let res = Chain::load_on_network(&dir, Network::Beta);
        assert!(res.is_err(), "{} data must not load as beta", source.name());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn every_network_pair_has_a_distinct_genesis() {
    // Full matrix: no two networks share a genesis hash, so no chain can ever
    // be replayed onto a different network.
    // Legacy genesis exists only for these; legacy mainnet genesis is refused.
    let legacy_genesis = [Network::Devnet, Network::Beta, Network::Testnet];
    for (i, a) in legacy_genesis.iter().enumerate() {
        for b in &legacy_genesis[i + 1..] {
            assert_ne!(
                Block::genesis_for(*a).hash,
                Block::genesis_for(*b).hash,
                "{} and {} must not share a genesis",
                a.name(),
                b.name()
            );
        }
    }
}

#[test]
fn network_identity_handshake_fields_reject_cross_network_peers() {
    // Two nodes only sync when their NetworkIdentity matches. A beta node's
    // identity differs from every public network in magic, chain id, and
    // genesis hash, so a beta peer and a testnet peer can never handshake.
    let dir_beta = temp_dir("id_beta");
    let dir_test = temp_dir("id_test");
    let beta = Chain::load_on_network(&dir_beta, Network::Beta).unwrap();
    let test = Chain::load_on_network(&dir_test, Network::Testnet).unwrap();

    let ib = beta.identity();
    let it = test.identity();
    assert_ne!(ib, it, "beta and testnet identities must differ");
    assert_ne!(ib.network_magic, it.network_magic);
    assert_ne!(ib.chain_id, it.chain_id);
    assert_ne!(ib.genesis_hash, it.genesis_hash);

    let _ = std::fs::remove_dir_all(&dir_beta);
    let _ = std::fs::remove_dir_all(&dir_test);
}
