//! Fork-activation framework regression tests (Phase 81).
//!
//! The framework introduced in this phase must be **behaviorally inert**: every
//! rule Veltris enforced before it is still enforced identically, and every
//! reserved rule is still not enforced at all.
//!
//! These tests are the tripwire for that claim. They assert:
//!   1. genesis-scheduled rules are active for every block, on every network,
//!      at every height — so routing a check through the framework cannot
//!      silently disable it;
//!   2. reserved rules are inactive everywhere — so no deferred rule was
//!      activated by accident;
//!   3. the checks that were routed through the framework still reject exactly
//!      what they rejected before (live, against a real chain);
//!   4. activation lookup is deterministic and its boundary is inclusive.
//!
//! Pure library tests: no sockets, no ports, no network, no wall-clock.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use veltris::activation::{self, GENESIS_ACTIVATION, Rule};
use veltris::chain::{Chain, ChainError};
use veltris::network::Network;
use veltris::types::{Block, Tx};
use veltris::wallet::Wallet;

const NETWORKS: [Network; 4] = [
    Network::Devnet,
    Network::Beta,
    Network::Testnet,
    Network::Mainnet,
];

/// Heights spanning genesis, ordinary operation, and the extreme.
const HEIGHTS: [u64; 8] = [0, 1, 2, 100, 210_000, 210_001, 1_000_000_000, u64::MAX];

// ---------------------------------------------------------------------------
// 1 & 2 — the framework activates nothing new and disables nothing old
// ---------------------------------------------------------------------------

/// Every rule Veltris already enforced is scheduled at genesis and therefore
/// active for every block. If this fails, routing a check through the framework
/// has silently turned it off.
#[test]
fn genesis_rules_are_active_everywhere_so_routing_is_a_no_op() {
    for net in NETWORKS {
        for rule in Rule::ALL.iter().copied().filter(|r| !r.is_reserved()) {
            assert_eq!(
                activation::activation_height(net, rule),
                Some(GENESIS_ACTIVATION),
                "{} must be scheduled at genesis on {net:?}",
                rule.name()
            );
            for h in HEIGHTS {
                assert!(
                    activation::is_active(net, rule, h),
                    "{} must be active at height {h} on {net:?}",
                    rule.name()
                );
            }
        }
    }
}

/// No deferred rule was activated by this phase. Reserved rules must be
/// inactive on every network at every height — **including mainnet**.
#[test]
fn no_reserved_rule_is_active_on_any_network() {
    for net in NETWORKS {
        for rule in Rule::ALL.iter().copied().filter(|r| r.is_reserved()) {
            assert_eq!(
                activation::activation_height(net, rule),
                None,
                "reserved rule {} must not be scheduled on {net:?}",
                rule.name()
            );
            for h in HEIGHTS {
                assert!(
                    !activation::is_active(net, rule, h),
                    "reserved rule {} must be INACTIVE at height {h} on {net:?}",
                    rule.name()
                );
            }
        }
    }
}

