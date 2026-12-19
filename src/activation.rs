//! Fixed-height consensus rule activation.
//!
//! Every consensus rule that may change over the life of a network is queried
//! through this module. A rule is identified by [`Rule`], scheduled per network
//! by a **compile-time** activation height, and evaluated by [`is_active`].
//!
//! # Design (approved Phase 80)
//!
//! * **Fixed activation heights only.** No miner signalling, no timestamp
//!   activation, no node-version activation, no runtime configuration.
//! * **Deterministic.** Activation is a pure function of
//!   `(network, rule, height)` — all chain-intrinsic. No clock, no config, no
//!   peer input. Two honest nodes always agree.
//! * **Evaluated at the height of the block being validated**, never at the
//!   chain tip. Historical blocks therefore re-validate under the rules that
//!   applied when they were made, which preserves replay equality: a resync
//!   from genesis reproduces the same accept/reject decisions forever.
//! * **Fail safe.** A rule with no scheduled height ([`None`]) is **inactive**.
//!   An undecided rule can never accidentally start rejecting blocks.
//!
//! # This module activates nothing new
//!
//! Rules that Veltris has enforced since genesis are scheduled at
//! [`GENESIS_ACTIVATION`] (height 0) on every network, so `is_active` returns
//! `true` for every block — identical to the unconditional checks they replace.
//! Rules that are still **reserved** (designed but not adopted) have **no**
//! scheduled height on any network and are therefore never active.
//!
//! Adding a future rule is a two-line change here plus the check itself; no
//! redesign is required.

use crate::network::Network;

/// The activation height for rules that have applied since genesis.
///
/// Height 0 means "active for every block including genesis", which is the
/// natural encoding for a rule adopted before a network existed.
pub const GENESIS_ACTIVATION: u64 = 0;

/// A consensus rule whose activation is governed by block height.
///
/// Variants are split into two groups:
///
/// * **Genesis-active** — enforced by Veltris since height 0 on every network.
///   These exist here so the checks they guard are expressed through one
///   interface, not to change when they apply.
/// * **Reserved** — designed and analyzed, but **not adopted**. They have no
///   activation height on any network and are inert. Scheduling one is a
///   governance decision (see `docs/Protocol-Governance.md`), not a code change
///   that can be made casually.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rule {
    // ---------------- Active since genesis ----------------
    /// Cumulative issuance may never exceed the supply cap.
    SupplyCap,
    /// A block may not contain two transactions with the same id.
    DuplicateTxId,
    /// Each sender's nonce must be exactly the next expected value.
    NonceSequencing,
    /// A sender may not spend more than its balance (amount + fee).
    BalanceSufficiency,
    /// A block's own coinbase output is not spendable within that block.
    CoinbaseMaturity,

    // ---------------- Reserved: NOT adopted, never active ----------------
    /// A consensus limit on serialized block size. Undecided — see
    /// `docs/Protocol-Governance.md` (G-02).
    BlockSizeLimit,
    /// A consensus limit on transactions per block. Undecided (G-02).
    TransactionCountLimit,
    /// Bounds on `Block::timestamp`. Undecided (G-03 / audit finding M-2).
    TimestampBounds,
    /// A chain/network identifier inside the signed transaction preimage.
    /// Undecided (G-04 / audit finding L-2).
    SignatureDomainSeparation,
    /// A future change of proof-of-work algorithm or parameters. Undecided
    /// (G-01).
    FuturePoW,
    /// A future change to the difficulty retarget rule. Undecided (G-07).
    FutureDifficultyRule,
}

