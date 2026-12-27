//! Economic block validation — the final consensus layer (Economic-Consensus-v1
//! §5, §6, §7.2 E1/E3/E4/E5.3/E6/E7/E8, §13).
//!
//! **Phase 105 scope.** This module completes the economic consensus engine: it
//! decides whether an economic block (height `h ≥ 1`) is **fully consensus valid**
//! or **rejected**, using only the frozen rules. It orchestrates the earlier
//! phases without changing any of them:
//!
//! - **header ↔ body** Merkle commitment (E4);
//! - canonical body decode + size bound (E1/E3), via [`crate::block_body`];
//! - the deterministic UTXO transition **and** Ed25519 authorization (E2, E3,
//!   E5.1/2/4/5/6/7/8/9), via [`crate::utxo::apply_block_authorized`];
//! - **coinbase maturity** (E5.3) using the stored coin metadata;
//! - the **subsidy schedule / halving** ([`block_subsidy`]) and the **coinbase
//!   reward ceiling** `Σcoinbase ≤ subsidy + fees` (E6);
//! - **money conservation** (ordinary transactions create/destroy no value — E5.8,
//!   enforced in the transition) and the **issuance / supply cap** (E7, E8, §13).
//!
//! Everything here is a **pure, deterministic** function of `(parent UTXO set,
//! header, body, chain_id, cumulative issuance)`; no clock, randomness, or
//! map-iteration dependence. It does **not** modify the frozen header, any
//! serialization, `txid`/`wtxid`, the Merkle algorithm, the UTXO semantics, or the
//! authorization pipeline.
//!
//! **Still out of scope (later phases):** the persistent UTXO/undo database,
//! chain-reorg integration, mempool, wallet, RPC, body networking, and the public
//! economic testnet.
//!
//! # Issuance model (spec reconciliation)
//!
//! §8 states *"issuance counts subsidy only, never fees (fees recirculate existing
//! coins)."* The **net new coins** a block mints is therefore `Σcoinbase −
//! total_fees` (the subsidy actually claimed, `≤ block_subsidy(h)` by E6): the
//! fee-paying transactions destroy `total_fees` of circulating value that the
//! coinbase re-creates, so only the excess over fees is new issuance. Cumulative
//! issuance is the running sum of this quantity and is capped at
//! `MAX_SUPPLY_STARDUST`. This is the only reading consistent with the 40 M cap
//! (the schedule emits exactly 40 M of **subsidy**; counting recirculated fees as
//! issuance would spuriously exceed the cap). §7.2 E8's shorter phrasing
//! ("`I += Σ coinbase outputs`") is read in that light.

use std::collections::BTreeMap;

use crate::MAX_SUPPLY_STARDUST;
use crate::authorization::AuthError;
use crate::block_body::{BlockBody, MAX_BLOCK_BODY_BYTES};
use crate::header::CanonicalHeader;
use crate::types::{FINAL_SUBSIDY_HEIGHT, HALVING_INTERVAL_BLOCKS, INITIAL_BLOCK_REWARD_STARDUST};
use crate::utxo::{
    BlockAuthError, BlockUndo, OutPoint, UtxoError, UtxoSet, apply_block_authorized,
};

/// Blocks before a coinbase output becomes spendable (spec §1, §6.1). A coinbase
/// created at height `h` is spendable only in blocks of `height ≥ h +
/// COINBASE_MATURITY`.
pub const COINBASE_MATURITY: u64 = 100;

/// The era after which the (integer-halved) subsidy is unconditionally `0` (spec
/// §6.1). `INITIAL_BLOCK_REWARD_STARDUST >> 64` would be undefined, so eras `≥ 64`
/// short-circuit to `0`.
pub const SUBSIDY_ERA_LIMIT: u64 = 64;

// ---------------------------------------------------------------------------
// Subsidy schedule (spec §0, §6.1)
// ---------------------------------------------------------------------------

/// The block subsidy at `height`, in Stardust (spec §6.1). `block_subsidy(0) = 0`
/// (genesis mints nothing); for `h ≥ 1`, `era = (h − 1) / HALVING_INTERVAL_BLOCKS`
/// and the subsidy is `INITIAL_BLOCK_REWARD_STARDUST >> era` (integer halving),
/// `0` once `era ≥ SUBSIDY_ERA_LIMIT`, and `0` for every height after
/// `FINAL_SUBSIDY_HEIGHT` (940,000), where issuance reaches exactly the 40 M cap.
/// Integer-only, no floating point, exactly one value per height. Identical to
/// `crate::types::block_reward_stardust` (asserted by a test), reusing the same
/// `100 VLTR / 210 000 / FINAL_SUBSIDY_HEIGHT` constants.
pub fn block_subsidy(height: u64) -> u64 {
    if height == 0 || height > FINAL_SUBSIDY_HEIGHT {
        return 0;
    }
    let era = (height - 1) / HALVING_INTERVAL_BLOCKS;
    if era >= SUBSIDY_ERA_LIMIT {
        return 0;
    }
    INITIAL_BLOCK_REWARD_STARDUST >> era
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why an economic block is **not** fully consensus valid (spec §7.2, §13). State
/// and authorization failures keep their own typed sources; every economic-rule
/// failure is distinct.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum EconBlockError {
    /// A body was supplied for the bodyless genesis (`height == 0`, spec §0, §5).
    GenesisHasNoBody,
    /// The body is not the unique canonical encoding, or has a duplicate `txid`
    /// (E1/E3).
    NonCanonicalBody,
    /// The serialized body exceeds [`MAX_BLOCK_BODY_BYTES`] (E1, §11).
    BodyTooLarge { got: usize },
    /// `header.merkle_root` ≠ `BlockBody::merkle_root()` (E4).
    InvalidMerkleRoot {
        expected: [u8; 32],
        computed: [u8; 32],
    },
    /// A non-signature state-transition rule was violated (delegated to
    /// [`crate::utxo`]); includes money-creation (`Σout > Σin`).
    State(UtxoError),
    /// A non-coinbase input failed cryptographic authorization (delegated to
    /// [`crate::authorization`]).
    Authorization {
        tx_index: usize,
        input_index: usize,
        source: AuthError,
    },
    /// A spent coinbase output had not yet matured (E5.3, §6.1).
    PrematureCoinbaseSpend {
        op: OutPoint,
        height_created: u64,
        matures_at: u64,
        height: u64,
    },
    /// Summing the coinbase outputs overflowed `u64` (E7).
    CoinbaseSumOverflow,
    /// `subsidy + total_fees` overflowed `u64` (E7).
    RewardCeilingOverflow,
    /// The coinbase claimed **more** than `subsidy + fees` (E6, §13.1) — inflation.
    ExcessiveReward {
        claimed: u64,
        subsidy: u64,
        fees: u64,
        ceiling: u64,
    },
    /// The coinbase has no outputs although the block could claim a reward
    /// (E6): a coinbase may be empty only when `subsidy + total_fees == 0`.
    EmptyCoinbase { ceiling: u64 },
    /// Cumulative-issuance arithmetic overflowed / underflowed (E7).
    IssuanceOverflow,
    /// Cumulative issuance would exceed the supply cap (E8, §13.2).
    SupplyExceeded { would_be: u128, cap: u64 },
    /// A maturity-height computation overflowed `u64` (E7; only near `u64::MAX`).
    ArithmeticOverflow,
}