/// The specific rules deferred by governance must remain unscheduled. Named
/// individually so that scheduling one is an obvious, deliberate diff.
#[test]
fn specific_deferred_rules_remain_unadopted() {
    for net in NETWORKS {
        for rule in [
            Rule::BlockSizeLimit,
            Rule::TransactionCountLimit,
            Rule::TimestampBounds,
            Rule::SignatureDomainSeparation,
            Rule::FuturePoW,
            Rule::FutureDifficultyRule,
        ] {
            assert!(
                activation::activation_height(net, rule).is_none(),
                "{} is a governance decision and must not be scheduled on {net:?}",
                rule.name()
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 3 — the routed checks still behave identically against a real chain
// ---------------------------------------------------------------------------

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_activation_{}_{}_{}",
        tag,
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn mine_with(chain: &Chain, height: u64, txs: Vec<Tx>) -> Block {
    Block::mine_with_pow(
        height,
        chain.tip().hash.clone(),
        txs,
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    )
}

/// The duplicate-txid check was routed through the framework. It must still
/// reject a block carrying the same transaction twice.
#[test]
fn routed_duplicate_txid_rule_still_rejects() {
    let dir = temp_dir("duptx");
    let mut chain = Chain::load_on_network(&dir, Network::Testnet).unwrap();
    let funded = Wallet::generate();
    let sink = Wallet::generate();

    // Fund `funded` so the duplicated transfer is otherwise spendable.
    let block = mine_with(&chain, 1, vec![Tx::coinbase(funded.address(), 1, 0)]);
    chain.add_block(block).unwrap();

    let height = chain.tip().height + 1;
    let mut tx = Tx::new_unsigned(funded.address(), sink.address(), 1_000, 0, 0);
    tx.sign(&funded);

    // The very same transaction twice in one block.
    let block = mine_with(
        &chain,
        height,
        vec![Tx::coinbase(sink.address(), height, 0), tx.clone(), tx],
    );

    let err = chain
        .validate_next_block(&block)
        .expect_err("a duplicate transaction id must still be rejected");
    assert!(
        matches!(err, ChainError::DuplicateTxId(_)),
        "expected DuplicateTxId, got {err:?}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// The supply-cap check was routed through the framework. A block whose
/// coinbase over-issues must still be rejected (as an invalid coinbase — the
/// intrinsic check fires first, which is the pre-existing behavior).
#[test]
fn routed_supply_cap_rule_still_rejects_over_issuance() {
    let dir = temp_dir("supply");
    let chain = Chain::load_on_network(&dir, Network::Testnet).unwrap();

    let miner = Wallet::generate();
    let height = 1;
    let mut greedy = Tx::coinbase(miner.address(), height, 0);
    greedy.amount = u64::MAX; // far beyond the schedule and the cap
    let block = mine_with(&chain, height, vec![greedy]);

    assert!(
        chain.validate_next_block(&block).is_err(),
        "over-issuance must still be rejected"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A block that violates nothing is still accepted — the framework did not add
/// a rule that rejects honest blocks.
#[test]
fn a_valid_block_is_still_accepted_after_routing() {
    let dir = temp_dir("valid");
    let mut chain = Chain::load_on_network(&dir, Network::Testnet).unwrap();
    let miner = Wallet::generate();

    for _ in 0..3 {
        let height = chain.tip().height + 1;
        let block = mine_with(
            &chain,
            height,
            vec![Tx::coinbase(miner.address(), height, 0)],
        );
        chain
            .validate_next_block(&block)
            .expect("a valid block must still validate");
        chain.add_block(block).expect("and still apply");
    }
    assert_eq!(chain.tip().height, 3);
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------------------
// 4 — lookup determinism and boundary behavior
// ---------------------------------------------------------------------------

/// Repeated queries return identical answers — activation reads no clock, no
/// config, and no external state.
#[test]
fn activation_queries_are_deterministic() {
    for net in NETWORKS {
        for rule in Rule::ALL.iter().copied() {
            let expected = activation::activation_height(net, rule);
            for _ in 0..128 {
                assert_eq!(activation::activation_height(net, rule), expected);
                for h in HEIGHTS {
                    assert_eq!(
                        activation::is_active(net, rule, h),
                        activation::active_at(expected, h),
                        "{} at {h} on {net:?} must be stable",
                        rule.name()
                    );
                }
            }
        }
    }
}

/// The activation boundary is inclusive at the scheduled height, and an
/// unscheduled rule fails safe to inactive.
#[test]
fn activation_boundary_and_fail_safe_behavior() {
    let at = 500_000u64;
    assert!(!activation::active_at(Some(at), at - 1), "before");
    assert!(activation::active_at(Some(at), at), "at the height");
    assert!(activation::active_at(Some(at), at + 1), "after");

    // Unscheduled => never active, at any height.
    for h in HEIGHTS {
        assert!(
            !activation::active_at(None, h),
            "an unscheduled rule must fail safe to inactive at height {h}"
        );
    }
}

/// Rule identifiers are unique — they appear in release notes and `/health`,
/// so a collision would make an upgrade ambiguous.
#[test]
fn rule_identifiers_are_unique() {
    let names: Vec<&str> = Rule::ALL.iter().map(|r| r.name()).collect();
    for (i, a) in names.iter().enumerate() {
        for b in &names[i + 1..] {
            assert_ne!(a, b, "duplicate rule identifier {a}");
        }
    }
}