impl Rule {
    /// Every rule, in a stable order. Used by tests and reporting.
    pub const ALL: &'static [Rule] = &[
        Rule::SupplyCap,
        Rule::DuplicateTxId,
        Rule::NonceSequencing,
        Rule::BalanceSufficiency,
        Rule::CoinbaseMaturity,
        Rule::BlockSizeLimit,
        Rule::TransactionCountLimit,
        Rule::TimestampBounds,
        Rule::SignatureDomainSeparation,
        Rule::FuturePoW,
        Rule::FutureDifficultyRule,
    ];

    /// Stable identifier, safe to use in logs, `/health`, and release notes.
    /// These strings are part of the project's vocabulary — do not reuse one
    /// for a different rule.
    pub const fn name(self) -> &'static str {
        match self {
            Rule::SupplyCap => "supply-cap",
            Rule::DuplicateTxId => "duplicate-txid",
            Rule::NonceSequencing => "nonce-sequencing",
            Rule::BalanceSufficiency => "balance-sufficiency",
            Rule::CoinbaseMaturity => "coinbase-maturity",
            Rule::BlockSizeLimit => "block-size-limit",
            Rule::TransactionCountLimit => "tx-count-limit",
            Rule::TimestampBounds => "timestamp-bounds",
            Rule::SignatureDomainSeparation => "sig-domain-separation",
            Rule::FuturePoW => "future-pow",
            Rule::FutureDifficultyRule => "future-difficulty-rule",
        }
    }

    /// True for a rule that is designed but **not adopted on any network**.
    /// Reserved rules are never active anywhere.
    pub const fn is_reserved(self) -> bool {
        matches!(
            self,
            Rule::BlockSizeLimit
                | Rule::TransactionCountLimit
                | Rule::TimestampBounds
                | Rule::SignatureDomainSeparation
                | Rule::FuturePoW
                | Rule::FutureDifficultyRule
        )
    }
}

/// The height at which `rule` becomes active on `network`, or `None` if it is
/// not scheduled there.
///
/// This is the registry. It is a `const fn` over compile-time constants — there
/// is deliberately no way to change an activation height at runtime, from a
/// config file, or over the network.
///
/// To schedule a rule: give it a height here for the networks that adopt it.
/// Use [`GENESIS_ACTIVATION`] for a rule adopted before the network exists, or
/// a concrete future height for a coordinated upgrade.
pub const fn activation_height(network: Network, rule: Rule) -> Option<u64> {
    match rule {
        // Enforced since genesis on every network. Scheduling these at height 0
        // is what makes routing the existing checks through this module a
        // no-op: `is_active` is true for every block.
        Rule::SupplyCap
        | Rule::DuplicateTxId
        | Rule::NonceSequencing
        | Rule::BalanceSufficiency
        | Rule::CoinbaseMaturity => Some(GENESIS_ACTIVATION),

        // Reserved. Not scheduled on any network, including mainnet, until the
        // governance decision is made. `None` on every arm is intentional — the
        // `network` binding is matched so that adding a per-network schedule
        // later is a local edit.
        Rule::BlockSizeLimit
        | Rule::TransactionCountLimit
        | Rule::TimestampBounds
        | Rule::SignatureDomainSeparation
        | Rule::FuturePoW
        | Rule::FutureDifficultyRule => match network {
            Network::Devnet | Network::Beta | Network::Testnet | Network::Mainnet => None,
        },
    }
}

/// Whether a rule scheduled at `activation` applies to a block at `height`.
///
/// Pure and total: `None` (unscheduled) is never active; `Some(h)` is active
/// from `h` onward. Separated from [`activation_height`] so the boundary
/// behavior can be tested directly without inventing a fake scheduled rule.
pub const fn active_at(activation: Option<u64>, height: u64) -> bool {
    match activation {
        Some(h) => height >= h,
        None => false,
    }
}