impl From<UtxoError> for EconBlockError {
    fn from(e: UtxoError) -> EconBlockError {
        EconBlockError::State(e)
    }
}

impl From<BlockAuthError> for EconBlockError {
    fn from(e: BlockAuthError) -> EconBlockError {
        match e {
            BlockAuthError::State(u) => EconBlockError::State(u),
            BlockAuthError::Authorization {
                tx_index,
                input_index,
                source,
            } => EconBlockError::Authorization {
                tx_index,
                input_index,
                source,
            },
        }
    }
}

impl core::fmt::Display for EconBlockError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for EconBlockError {}

// ---------------------------------------------------------------------------
// Outcome
// ---------------------------------------------------------------------------

/// The result of a **fully valid** economic block. Carries the child UTXO set and
/// undo (identical to [`crate::utxo::apply_block_authorized`]'s) plus the economic
/// accounting the caller needs to advance the chain.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EconBlockOutcome {
    /// The resulting child UTXO set.
    pub child: UtxoSet,
    /// The undo record that reverses this block exactly.
    pub undo: BlockUndo,
    /// Total transaction fees (E7).
    pub total_fees: u64,
    /// The block subsidy at this height (E6).
    pub subsidy: u64,
    /// Σ of the coinbase outputs actually claimed.
    pub coinbase_amount: u64,
    /// New coins minted this block = `coinbase_amount − total_fees` (may be
    /// negative if the miner forgoes fees, i.e. burns; §8).
    pub net_issuance: i128,
    /// Cumulative issuance after this block, `≤ MAX_SUPPLY_STARDUST` (E8).
    pub cumulative_issuance_after: u64,
}

// ---------------------------------------------------------------------------
// The deterministic economic validation pipeline (spec §7.2)
// ---------------------------------------------------------------------------

/// Validate an economic block against `parent` and the running
/// `cumulative_issuance_before`, returning the child state + economic accounting
/// if — and only if — the block is **fully consensus valid** (spec §7.2 E1–E8 in
/// order; frozen header §17 PoW/ASERT/MTP is assumed already accepted upstream).
///
/// Order: E1 canonical body + size → E4 header↔body Merkle → E2/E3/E5.1/2/4/5/6/7/8/9
/// UTXO transition + authorization → E5.3 coinbase maturity → E6 reward ceiling →
/// E8 issuance/supply cap. **Atomic:** any failure leaves `parent` untouched (the
/// transition runs on a clone). Deterministic and replayable.
pub fn validate_economic_block(
    parent: &UtxoSet,
    header: &CanonicalHeader,
    body: &BlockBody,
    chain_id: u32,
    cumulative_issuance_before: u64,
) -> Result<EconBlockOutcome, EconBlockError> {
    let height = header.height;
    if height == 0 {
        return Err(EconBlockError::GenesisHasNoBody);
    }

    // E1/E3: the body must be the unique canonical encoding within the size bound.
    let bytes = body.serialize();
    if bytes.len() > MAX_BLOCK_BODY_BYTES {
        return Err(EconBlockError::BodyTooLarge { got: bytes.len() });
    }
    match BlockBody::deserialize(&bytes) {
        Ok(decoded) if &decoded == body => {}
        _ => return Err(EconBlockError::NonCanonicalBody),
    }

    // E4: the frozen header commits exactly this body.
    let computed = body.merkle_root();
    if header.merkle_root != computed {
        return Err(EconBlockError::InvalidMerkleRoot {
            expected: header.merkle_root,
            computed,
        });
    }

    // E2, E3, E5.1/2/4/5/6/7/8/9: deterministic UTXO transition + authorization.
    let outcome = apply_block_authorized(parent, body, height, chain_id)?;
    let total_fees = outcome.total_fees;

    // E5.3: every spent coinbase output must be mature.
    check_coinbase_maturity(parent, body, height)?;

    // E6: coinbase reward ceiling `Σcoinbase ≤ subsidy + fees`.
    let coinbase_amount = coinbase_output_sum(body)?;
    let subsidy = block_subsidy(height);
    let ceiling = subsidy
        .checked_add(total_fees)
        .ok_or(EconBlockError::RewardCeilingOverflow)?;
    // A coinbase with no outputs is valid only when there is nothing to claim:
    // after the subsidy ends (height > FINAL_SUBSIDY_HEIGHT), in a block with no
    // fees. It mints nothing, so issuance is unchanged.
    if body.transactions[0].outputs.is_empty() && ceiling > 0 {
        return Err(EconBlockError::EmptyCoinbase { ceiling });
    }
    if coinbase_amount > ceiling {
        return Err(EconBlockError::ExcessiveReward {
            claimed: coinbase_amount,
            subsidy,
            fees: total_fees,
            ceiling,
        });
    }

    // E7/E8/§13: issuance = net new coins = Σcoinbase − fees; cap the running total.
    let net_issuance = coinbase_amount as i128 - total_fees as i128;
    let would_be = (cumulative_issuance_before as i128)
        .checked_add(net_issuance)
        .ok_or(EconBlockError::IssuanceOverflow)?;
    if would_be < 0 {
        // Cumulative issuance can never go negative on a valid chain.
        return Err(EconBlockError::IssuanceOverflow);
    }
    if would_be > MAX_SUPPLY_STARDUST as i128 {
        return Err(EconBlockError::SupplyExceeded {
            would_be: would_be as u128,
            cap: MAX_SUPPLY_STARDUST,
        });
    }
    let cumulative_issuance_after = would_be as u64;

    Ok(EconBlockOutcome {
        child: outcome.child,
        undo: outcome.undo,
        total_fees,
        subsidy,
        coinbase_amount,
        net_issuance,
        cumulative_issuance_after,
    })
}