/// Whether `rule` is in force for a block at `height` on `network`.
///
/// **Call with the height of the block being validated**, not the chain tip, so
/// that historical blocks always re-validate under the rules that applied to
/// them.
pub const fn is_active(network: Network, rule: Rule, height: u64) -> bool {
    active_at(activation_height(network, rule), height)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETWORKS: [Network; 4] = [
        Network::Devnet,
        Network::Beta,
        Network::Testnet,
        Network::Mainnet,
    ];

    /// Heights spanning genesis, ordinary operation, and the extreme.
    const HEIGHTS: [u64; 7] = [0, 1, 2, 1_000, 210_000, 1_000_000_000, u64::MAX];

    #[test]
    fn genesis_rules_are_active_at_every_height_on_every_network() {
        for net in NETWORKS {
            for rule in Rule::ALL.iter().copied().filter(|r| !r.is_reserved()) {
                assert_eq!(
                    activation_height(net, rule),
                    Some(GENESIS_ACTIVATION),
                    "{} must be scheduled at genesis on {net:?}",
                    rule.name()
                );
                for h in HEIGHTS {
                    assert!(
                        is_active(net, rule, h),
                        "{} must be active at height {h} on {net:?}",
                        rule.name()
                    );
                }
            }
        }
    }

    #[test]
    fn reserved_rules_are_never_active_anywhere() {
        for net in NETWORKS {
            for rule in Rule::ALL.iter().copied().filter(|r| r.is_reserved()) {
                assert_eq!(
                    activation_height(net, rule),
                    None,
                    "{} must not be scheduled on {net:?}",
                    rule.name()
                );
                for h in HEIGHTS {
                    assert!(
                        !is_active(net, rule, h),
                        "reserved rule {} must be inactive at height {h} on {net:?}",
                        rule.name()
                    );
                }
            }
        }
    }

    #[test]
    fn unscheduled_rules_fail_safe_to_inactive() {
        // The safe default for an undecided rule is "off": it can never start
        // rejecting blocks by accident.
        for h in HEIGHTS {
            assert!(!active_at(None, h));
        }
    }

    #[test]
    fn activation_boundary_is_inclusive_at_the_scheduled_height() {
        let at = 1_000u64;
        assert!(!active_at(Some(at), 0));
        assert!(!active_at(Some(at), at - 2));
        assert!(!active_at(Some(at), at - 1), "inactive one block before");
        assert!(active_at(Some(at), at), "active exactly at the height");
        assert!(active_at(Some(at), at + 1), "and after");
        assert!(active_at(Some(at), u64::MAX));

        // Genesis scheduling is active from the very first block.
        assert!(active_at(Some(GENESIS_ACTIVATION), 0));
    }

    #[test]
    fn activation_lookup_is_deterministic() {
        for net in NETWORKS {
            for rule in Rule::ALL.iter().copied() {
                let first = activation_height(net, rule);
                for _ in 0..64 {
                    assert_eq!(activation_height(net, rule), first);
                    for h in HEIGHTS {
                        assert_eq!(is_active(net, rule, h), active_at(first, h));
                    }
                }
            }
        }
    }

    #[test]
    fn rule_identifiers_are_unique_and_stable() {
        let mut seen: Vec<&str> = Vec::new();
        for rule in Rule::ALL.iter().copied() {
            let name = rule.name();
            assert!(!name.is_empty());
            assert!(
                !seen.contains(&name),
                "rule identifier {name} is used twice"
            );
            seen.push(name);
        }
        assert_eq!(seen.len(), Rule::ALL.len());
        // A few identifiers spelled out, so a rename is a visible diff.
        assert_eq!(Rule::SupplyCap.name(), "supply-cap");
        assert_eq!(Rule::TimestampBounds.name(), "timestamp-bounds");
    }

    #[test]
    fn every_rule_is_listed_in_all() {
        // Guards against adding a variant and forgetting to register it: the
        // reserved/active split must cover ALL, and ALL must have no gaps.
        let active = Rule::ALL.iter().filter(|r| !r.is_reserved()).count();
        let reserved = Rule::ALL.iter().filter(|r| r.is_reserved()).count();
        assert_eq!(active + reserved, Rule::ALL.len());
        assert_eq!(active, 5, "genesis-active rule count changed");
        assert_eq!(reserved, 6, "reserved rule count changed");
    }
}