/// Σ of the coinbase (`tx[0]`) output amounts, with **checked** arithmetic (E7).
/// The caller invokes this only after [`apply_block_authorized`] has confirmed
/// `tx[0]` is the coinbase.
fn coinbase_output_sum(body: &BlockBody) -> Result<u64, EconBlockError> {
    let mut sum: u64 = 0;
    for out in &body.transactions[0].outputs {
        sum = sum
            .checked_add(out.amount)
            .ok_or(EconBlockError::CoinbaseSumOverflow)?;
    }
    Ok(sum)
}

/// Enforce coinbase maturity (E5.3, §6.1): every non-coinbase input that spends a
/// coinbase output requires `height ≥ coin.height_created + COINBASE_MATURITY`.
///
/// Called after [`apply_block_authorized`] has succeeded, so every input resolves
/// unambiguously to exactly one coin — either a parent coin (metadata from
/// `parent`) or a coin created earlier in this block (only `tx[0]`, the coinbase,
/// creates `is_coinbase` coins, at this `height`).
fn check_coinbase_maturity(
    parent: &UtxoSet,
    body: &BlockBody,
    height: u64,
) -> Result<(), EconBlockError> {
    // Same-block created outpoint → is_coinbase (only tx[0]'s outputs are coinbase).
    let mut created: BTreeMap<OutPoint, bool> = BTreeMap::new();
    for (i, tx) in body.transactions.iter().enumerate() {
        let txid = tx.txid();
        for j in 0..tx.outputs.len() {
            created.insert(OutPoint::new(txid, j as u32), i == 0);
        }
    }

    for tx in body.transactions.iter().skip(1) {
        for inp in &tx.inputs {
            let op = OutPoint::new(inp.prev_txid, inp.prev_index);
            let (is_coinbase, height_created) = if let Some(coin) = parent.get(&op) {
                (coin.is_coinbase, coin.height_created)
            } else if let Some(&is_cb) = created.get(&op) {
                (is_cb, height) // created earlier in this block, at this height
            } else {
                // apply_block_authorized already resolved every input; unreachable.
                continue;
            };
            if is_coinbase {
                let matures_at = height_created
                    .checked_add(COINBASE_MATURITY)
                    .ok_or(EconBlockError::ArithmeticOverflow)?;
                if height < matures_at {
                    return Err(EconBlockError::PrematureCoinbaseSpend {
                        op,
                        height_created,
                        matures_at,
                        height,
                    });
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authorization::{TxSighashCache, pubkey_hash, sighash};
    use crate::block_body::{SEQUENCE_FINAL, TX_VERSION, Transaction, TxInput, TxOutput};
    use crate::utxo::Utxo;
    use ed25519_dalek::{Signer, SigningKey};

    const CHAIN_ID: u32 = 0x564C_5454;
    const SUBSIDY0: u64 = 10_000_000_000; // era-0 subsidy (100 VLTR)

    fn skey(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn out(amount: u64, pkh_byte: u8) -> TxOutput {
        TxOutput {
            amount,
            output_type: 0,
            pkh: [pkh_byte; 32],
        }
    }

    fn coinbase(height: u64, amount: u64) -> Transaction {
        Transaction::new_coinbase(height, [0u8; 24], vec![out(amount, 0xC0)])
    }

    fn coin(amount: u64, sk: &SigningKey, height: u64, is_coinbase: bool) -> Utxo {
        Utxo {
            amount,
            output_type: 0,
            pkh: pubkey_hash(&sk.verifying_key().to_bytes()),
            height_created: height,
            is_coinbase,
        }
    }

    fn signed_spend(
        sk: &SigningKey,
        prev: [u8; 32],
        index: u32,
        spent_amount: u64,
        outs: Vec<TxOutput>,
    ) -> Transaction {
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = Transaction {
            version: TX_VERSION,
            inputs: vec![TxInput {
                prev_txid: prev,
                prev_index: index,
                pubkey: pk,
                signature: [0u8; 64],
                sequence: SEQUENCE_FINAL,
            }],
            outputs: outs,
            locktime: 0,
        };
        let cache = TxSighashCache::new(&tx);
        let sh = sighash(&tx, &cache, 0, spent_amount, 0, &pkh, CHAIN_ID);
        tx.inputs[0].signature = sk.sign(&sh).to_bytes();
        tx
    }

    fn header_for(height: u64, body: &BlockBody) -> CanonicalHeader {
        CanonicalHeader {
            height,
            prev_hash: [0u8; 32],
            merkle_root: body.merkle_root(),
            timestamp: 0,
            nbits: 0,
            nonce: 0,
        }
    }

    // ---- subsidy schedule ----

    #[test]
    fn subsidy_schedule_matches_frozen_constants() {
        assert_eq!(block_subsidy(0), 0);
        assert_eq!(block_subsidy(1), SUBSIDY0);
        assert_eq!(block_subsidy(HALVING_INTERVAL_BLOCKS), SUBSIDY0); // last of era 0
        assert_eq!(block_subsidy(HALVING_INTERVAL_BLOCKS + 1), SUBSIDY0 / 2); // era 1
        assert_eq!(block_subsidy(2 * HALVING_INTERVAL_BLOCKS + 1), SUBSIDY0 / 4); // era 2
        assert_eq!(
            block_subsidy(4 * HALVING_INTERVAL_BLOCKS + 1),
            SUBSIDY0 / 16
        ); // era 4
        // The last reward: height 940,000, 6.25 VLTR. Every later height earns 0.
        assert_eq!(FINAL_SUBSIDY_HEIGHT, 940_000);
        assert_eq!(block_subsidy(FINAL_SUBSIDY_HEIGHT), 625_000_000);
        assert_eq!(block_subsidy(FINAL_SUBSIDY_HEIGHT + 1), 0);
        assert_eq!(block_subsidy(FINAL_SUBSIDY_HEIGHT + 2), 0);
        assert_eq!(block_subsidy(100 * HALVING_INTERVAL_BLOCKS + 1), 0);
        assert_eq!(block_subsidy(u64::MAX), 0);
    }

    #[test]
    fn subsidy_is_identical_to_frozen_block_reward() {
        for &h in &[
            0u64,
            1,
            2,
            210_000,
            210_001,
            420_000,
            420_001,
            840_000,
            840_001,
            939_999,
            940_000,
            940_001,
            940_002,
            1_000_000,
            1_050_000,
            1_050_001,
            50_000_000,
            u64::MAX,
        ] {
            assert_eq!(
                block_subsidy(h),
                crate::types::block_reward_stardust(h),
                "height {h}"
            );
        }
    }

    #[test]
    fn total_scheduled_issuance_is_exactly_the_cap() {
        // Height by height, so the real schedule is summed, cut-off included, and
        // the running total is checked against the cap at every step.
        let mut total: u128 = 0;
        for h in 1..=FINAL_SUBSIDY_HEIGHT {
            total += block_subsidy(h) as u128;
            assert!(
                total <= MAX_SUPPLY_STARDUST as u128,
                "over the cap at height {h}"
            );
        }
        // Exactly the cap: nothing short, nothing over.
        assert_eq!(total, MAX_SUPPLY_STARDUST as u128);
        // Nothing more is ever issued, so the cap is never exceeded afterwards.
        for h in FINAL_SUBSIDY_HEIGHT + 1..=FINAL_SUBSIDY_HEIGHT + 2 * HALVING_INTERVAL_BLOCKS {
            assert_eq!(block_subsidy(h), 0, "height {h}");
        }
    }

    // ---- positive ----

    #[test]
    fn valid_genesis_reward_block() {
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0)],
        };
        let header = header_for(1, &body);
        let r = validate_economic_block(&UtxoSet::new(), &header, &body, CHAIN_ID, 0).unwrap();
        assert_eq!(r.subsidy, SUBSIDY0);
        assert_eq!(r.total_fees, 0);
        assert_eq!(r.coinbase_amount, SUBSIDY0);
        assert_eq!(r.net_issuance, SUBSIDY0 as i128);
        assert_eq!(r.cumulative_issuance_after, SUBSIDY0);
    }

    #[test]
    fn valid_halving_boundary_block() {
        // First block of era 1 pays the halved subsidy.
        let h = HALVING_INTERVAL_BLOCKS + 1;
        let body = BlockBody {
            transactions: vec![coinbase(h, SUBSIDY0 / 2)],
        };
        let header = header_for(h, &body);
        let r = validate_economic_block(&UtxoSet::new(), &header, &body, CHAIN_ID, 0).unwrap();
        assert_eq!(r.subsidy, SUBSIDY0 / 2);
        assert_eq!(r.coinbase_amount, SUBSIDY0 / 2);
    }

    #[test]
    fn valid_fee_inclusion_block() {
        // Parent coin 1000; a tx pays 900 (fee 100); coinbase claims subsidy + 100.
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin(1000, &sk, 0, false))]);
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0 + 100), pay],
        };
        let header = header_for(1, &body);
        let r = validate_economic_block(&parent, &header, &body, CHAIN_ID, 0).unwrap();
        assert_eq!(r.total_fees, 100);
        assert_eq!(r.coinbase_amount, SUBSIDY0 + 100);
        assert_eq!(r.net_issuance, SUBSIDY0 as i128); // fees recirculate; net = subsidy
        assert_eq!(r.cumulative_issuance_after, SUBSIDY0);
    }

    #[test]
    fn under_claiming_the_reward_is_valid() {
        // §6.1: claiming less than subsidy + fees is valid (forgoes the remainder).
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0 - 5)],
        };
        let header = header_for(1, &body);
        let r = validate_economic_block(&UtxoSet::new(), &header, &body, CHAIN_ID, 0).unwrap();
        assert_eq!(r.net_issuance, (SUBSIDY0 - 5) as i128);
    }

    #[test]
    fn valid_mature_coinbase_spend() {
        // A coinbase created at height 1 is spendable at height 1 + 100 = 101.
        let sk = skey(7);
        let cb_op = OutPoint::new([0xAAu8; 32], 0);
        let parent = UtxoSet::from_entries([(cb_op, coin(500, &sk, 1, true))]);
        let pay = signed_spend(&sk, [0xAAu8; 32], 0, 500, vec![out(400, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(101, SUBSIDY0 + 100), pay],
        };
        let header = header_for(101, &body);
        let r = validate_economic_block(&parent, &header, &body, CHAIN_ID, 0).unwrap();
        assert_eq!(r.total_fees, 100);
    }

    #[test]
    fn deterministic_replay_yields_identical_outcome() {
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin(1000, &sk, 0, false))]);
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0 + 100), pay],
        };
        let header = header_for(1, &body);
        let a = validate_economic_block(&parent, &header, &body, CHAIN_ID, 0).unwrap();
        let b = validate_economic_block(&parent, &header, &body, CHAIN_ID, 0).unwrap();
        assert_eq!(a, b);
    }

    // ---- negative ----

    #[test]
    fn bad_merkle_root_is_rejected() {
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0)],
        };
        let mut header = header_for(1, &body);
        header.merkle_root[0] ^= 0xFF;
        assert!(matches!(
            validate_economic_block(&UtxoSet::new(), &header, &body, CHAIN_ID, 0),
            Err(EconBlockError::InvalidMerkleRoot { .. })
        ));
    }

    #[test]
    fn excessive_reward_is_rejected() {
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0 + 1)], // 1 over subsidy, no fees
        };
        let header = header_for(1, &body);
        assert!(matches!(
            validate_economic_block(&UtxoSet::new(), &header, &body, CHAIN_ID, 0),
            Err(EconBlockError::ExcessiveReward { .. })
        ));
    }

    #[test]
    fn incorrect_halving_is_rejected_as_excessive() {
        // Era-1 block claiming the era-0 subsidy over-claims.
        let h = HALVING_INTERVAL_BLOCKS + 1;
        let body = BlockBody {
            transactions: vec![coinbase(h, SUBSIDY0)],
        };
        let header = header_for(h, &body);
        assert!(matches!(
            validate_economic_block(&UtxoSet::new(), &header, &body, CHAIN_ID, 0),
            Err(EconBlockError::ExcessiveReward { .. })
        ));
    }

    #[test]
    fn fee_mismatch_over_claim_is_rejected_as_excessive() {
        // Actual fee is 100, but the coinbase claims subsidy + 101.
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin(1000, &sk, 0, false))]);
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0 + 101), pay],
        };
        let header = header_for(1, &body);
        assert!(matches!(
            validate_economic_block(&parent, &header, &body, CHAIN_ID, 0),
            Err(EconBlockError::ExcessiveReward { .. })
        ));
    }

    #[test]
    fn premature_coinbase_spend_is_rejected() {
        // A coinbase created at height 1 spent at height 100 (< 1 + 100).
        let sk = skey(7);
        let cb_op = OutPoint::new([0xAAu8; 32], 0);
        let parent = UtxoSet::from_entries([(cb_op, coin(500, &sk, 1, true))]);
        let pay = signed_spend(&sk, [0xAAu8; 32], 0, 500, vec![out(400, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(100, SUBSIDY0 + 100), pay],
        };
        let header = header_for(100, &body);
        assert!(matches!(
            validate_economic_block(&parent, &header, &body, CHAIN_ID, 0),
            Err(EconBlockError::PrematureCoinbaseSpend {
                matures_at: 101,
                height: 100,
                ..
            })
        ));
    }

    #[test]
    fn maturity_boundary_off_by_one() {
        // Created at height 10 ⇒ spendable at 110, not 109.
        let sk = skey(7);
        let cb_op = OutPoint::new([0xAAu8; 32], 0);
        let parent = UtxoSet::from_entries([(cb_op, coin(500, &sk, 10, true))]);
        let pay = signed_spend(&sk, [0xAAu8; 32], 0, 500, vec![out(400, 0x55)]);

        let body109 = BlockBody {
            transactions: vec![coinbase(109, SUBSIDY0 + 100), pay.clone()],
        };
        assert!(matches!(
            validate_economic_block(&parent, &header_for(109, &body109), &body109, CHAIN_ID, 0),
            Err(EconBlockError::PrematureCoinbaseSpend { .. })
        ));

        let body110 = BlockBody {
            transactions: vec![coinbase(110, SUBSIDY0 + 100), pay],
        };
        assert!(
            validate_economic_block(&parent, &header_for(110, &body110), &body110, CHAIN_ID, 0)
                .is_ok()
        );
    }

    #[test]
    fn reward_ceiling_overflow_is_rejected() {
        // A gigantic fee makes subsidy + fees overflow u64.
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin(u64::MAX - 1, &sk, 0, false))]);
        // Spend nearly all of it to a 1-Stardust output ⇒ fee ≈ u64::MAX.
        let pay = signed_spend(&sk, [0x22u8; 32], 0, u64::MAX - 1, vec![out(1, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, 1), pay],
        };
        let header = header_for(1, &body);
        assert!(matches!(
            validate_economic_block(&parent, &header, &body, CHAIN_ID, 0),
            Err(EconBlockError::RewardCeilingOverflow)
        ));
    }

    #[test]
    fn supply_cap_exceeded_is_rejected() {
        // The chain is already at the cap; any new subsidy pushes it over.
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0)],
        };
        let header = header_for(1, &body);
        assert!(matches!(
            validate_economic_block(
                &UtxoSet::new(),
                &header,
                &body,
                CHAIN_ID,
                MAX_SUPPLY_STARDUST
            ),
            Err(EconBlockError::SupplyExceeded { .. })
        ));
    }

    #[test]
    fn final_block_reaches_the_cap_exactly_and_not_one_stardust_more() {
        // Height 940,000 pays the last subsidy, 6.25 VLTR. With every earlier
        // subsidy already issued, it lands cumulative issuance exactly on the cap.
        let last = block_subsidy(FINAL_SUBSIDY_HEIGHT);
        assert_eq!(last, 625_000_000);
        let body = BlockBody {
            transactions: vec![coinbase(FINAL_SUBSIDY_HEIGHT, last)],
        };
        let header = header_for(FINAL_SUBSIDY_HEIGHT, &body);
        let before = MAX_SUPPLY_STARDUST - last;
        let ok = validate_economic_block(&UtxoSet::new(), &header, &body, CHAIN_ID, before)
            .expect("the final subsidy completes the supply exactly");
        assert_eq!(ok.subsidy, last);
        assert_eq!(ok.cumulative_issuance_after, MAX_SUPPLY_STARDUST);

        // One stardust more of prior issuance puts the same block over the cap.
        assert!(matches!(
            validate_economic_block(&UtxoSet::new(), &header, &body, CHAIN_ID, before + 1),
            Err(EconBlockError::SupplyExceeded { would_be, cap })
                if would_be == MAX_SUPPLY_STARDUST as u128 + 1 && cap == MAX_SUPPLY_STARDUST
        ));

        // After the final height there is no subsidy: claiming even one stardust
        // is an excessive reward, though the supply is far below the cap.
        let after = FINAL_SUBSIDY_HEIGHT + 1;
        let body = BlockBody {
            transactions: vec![coinbase(after, 1)],
        };
        let header = header_for(after, &body);
        assert!(matches!(
            validate_economic_block(&UtxoSet::new(), &header, &body, CHAIN_ID, 0),
            Err(EconBlockError::ExcessiveReward { .. })
        ));
    }

    #[test]
    fn money_creation_in_ordinary_tx_is_a_state_error() {
        // Σout > Σin ⇒ the transition rejects it (not an economic-reward error).
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin(1000, &sk, 0, false))]);
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(2000, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, 1), pay],
        };
        let header = header_for(1, &body);
        assert!(matches!(
            validate_economic_block(&parent, &header, &body, CHAIN_ID, 0),
            Err(EconBlockError::State(UtxoError::OutputsExceedInputs { .. }))
        ));
    }

    #[test]
    fn bad_signature_is_an_authorization_error() {
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin(1000, &sk, 0, false))]);
        let mut pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)]);
        pay.inputs[0].signature[0] ^= 0xFF;
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0 + 100), pay],
        };
        let header = header_for(1, &body);
        assert!(matches!(
            validate_economic_block(&parent, &header, &body, CHAIN_ID, 0),
            Err(EconBlockError::Authorization {
                source: AuthError::SignatureVerificationFailed,
                ..
            })
        ));
    }

    #[test]
    fn genesis_height_with_a_body_is_rejected() {
        let body = BlockBody {
            transactions: vec![coinbase(0, 0)],
        };
        let header = header_for(0, &body);
        assert_eq!(
            validate_economic_block(&UtxoSet::new(), &header, &body, CHAIN_ID, 0),
            Err(EconBlockError::GenesisHasNoBody)
        );
    }

    // ---- regression: earlier phases are unchanged ----

    #[test]
    fn regression_transition_matches_apply_block_authorized() {
        // The economic validator's child/undo/fees are exactly the authorized
        // transition's — it only adds economic gates, it does not alter UTXO or
        // authorization results.
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin(1000, &sk, 0, false))]);
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0 + 100), pay],
        };
        let header = header_for(1, &body);
        let econ = validate_economic_block(&parent, &header, &body, CHAIN_ID, 0).unwrap();
        let auth = apply_block_authorized(&parent, &body, 1, CHAIN_ID).unwrap();
        assert_eq!(econ.child, auth.child);
        assert_eq!(econ.undo, auth.undo);
        assert_eq!(econ.total_fees, auth.total_fees);
    }

    #[test]
    fn regression_serialization_and_merkle_are_stable() {
        // The P102 golden body merkle root is unchanged by this phase.
        let cb = Transaction::new_coinbase(1, [0u8; 24], vec![out(SUBSIDY0, 0x11)]);
        let pay = Transaction {
            version: TX_VERSION,
            inputs: vec![TxInput {
                prev_txid: [0x22u8; 32],
                prev_index: 0,
                pubkey: [0x33u8; 32],
                signature: [0x44u8; 64],
                sequence: SEQUENCE_FINAL,
            }],
            outputs: vec![out(5_000_000_000, 0x55)],
            locktime: 0,
        };
        let body = BlockBody {
            transactions: vec![cb, pay],
        };
        let root: String = body
            .merkle_root()
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect();
        assert_eq!(
            root,
            "3258066711fd1dee39e6fbf5e5c494e4d17b5228c06d4b1c925683330bbe75fd"
        );
    }

    #[test]
    fn atomicity_parent_unchanged_on_any_rejection() {
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin(1000, &sk, 0, false))]);
        let before = parent.commitment();
        // Excessive reward ⇒ reject; parent must be untouched.
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0 + 999), pay],
        };
        let header = header_for(1, &body);
        assert!(validate_economic_block(&parent, &header, &body, CHAIN_ID, 0).is_err());
        assert_eq!(parent.commitment(), before);
    }

    // ---- G-02 / C-39: block-body size boundary ----

    /// G-02 / C-39 boundary fixture: a fully economically valid height-1 body of
    /// one coinbase plus 29 one-input signed spends. The first 28 spends carry 837
    /// outputs each and the last carries `839 + extra_outputs`, so the 30
    /// transactions hold `24_276 + extra_outputs` outputs in total. Every ordinary
    /// output is 1 Stardust, and each spend consumes its own 1,000-Stardust parent
    /// coin at a distinct outpoint (distinct `prev_txid`), so every transaction is
    /// unique. The coinbase claims exactly `SUBSIDY0 + total_fees`, with the fees
    /// summed from the fixture itself.
    ///
    /// With `extra_outputs = 0` the canonical body is exactly
    /// `MAX_BLOCK_BODY_BYTES`; each extra output adds `OUTPUT_LEN` (41) bytes.
    fn g02_c39_fixture(extra_outputs: usize) -> (UtxoSet, CanonicalHeader, BlockBody, u64) {
        const SPENDS: usize = 29;
        const PARENT_AMOUNT: u64 = 1_000;
        let sk = skey(7);
        let mut entries = Vec::with_capacity(SPENDS);
        let mut spends = Vec::with_capacity(SPENDS);
        let mut total_fees = 0u64;
        for i in 0..SPENDS {
            let outputs = if i + 1 < SPENDS {
                837
            } else {
                839 + extra_outputs
            };
            let mut prev = [0xB0u8; 32];
            prev[31] = i as u8;
            entries.push((OutPoint::new(prev, 0), coin(PARENT_AMOUNT, &sk, 0, false)));
            spends.push(signed_spend(
                &sk,
                prev,
                0,
                PARENT_AMOUNT,
                vec![out(1, 0x55); outputs],
            ));
            total_fees += PARENT_AMOUNT - outputs as u64;
        }
        let mut transactions = vec![coinbase(1, SUBSIDY0 + total_fees)];
        transactions.extend(spends);
        let body = BlockBody { transactions };
        let header = header_for(1, &body);
        (UtxoSet::from_entries(entries), header, body, total_fees)
    }

    #[test]
    fn g02_c39_body_of_exactly_max_block_body_bytes_is_valid() {
        let (parent, header, body, total_fees) = g02_c39_fixture(0);
        assert_eq!(body.transactions.len(), 30);
        assert!(body.transactions.iter().all(|tx| tx.inputs.len() == 1));
        assert_eq!(
            body.transactions
                .iter()
                .map(|tx| tx.outputs.len())
                .sum::<usize>(),
            24_276
        );
        assert_eq!(total_fees, 28 * 163 + 161);

        // The boundary itself: exactly at the limit.
        assert_eq!(body.serialize().len(), MAX_BLOCK_BODY_BYTES);

        let r = validate_economic_block(&parent, &header, &body, CHAIN_ID, 0)
            .expect("a valid body of exactly MAX_BLOCK_BODY_BYTES is accepted");
        assert_eq!(r.total_fees, total_fees);
        assert_eq!(r.coinbase_amount, SUBSIDY0 + total_fees);
        assert_eq!(r.net_issuance, SUBSIDY0 as i128);
    }

    #[test]
    fn g02_c39_body_one_output_over_max_block_body_bytes_is_rejected() {
        // Same fixture with exactly one more ordinary output (fees and the
        // coinbase claim adjusted to match), so only the size rule is violated.
        let (parent, header, body, total_fees) = g02_c39_fixture(1);
        assert_eq!(
            body.transactions
                .iter()
                .map(|tx| tx.outputs.len())
                .sum::<usize>(),
            24_277
        );
        assert_eq!(total_fees, 28 * 163 + 160);

        let size = body.serialize().len();
        assert_eq!(size, MAX_BLOCK_BODY_BYTES + 41);
        assert!(size > MAX_BLOCK_BODY_BYTES);

        let r = validate_economic_block(&parent, &header, &body, CHAIN_ID, 0);
        assert!(
            matches!(r, Err(EconBlockError::BodyTooLarge { got }) if got == size),
            "expected BodyTooLarge {{ got: {size} }}, got {:?}",
            r.err()
        );
    }

    // ---- post-subsidy empty coinbase (E6) ----

    const LAST: u64 = FINAL_SUBSIDY_HEIGHT;

    fn empty_coinbase(height: u64) -> Transaction {
        Transaction::new_coinbase(height, [0u8; 24], Vec::new())
    }

    fn check(
        parent: &UtxoSet,
        height: u64,
        txs: Vec<Transaction>,
        cum: u64,
    ) -> Result<EconBlockOutcome, EconBlockError> {
        let body = BlockBody { transactions: txs };
        validate_economic_block(parent, &header_for(height, &body), &body, CHAIN_ID, cum)
    }

    #[test]
    fn at_the_last_subsidy_height_the_reward_is_claimable_and_an_empty_coinbase_is_refused() {
        let before = MAX_SUPPLY_STARDUST - block_subsidy(LAST);
        let ok = check(
            &UtxoSet::new(),
            LAST,
            vec![coinbase(LAST, block_subsidy(LAST))],
            before,
        )
        .unwrap();
        assert_eq!(ok.cumulative_issuance_after, MAX_SUPPLY_STARDUST);
        assert_eq!(
            check(&UtxoSet::new(), LAST, vec![empty_coinbase(LAST)], before),
            Err(EconBlockError::EmptyCoinbase {
                ceiling: block_subsidy(LAST)
            })
        );
    }

    /// M-09: THE COINBASE RULE THIS IMPLEMENTATION ACTUALLY ENFORCES.
    ///
    /// `coinbase_output_sum` adds `out.amount` and reads no recipient field, and
    /// nothing else in [`validate_economic_block`] looks at one: consensus caps
    /// what a coinbase may claim, never who it pays. A miner choosing their own
    /// payout address is the point of proof of work, so this is the correct rule
    /// and not a gap.
    ///
    /// It is written because the consensus-surface document cited
    /// `wrong_coinbase_amount_rejected` for a "coinbase recipient" row. That test
    /// varies the AMOUNT: it passes whether or not a recipient rule exists, so it
    /// demonstrates nothing about one. This is the positive control for the real
    /// rule, together with the negative control that the ceiling is enforced on
    /// the amount regardless of recipient.
    ///
    /// Deliberately, adding a recipient restriction would FAIL this test. A
    /// documentation correction must not smuggle in a new consensus rule, and a
    /// future change that does will have to say so here, in the open.
    #[test]
    fn m09_the_coinbase_recipient_is_unconstrained_and_only_the_amount_is_capped() {
        let height = 1u64;
        let subsidy = block_subsidy(height);
        assert_eq!(subsidy, SUBSIDY0, "era-0 subsidy, so the ceiling is known");

        // POSITIVE: every recipient is accepted, with an identical outcome.
        let mut after = Vec::new();
        for pkh_byte in [0x00u8, 0x01, 0x7f, 0xc0, 0xfe, 0xff] {
            let tx = Transaction::new_coinbase(height, [0u8; 24], vec![out(subsidy, pkh_byte)]);
            let ok = check(&UtxoSet::new(), height, vec![tx], 0)
                .unwrap_or_else(|e| panic!("recipient {pkh_byte:#04x} was refused: {e:?}"));
            assert_eq!(ok.coinbase_amount, subsidy);
            assert_eq!(ok.net_issuance, i128::from(subsidy));
            after.push(ok.cumulative_issuance_after);
        }
        assert!(
            after.windows(2).all(|w| w[0] == w[1]),
            "the recipient changed the economic outcome: {after:?}"
        );

        // POSITIVE: one coinbase split across two different recipients.
        let split = Transaction::new_coinbase(
            height,
            [0u8; 24],
            vec![out(subsidy / 2, 0x11), out(subsidy - subsidy / 2, 0x22)],
        );
        let ok = check(&UtxoSet::new(), height, vec![split], 0)
            .expect("a coinbase paying two different recipients must be accepted");
        assert_eq!(ok.coinbase_amount, subsidy);
        assert_eq!(ok.net_issuance, i128::from(subsidy));

        // NEGATIVE: the cap is on the amount, and one stardust over is refused
        // no matter who is paid -- including the recipients just accepted.
        for pkh_byte in [0x11u8, 0xc0] {
            let over =
                Transaction::new_coinbase(height, [0u8; 24], vec![out(subsidy + 1, pkh_byte)]);
            assert_eq!(
                check(&UtxoSet::new(), height, vec![over], 0),
                Err(EconBlockError::ExcessiveReward {
                    claimed: subsidy + 1,
                    subsidy,
                    fees: 0,
                    ceiling: subsidy,
                }),
                "recipient {pkh_byte:#04x} must not change the ceiling"
            );
        }
    }

    #[test]
    fn after_the_subsidy_a_fee_less_block_takes_an_empty_coinbase_and_mints_nothing() {
        for h in [
            LAST + 1,
            LAST + 2,
            1_000_000,
            LAST + 2 * HALVING_INTERVAL_BLOCKS,
        ] {
            assert_eq!(block_subsidy(h), 0);
            let ok = check(
                &UtxoSet::new(),
                h,
                vec![empty_coinbase(h)],
                MAX_SUPPLY_STARDUST,
            )
            .unwrap_or_else(|e| panic!("height {h}: {e:?}"));
            assert_eq!((ok.subsidy, ok.total_fees, ok.coinbase_amount), (0, 0, 0));
            assert_eq!(ok.net_issuance, 0);
            assert_eq!(
                ok.cumulative_issuance_after, MAX_SUPPLY_STARDUST,
                "issuance unchanged"
            );
        }
        let h = LAST + 1;
        // A zero-value output is still no output at all to consensus: refused.
        assert!(matches!(
            check(
                &UtxoSet::new(),
                h,
                vec![coinbase(h, 0)],
                MAX_SUPPLY_STARDUST
            ),
            Err(EconBlockError::State(
                crate::utxo::UtxoError::AmountOutOfRange { amount: 0 }
            ))
        ));
        // Claiming anything with nothing to claim is still inflation.
        assert!(matches!(
            check(
                &UtxoSet::new(),
                h,
                vec![coinbase(h, 1)],
                MAX_SUPPLY_STARDUST
            ),
            Err(EconBlockError::ExcessiveReward { ceiling: 0, .. })
        ));
    }

    #[test]
    fn after_the_subsidy_a_block_with_fees_must_claim_with_an_output() {
        let h = LAST + 1;
        let sk = skey(9);
        let op = OutPoint::new([0x33u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin(1000, &sk, 0, false))]);
        let pay = || signed_spend(&sk, [0x33u8; 32], 0, 1000, vec![out(900, 0x55)]);
        // Fees of 100 are claimable, so an empty coinbase is refused.
        assert_eq!(
            check(
                &parent,
                h,
                vec![empty_coinbase(h), pay()],
                MAX_SUPPLY_STARDUST
            ),
            Err(EconBlockError::EmptyCoinbase { ceiling: 100 })
        );
        // Claiming the fees in full: no new coins.
        let full = check(
            &parent,
            h,
            vec![coinbase(h, 100), pay()],
            MAX_SUPPLY_STARDUST,
        )
        .unwrap();
        assert_eq!((full.coinbase_amount, full.net_issuance), (100, 0));
        assert_eq!(full.cumulative_issuance_after, MAX_SUPPLY_STARDUST);
        // Under-claiming is still allowed, and the remainder is forgone.
        let under = check(
            &parent,
            h,
            vec![coinbase(h, 40), pay()],
            MAX_SUPPLY_STARDUST,
        )
        .unwrap();
        assert_eq!(under.net_issuance, -60);
        assert_eq!(under.cumulative_issuance_after, MAX_SUPPLY_STARDUST - 60);
        // Over-claiming the fees is still refused.
        assert!(matches!(
            check(
                &parent,
                h,
                vec![coinbase(h, 101), pay()],
                MAX_SUPPLY_STARDUST
            ),
            Err(EconBlockError::ExcessiveReward { .. })
        ));
    }

    #[test]
    fn an_empty_coinbase_is_refused_wherever_a_subsidy_exists() {
        for h in [1, HALVING_INTERVAL_BLOCKS + 1, LAST] {
            assert!(matches!(
                check(&UtxoSet::new(), h, vec![empty_coinbase(h)], 0),
                Err(EconBlockError::EmptyCoinbase { .. })
            ));
        }
    }

    #[test]
    fn the_scheduled_maximum_is_still_exactly_forty_million_vltr() {
        let total: u128 = (1..=LAST + 10).map(|h| block_subsidy(h) as u128).sum();
        assert_eq!(total, MAX_SUPPLY_STARDUST as u128);
        assert_eq!(MAX_SUPPLY_STARDUST, 40_000_000 * crate::STARDUST_PER_VLTR);
    }
}
