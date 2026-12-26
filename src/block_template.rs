//! Deterministic block templates and miner integration (Phase 114).
//!
//! **Candidate construction only — no consensus rule is defined, changed, or
//! duplicated here.** This module joins two already-frozen pieces: the Phase-112
//! [`crate::econ_mempool::Mempool`] (which transactions are *currently* valid) and
//! the Phase-108 [`crate::econ_chain::EconomicChain`] (the authoritative active
//! chain). It turns them into a **candidate block** a miner can grind, so mining no
//! longer produces empty blocks. Consensus remains the sole authority: a template is
//! only a proposal, and it is accepted (or rejected) exclusively by
//! [`crate::econ_block::validate_economic_block`] via
//! [`EconomicChain::connect_block`].
//!
//! Everything economic is **reused, never re-implemented**:
//!
//! - the subsidy schedule — [`crate::econ_block::block_subsidy`];
//! - fees — the fee each transaction already carries from mempool admission
//!   (`Σinputs − Σoutputs`, computed by [`crate::utxo::apply_block_authorized`]);
//! - transaction selection — the mempool's own deterministic dependency-respecting
//!   [`Mempool::block_template`];
//! - serialization / Merkle commitment — [`crate::block_body`];
//! - the difficulty target, the timestamp policy, and the proof-of-work hash — the
//!   frozen [`crate::asert`], [`crate::frozen_runtime::candidate_timestamp`],
//!   [`crate::compact_target`], and [`crate::block_validation::header_pow_hash`].
//!
//! # Determinism
//!
//! `build` is a pure function of `(active economic tip, mempool contents, config,
//! now)`. The selection order comes from the mempool (fee-rate greedy, ties broken by
//! `txid`, parents always before children); the template truncates that order at the
//! first transaction that does not fit, so the result never depends on iteration
//! order or insertion history. The same chain + mempool + `now` always yields a
//! byte-identical body and Merkle root.
//!
//! # Miner integration
//!
//! A miner consumes a [`MiningTemplate`] — height, parent, Merkle root, timestamp,
//! `nBits`, target — and **nothing about how transactions were selected**. It grinds
//! nonces with the unchanged proof-of-work primitives ([`grind`]) and returns a
//! nonce; [`BlockTemplate::assemble`] turns an accepted nonce into a [`MinedBlock`]
//! and [`submit_mined`] hands it to the chain, which validates it exactly as it
//! validates a block from the network.
//!
//! # Staleness
//!
//! A template is bound to the parent it was built on and to a fingerprint of the
//! mempool it was built from ([`TemplateBinding`]). [`BlockTemplate::is_stale`]
//! reports whether the tip moved (new block, disconnect, reorganization) or the
//! mempool changed, and [`mine_next_block`] refuses to submit a stale candidate
//! ([`TemplateError::Stale`]) — a stale template is never mined further.
//!
//! # Scope
//!
//! In-memory candidate construction. No wallet, no user-facing RPC, no pool
//! protocol: those remain deferred.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::MAX_SUPPLY_STARDUST;
use crate::asert::asert_next_target;
use crate::block_body::{BlockBody, MAX_BLOCK_BODY_BYTES, Transaction, TxOutput};
use crate::block_validation::header_pow_hash;
use crate::compact_target::{decode_compact_target, encode_compact_target};
use crate::econ_block::block_subsidy;
use crate::econ_chain::{ChainIntegrationError, ConnectOutcome, EconomicChain, HeaderId};
use crate::econ_mempool::{Mempool, Txid};
use crate::frozen_runtime::candidate_timestamp;
use crate::header::{CanonicalHeader, HEADER_LEN};
use crate::pow_compare::hash_meets_target;
use crate::types::median_time_past;
use crate::u256::U256;
use crate::utxo::MIN_OUTPUT_STARDUST;
use crate::veltrishash::VeltrisHashParams;

/// Bytes the body's `tx_count` prefix costs (spec §6: `tx_count u32 LE ‖ tx…`).
pub const BODY_COUNT_PREFIX_BYTES: usize = 4;

/// Domain tag for the mempool fingerprint (a staleness key, not consensus).
const FINGERPRINT_TAG: &[u8] = b"Veltris/block-template/mempool-fingerprint/1";

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Template-construction policy. Every bound is a *policy* bound at or below the
/// consensus limit; the consensus limit ([`MAX_BLOCK_BODY_BYTES`]) is always
/// applied in addition, so a template can never exceed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TemplateConfig {
    /// Public-key hash the coinbase pays.
    pub payout_pkh: [u8; 32],
    /// Output type of the coinbase payout (`0` = P2PKH-Ed25519).
    pub payout_output_type: u8,
    /// The 24-byte coinbase tag (`coinbase_data = height_le(8) ‖ tag(24)`).
    pub coinbase_tag: [u8; 24],
    /// Maximum serialized body size, clamped to [`MAX_BLOCK_BODY_BYTES`].
    pub max_block_bytes: usize,
    /// Maximum block weight. Veltris has no witness discount — weight is the
    /// serialized size — so this is a second, independently configurable bound over
    /// the same quantity, never a laxer one.
    pub max_block_weight: usize,
    /// Maximum number of transactions in the block, **including** the coinbase.
    pub max_block_txs: usize,
    /// Whether the coinbase claims the fees of the included transactions. When
    /// `false` the fees are forgone (burned), which E6 allows. After the subsidy
    /// ends that leaves nothing to claim from a block with fees, and a coinbase
    /// must then still claim at least one stardust: building such a template fails
    /// with [`TemplateError::ForgoneReward`].
    pub claim_fees: bool,
    /// Whether a template with no mempool transactions is allowed. When `false`,
    /// building an empty template fails with [`TemplateError::EmptyMempool`].
    pub allow_empty: bool,
}

impl Default for TemplateConfig {
    fn default() -> TemplateConfig {
        TemplateConfig {
            payout_pkh: [0u8; 32],
            payout_output_type: 0,
            coinbase_tag: [0u8; 24],
            max_block_bytes: MAX_BLOCK_BODY_BYTES,
            max_block_weight: MAX_BLOCK_BODY_BYTES,
            max_block_txs: 10_000,
            claim_fees: true,
            allow_empty: true,
        }
    }
}

impl TemplateConfig {
    /// The default policy paying `pkh`.
    pub fn for_payout(pkh: [u8; 32]) -> TemplateConfig {
        TemplateConfig {
            payout_pkh: pkh,
            ..TemplateConfig::default()
        }
    }

    /// The effective serialized-size cap: the policy bound, never above the
    /// consensus bound.
    pub fn effective_byte_cap(&self) -> usize {
        self.max_block_bytes.min(MAX_BLOCK_BODY_BYTES)
    }

    /// The effective weight cap: the policy bound, never above the consensus bound.
    pub fn effective_weight_cap(&self) -> usize {
        self.max_block_weight.min(MAX_BLOCK_BODY_BYTES)
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why a block template could not be built (or could not be used). Every failure
/// class is distinct.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TemplateError {
    /// No mempool transaction was selected and the policy forbids an empty block.
    EmptyMempool,
    /// The template no longer describes the current chain/mempool state.
    Stale {
        /// The parent the template was built on.
        expected_parent: HeaderId,
        /// The parent the chain has now.
        actual_parent: HeaderId,
    },
    /// A configured or consensus resource bound makes the template impossible.
    ResourceLimit {
        /// Which bound (`"block_txs"`, `"block_bytes"`, `"block_weight"`).
        what: &'static str,
        /// The value required.
        got: usize,
        /// The bound.
        max: usize,
    },
    /// A selected transaction spends an in-block parent that does not precede it
    /// (structurally impossible from [`Mempool::block_template`]; defensive).
    DependencyViolation {
        /// Index of the offending transaction in the body.
        tx_index: usize,
        /// The parent that is missing or out of order.
        missing_parent: Txid,
    },
    /// Summing fees, or `subsidy + fees`, overflowed.
    FeeOverflow,
    /// The assembled body is not the unique canonical encoding (defensive).
    Serialization(String),
    /// The coinbase could not be constructed for this height/payout.
    CoinbaseConstruction(String),
    /// The policy claims less than one stardust although the block could claim
    /// `ceiling` (`subsidy + fees > 0`): an output must hold at least one
    /// stardust, and an empty coinbase is valid only when `ceiling` is zero. Only
    /// reachable after the subsidy ends with `claim_fees = false`.
    ForgoneReward {
        /// What consensus would let the coinbase claim.
        ceiling: u64,
    },
    /// The mempool is tracking a different active chain than the coordinator.
    ChainMismatch {
        /// The chain's active economic height.
        chain_height: u64,
        /// The height the mempool validated against.
        mempool_height: u64,
    },
    /// The ASERT target for this height is not representable as compact `nBits`.
    TargetUnencodable,
}

impl core::fmt::Display for TemplateError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for TemplateError {}

/// Why an end-to-end mine-and-submit attempt did not produce a connected block.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum MineError {
    /// The template could not be built (or was stale at submission time).
    Template(TemplateError),
    /// The chain rejected the mined block.
    Chain(ChainIntegrationError),
    /// The nonce budget was exhausted without meeting the target.
    Exhausted {
        /// Nonces tried.
        hashes: u64,
    },
    /// The search was cancelled between nonces; nothing was written.
    Interrupted {
        /// Nonces tried before the stop flag was observed.
        hashes: u64,
    },
}

impl core::fmt::Display for MineError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for MineError {}

impl From<TemplateError> for MineError {
    fn from(e: TemplateError) -> MineError {
        MineError::Template(e)
    }
}
impl From<ChainIntegrationError> for MineError {
    fn from(e: ChainIntegrationError) -> MineError {
        MineError::Chain(e)
    }
}

// ---------------------------------------------------------------------------
// Template
// ---------------------------------------------------------------------------

/// Aggregate accounting for a built template.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TemplateStats {
    /// Mempool transactions included (excludes the coinbase).
    pub tx_count: usize,
    /// Serialized body size in bytes (includes the coinbase and the count prefix).
    pub body_bytes: usize,
    /// Block weight (== `body_bytes`; Veltris has no witness discount).
    pub weight: usize,
    /// Σ fees of the included transactions.
    pub total_fees: u64,
    /// The block subsidy at this height ([`block_subsidy`]).
    pub subsidy: u64,
    /// Σ coinbase outputs actually claimed (`≤ subsidy + fees`, E6).
    pub coinbase_amount: u64,
    /// Admitted mempool transactions at build time.
    pub mempool_txs: usize,
    /// Whether a resource bound stopped selection before the mempool was exhausted.
    pub truncated: bool,
}

/// What a template is bound to: the parent it extends and the mempool it was
/// built from. Any change to either makes the template stale.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TemplateBinding {
    /// The active economic tip the template extends.
    pub parent_hash: HeaderId,
    /// The parent's height (the template mines `parent_height + 1`).
    pub parent_height: u64,
    /// A fingerprint of the mempool contents ([`mempool_fingerprint`]).
    pub mempool_fingerprint: [u8; 32],
}

/// A deterministic candidate block: the exact body to mine plus every header field
/// except the nonce.
///
/// (No `PartialEq`: it carries the frozen [`VeltrisHashParams`], which does not
/// implement it. Compare the body, Merkle root, and [`TemplateStats`] instead.)
#[derive(Clone, Debug)]
pub struct BlockTemplate {
    /// What this template is bound to.
    pub binding: TemplateBinding,
    /// The height the mined block will occupy.
    pub height: u64,
    /// The parent block identity.
    pub prev_hash: HeaderId,
    /// The commitment to [`BlockTemplate::body`].
    pub merkle_root: [u8; 32],
    /// The candidate timestamp (frozen policy: `max(now, parent+1, MTP+1)`).
    pub timestamp: u64,
    /// The ASERT-derived compact target.
    pub nbits: u32,
    /// The decoded target the proof-of-work must meet.
    pub target: U256,
    /// The candidate body, coinbase first.
    pub body: BlockBody,
    /// Accounting for this candidate.
    pub stats: TemplateStats,
    /// Network magic (needed to compute the proof-of-work hash).
    pub network_magic: u32,
    /// VeltrisHash parameters (needed to compute the proof-of-work hash).
    pub pow_params: VeltrisHashParams,
}

/// The miner's view of a template: everything needed to grind a nonce, and
/// **nothing** about how the transactions were selected.
#[derive(Clone, Copy, Debug)]
pub struct MiningTemplate {
    /// Block height.
    pub height: u64,
    /// Parent identity.
    pub prev_hash: HeaderId,
    /// Body commitment.
    pub merkle_root: [u8; 32],
    /// Header timestamp.
    pub timestamp: u64,
    /// Compact target.
    pub nbits: u32,
    /// Decoded target.
    pub target: U256,
    /// Network magic.
    pub network_magic: u32,
    /// VeltrisHash parameters.
    pub pow_params: VeltrisHashParams,
}

impl MiningTemplate {
    /// The candidate header for `nonce`.
    pub fn header_with_nonce(&self, nonce: u64) -> CanonicalHeader {
        CanonicalHeader {
            height: self.height,
            prev_hash: self.prev_hash,
            merkle_root: self.merkle_root,
            timestamp: self.timestamp,
            nbits: self.nbits,
            nonce,
        }
    }

    /// The proof-of-work digest for `nonce` (the unchanged frozen hash).
    pub fn pow_hash(&self, nonce: u64) -> [u8; 32] {
        let ser = self.header_with_nonce(nonce).serialize();
        header_pow_hash(self.network_magic, &ser, &self.pow_params)
    }

    /// The digest for `nonce`, if it meets the target.
    pub fn check_nonce(&self, nonce: u64) -> Option<[u8; 32]> {
        let d = self.pow_hash(nonce);
        if hash_meets_target(&d, self.target) {
            Some(d)
        } else {
            None
        }
    }
}

/// A mined candidate: an accepted nonce bound to the body it commits to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MinedBlock {
    /// The complete header.
    pub header: CanonicalHeader,
    /// Its canonical 92-byte serialization.
    pub serialized_header: [u8; HEADER_LEN],
    /// The block identity.
    pub hash: HeaderId,
    /// The nonce that met the target.
    pub nonce: u64,
    /// The body the header commits to.
    pub body: BlockBody,
}

impl BlockTemplate {
    /// The miner's view of this template.
    pub fn mining_template(&self) -> MiningTemplate {
        MiningTemplate {
            height: self.height,
            prev_hash: self.prev_hash,
            merkle_root: self.merkle_root,
            timestamp: self.timestamp,
            nbits: self.nbits,
            target: self.target,
            network_magic: self.network_magic,
            pow_params: self.pow_params,
        }
    }

    /// The candidate header for `nonce`.
    pub fn header_with_nonce(&self, nonce: u64) -> CanonicalHeader {
        self.mining_template().header_with_nonce(nonce)
    }

    /// Turn a miner-supplied `nonce` into a [`MinedBlock`], or `None` if the nonce
    /// does not meet the target. The check uses the unchanged proof-of-work
    /// primitives; final acceptance still belongs to the chain.
    pub fn assemble(&self, nonce: u64) -> Option<MinedBlock> {
        let mt = self.mining_template();
        let hash = mt.check_nonce(nonce)?;
        let header = mt.header_with_nonce(nonce);
        Some(MinedBlock {
            header,
            serialized_header: header.serialize(),
            hash,
            nonce,
            body: self.body.clone(),
        })
    }

    /// Whether this template still describes the current chain and mempool. A
    /// changed tip (new block, disconnect, reorganization) or any mempool change
    /// makes it stale, and a stale template must never be mined further.
    pub fn is_stale(&self, chain: &EconomicChain, mempool: &Mempool) -> bool {
        let tip = chain.economic_tip();
        tip.hash != self.binding.parent_hash
            || tip.height != self.binding.parent_height
            || mempool_fingerprint(mempool) != self.binding.mempool_fingerprint
    }

    /// The `txid`s this template would confirm (the coinbase is excluded — it is
    /// not a mempool transaction), in block order.
    pub fn confirmed_txids(&self) -> Vec<Txid> {
        self.body
            .transactions
            .iter()
            .skip(1)
            .map(|t| t.txid())
            .collect()
    }
}

/// A fingerprint of the mempool's admitted contents and the chain height it
/// validated against. Used only to detect change (template staleness).
pub fn mempool_fingerprint(mempool: &Mempool) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(FINGERPRINT_TAG);
    h.update(&mempool.confirmed_height().to_le_bytes());
    let ids = mempool.pending_relay().txids;
    h.update(&(ids.len() as u64).to_le_bytes());
    for t in &ids {
        h.update(t);
    }
    *h.finalize().as_bytes()
}

// ---------------------------------------------------------------------------
// Builder
// ---------------------------------------------------------------------------

/// Builds deterministic [`BlockTemplate`]s from the active chain and the mempool.
#[derive(Clone, Copy, Debug)]
pub struct BlockTemplateBuilder {
    config: TemplateConfig,
}

impl BlockTemplateBuilder {
    /// A builder with the given policy.
    pub fn new(config: TemplateConfig) -> BlockTemplateBuilder {
        BlockTemplateBuilder { config }
    }

    /// The policy in force.
    pub fn config(&self) -> &TemplateConfig {
        &self.config
    }

    /// Build a candidate block extending the **active economic tip**.
    ///
    /// `now` is the miner's wall-clock time; the header timestamp is the frozen
    /// policy `max(now, parent + 1, MTP + 1)` ([`candidate_timestamp`]) so the
    /// candidate satisfies R1 without ever being rolled back.
    ///
    /// Deterministic: the same chain state, mempool contents, policy, and `now`
    /// always produce a byte-identical template.
    pub fn build(
        &self,
        chain: &EconomicChain,
        mempool: &Mempool,
        now: u64,
    ) -> Result<BlockTemplate, TemplateError> {
        let cfg = &self.config;
        if cfg.max_block_txs < 1 {
            return Err(TemplateError::ResourceLimit {
                what: "block_txs",
                got: 1,
                max: cfg.max_block_txs,
            });
        }

        // The mempool must be validating against the chain we are extending, or its
        // cached fees and availability describe a different state.
        let tip = chain.economic_tip();
        if mempool.confirmed_height() != tip.height {
            return Err(TemplateError::ChainMismatch {
                chain_height: tip.height,
                mempool_height: mempool.confirmed_height(),
            });
        }

        let frozen = chain.frozen_chain();
        let headers = frozen.headers();
        let parent_index = tip.height as usize;
        let parent = *headers
            .get(parent_index)
            .ok_or(TemplateError::ChainMismatch {
                chain_height: tip.height,
                mempool_height: mempool.confirmed_height(),
            })?;
        let height = tip.height + 1;

        // Frozen difficulty + timestamp policy, evaluated against the parent.
        let ancestors: Vec<u64> = headers[..=parent_index]
            .iter()
            .map(|h| h.timestamp)
            .collect();
        let mtp = median_time_past(&ancestors);
        let timestamp = candidate_timestamp(now, parent.timestamp, mtp);
        let params = frozen.params();
        let pow_limit = params.pow_limit();
        let anchor = params.anchor();
        let target_u = asert_next_target(
            anchor.target,
            anchor.height,
            anchor.time,
            parent.height,
            mtp as i64,
            pow_limit,
        );
        let nbits = encode_compact_target(target_u).ok_or(TemplateError::TargetUnencodable)?;
        let target = decode_compact_target(nbits, pow_limit)
            .map_err(|_| TemplateError::TargetUnencodable)?;

        // ---- transaction selection -------------------------------------
        //
        // The mempool already produces the deterministic, dependency-respecting,
        // fee-rate-ordered candidate list; the template only truncates it to its own
        // budget. Truncating a dependency-ordered list at a prefix can never break a
        // dependency (every parent precedes its children).
        let coinbase_size = self.coinbase_probe_size(height)?;
        let byte_cap = cfg.effective_byte_cap();
        let weight_cap = cfg.effective_weight_cap();
        let fixed = BODY_COUNT_PREFIX_BYTES + coinbase_size;
        if fixed > byte_cap {
            return Err(TemplateError::ResourceLimit {
                what: "block_bytes",
                got: fixed,
                max: byte_cap,
            });
        }
        if fixed > weight_cap {
            return Err(TemplateError::ResourceLimit {
                what: "block_weight",
                got: fixed,
                max: weight_cap,
            });
        }
        let budget = byte_cap.min(weight_cap) - fixed;

        // Borrowed candidates carrying the size and fee the mempool recorded at
        // admission (Phase 124, finding P-2). Both numbers used to be re-derived
        // here — the size by serializing the transaction a second time, the fee
        // by hashing it into a `txid` and looking the entry back up.
        //
        // `MempoolEntry.size` is exactly `tx.serialize().len()`: admission
        // serializes the transaction, requires the bytes to round-trip back to an
        // identical transaction (`MempoolError::NonCanonical` otherwise), and
        // records that length. A transaction that is in the mempool therefore has
        // one canonical serialization, and its recorded size is that
        // serialization's length. Nothing here guesses a size or a fee: a
        // candidate is only ever produced from an admitted entry.
        let candidates = mempool.template_candidates();
        let mempool_txs = mempool.len();
        let mut selected: Vec<Transaction> = Vec::new();
        let mut used = 0usize;
        let mut total_fees: u64 = 0;
        let mut truncated = false;
        for candidate in candidates {
            if selected.len() + 2 > cfg.max_block_txs {
                truncated = true;
                break;
            }
            if used + candidate.size > budget {
                truncated = true;
                break;
            }
            total_fees = total_fees
                .checked_add(candidate.fee)
                .ok_or(TemplateError::FeeOverflow)?;
            used += candidate.size;
            // The only clone, and only for what is actually going in the body.
            selected.push(candidate.tx.clone());
        }

        if selected.is_empty() && !cfg.allow_empty {
            return Err(TemplateError::EmptyMempool);
        }

        // ---- coinbase --------------------------------------------------
        let subsidy = block_subsidy(height);
        let (coinbase, claim) =
            template_coinbase(height, cfg, subsidy, total_fees, tip.cumulative_issuance)?;
        if !coinbase.is_coinbase() || coinbase.coinbase_height() != Some(height) {
            return Err(TemplateError::CoinbaseConstruction(
                "coinbase does not bind this height".into(),
            ));
        }

        let mut transactions = Vec::with_capacity(selected.len() + 1);
        transactions.push(coinbase);
        transactions.extend(selected);
        let body = BlockBody { transactions };

        let body_bytes = body.serialize().len();
        let stats = TemplateStats {
            tx_count: body.transactions.len() - 1,
            body_bytes,
            weight: body_bytes,
            total_fees,
            subsidy,
            coinbase_amount: claim,
            mempool_txs,
            truncated,
        };

        let template = BlockTemplate {
            binding: TemplateBinding {
                parent_hash: tip.hash,
                parent_height: tip.height,
                mempool_fingerprint: mempool_fingerprint(mempool),
            },
            height,
            prev_hash: tip.hash,
            merkle_root: body.merkle_root(),
            timestamp,
            nbits,
            target,
            body,
            stats,
            network_magic: chain.network_magic(),
            pow_params: chain.pow_params(),
        };
        // Structural self-check before the template ever reaches a miner.
        validate_template(&template, cfg)?;
        Ok(template)
    }

    /// The serialized size of this height's coinbase. Input and output records are
    /// fixed width, so the size does not depend on the amount claimed — the budget
    /// can be reserved before the fees are known.
    fn coinbase_probe_size(&self, height: u64) -> Result<usize, TemplateError> {
        let probe = Transaction::new_coinbase(
            height,
            self.config.coinbase_tag,
            vec![TxOutput {
                amount: 0,
                output_type: self.config.payout_output_type,
                pkh: self.config.payout_pkh,
            }],
        );
        if probe.outputs.is_empty() {
            return Err(TemplateError::CoinbaseConstruction(
                "coinbase requires at least one output".into(),
            ));
        }
        Ok(probe.serialize().len())
    }
}

/// The coinbase a template proposes, and the amount it claims.
///
/// The claim is `subsidy` plus the fees if `cfg.claim_fees`, clamped to the
/// remaining supply headroom: the frozen schedule can never mint past the cap,
/// but claiming *less* than the E6 ceiling is valid, so the cap is honoured
/// defensively rather than proposing a block consensus would reject.
///
/// When the block can claim nothing (`subsidy + total_fees == 0`, which happens
/// only after the subsidy ends, in a block with no fees) the coinbase has **no
/// outputs**: the one coinbase shape consensus accepts there (E6), minting
/// nothing. Otherwise it pays the claim in one output, which must hold at least
/// [`MIN_OUTPUT_STARDUST`]; a policy that would claim less fails with
/// [`TemplateError::ForgoneReward`] instead of proposing an invalid block.
pub(crate) fn template_coinbase(
    height: u64,
    cfg: &TemplateConfig,
    subsidy: u64,
    total_fees: u64,
    cumulative_issuance: u64,
) -> Result<(Transaction, u64), TemplateError> {
    let ceiling = subsidy
        .checked_add(total_fees)
        .ok_or(TemplateError::FeeOverflow)?;
    if ceiling == 0 {
        return Ok((
            Transaction::new_coinbase(height, cfg.coinbase_tag, Vec::new()),
            0,
        ));
    }
    let claimed_fees = if cfg.claim_fees { total_fees } else { 0 };
    let mut claim = subsidy
        .checked_add(claimed_fees)
        .ok_or(TemplateError::FeeOverflow)?;
    let headroom = MAX_SUPPLY_STARDUST.saturating_sub(cumulative_issuance);
    if claim.saturating_sub(claimed_fees) > headroom {
        claim = claimed_fees.saturating_add(headroom);
    }
    if claim < MIN_OUTPUT_STARDUST {
        return Err(TemplateError::ForgoneReward { ceiling });
    }
    let output = TxOutput {
        amount: claim,
        output_type: cfg.payout_output_type,
        pkh: cfg.payout_pkh,
    };
    Ok((
        Transaction::new_coinbase(height, cfg.coinbase_tag, vec![output]),
        claim,
    ))
}

// ---------------------------------------------------------------------------
// Structural validation
// ---------------------------------------------------------------------------

/// Verify a template's structure against `config` **without** consulting consensus:
/// coinbase first and height-bound, dependency ordering, size/weight/count bounds,
/// canonical serialization, the Merkle commitment, and the fee accounting in
/// [`TemplateStats`]. This is a self-check on candidate construction; a template
/// that passes it is still only accepted by economic validation.
pub fn validate_template(t: &BlockTemplate, config: &TemplateConfig) -> Result<(), TemplateError> {
    let txs = &t.body.transactions;
    if txs.is_empty() || !txs[0].is_coinbase() {
        return Err(TemplateError::CoinbaseConstruction(
            "the first transaction is not a coinbase".into(),
        ));
    }
    if txs[0].coinbase_height() != Some(t.height) {
        return Err(TemplateError::CoinbaseConstruction(
            "coinbase does not bind this height".into(),
        ));
    }
    if txs.len() > config.max_block_txs {
        return Err(TemplateError::ResourceLimit {
            what: "block_txs",
            got: txs.len(),
            max: config.max_block_txs,
        });
    }

    // Dependency ordering: an input spending a transaction in this block must
    // reference one that already appeared.
    let mut seen: std::collections::BTreeSet<Txid> = std::collections::BTreeSet::new();
    let in_block: std::collections::BTreeSet<Txid> = txs.iter().map(|x| x.txid()).collect();
    for (i, tx) in txs.iter().enumerate() {
        if i > 0 {
            if tx.is_coinbase() {
                return Err(TemplateError::CoinbaseConstruction(
                    "a coinbase appears after position 0".into(),
                ));
            }
            for inp in &tx.inputs {
                if in_block.contains(&inp.prev_txid) && !seen.contains(&inp.prev_txid) {
                    return Err(TemplateError::DependencyViolation {
                        tx_index: i,
                        missing_parent: inp.prev_txid,
                    });
                }
            }
        }
        seen.insert(tx.txid());
    }

    // Canonical serialization + size/weight bounds.
    let bytes = t.body.serialize();
    match BlockBody::deserialize(&bytes) {
        Ok(d) if d == t.body => {}
        Ok(_) => return Err(TemplateError::Serialization("body is not canonical".into())),
        Err(e) => return Err(TemplateError::Serialization(format!("{e}"))),
    }
    let byte_cap = config.effective_byte_cap();
    if bytes.len() > byte_cap {
        return Err(TemplateError::ResourceLimit {
            what: "block_bytes",
            got: bytes.len(),
            max: byte_cap,
        });
    }
    let weight_cap = config.effective_weight_cap();
    if bytes.len() > weight_cap {
        return Err(TemplateError::ResourceLimit {
            what: "block_weight",
            got: bytes.len(),
            max: weight_cap,
        });
    }
    if bytes.len() != t.stats.body_bytes || t.stats.weight != t.stats.body_bytes {
        return Err(TemplateError::Serialization(
            "stats do not describe the body".into(),
        ));
    }

    // The header commitment must be this exact body.
    if t.merkle_root != t.body.merkle_root() {
        return Err(TemplateError::Serialization(
            "merkle root does not commit to the body".into(),
        ));
    }

    // Fee accounting: the coinbase never claims more than `subsidy + fees` (E6).
    let mut coinbase_sum: u64 = 0;
    for o in &txs[0].outputs {
        coinbase_sum = coinbase_sum
            .checked_add(o.amount)
            .ok_or(TemplateError::FeeOverflow)?;
    }
    if coinbase_sum != t.stats.coinbase_amount {
        return Err(TemplateError::FeeOverflow);
    }
    let ceiling = t
        .stats
        .subsidy
        .checked_add(t.stats.total_fees)
        .ok_or(TemplateError::FeeOverflow)?;
    if coinbase_sum > ceiling {
        return Err(TemplateError::FeeOverflow);
    }
    if t.stats.tx_count != txs.len() - 1 {
        return Err(TemplateError::Serialization(
            "stats do not describe the transaction count".into(),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Mining
// ---------------------------------------------------------------------------

/// HOW MANY NONCES THIS PROCESS HAS TRIED, EVER. CYCLE 23, PRIORITY 4
/// requirements 3 and 6.
///
/// WHAT IT IS FOR, in Codex's words: *"a progress record emitted only after a
/// completed proof-of-work block cannot distinguish useful nonce searching
/// from a stalled child."* That is true of a per-block record and it is a
/// property of the SOURCE, not of the fixture: `Node::mine_block` grinds
/// through one `mine_template` call with no slice boundary inside it, so
/// between "search started" and "block found" there is no instant at which
/// anything could be recorded. A child can therefore sit in that call for the
/// whole no-progress window while doing perfectly good work.
///
/// THIS COUNTER IS THAT MISSING INSTANT, and it is published from inside the
/// grinder rather than around it, so it works for a single long search as
/// well as for a sliced one. `evidence/197` is the failure it exists to
/// resolve: a child with `cpu_us_since_last_beat: 546875` against
/// `beat_ms: 500` -- saturating a core, writing heartbeats, and not
/// finishing. CPU time proves the process computed. It cannot prove WHAT it
/// computed. This can.
///
/// THREE STATES BECOME DISTINGUISHABLE, which is requirement 6:
///
///   * counter rising                        -> useful computation;
///   * counter static, CPU time rising       -> blocked or spinning OUTSIDE
///                                              the grinder;
///   * counter static, CPU time static       -> a genuinely stalled child.
///
/// IT IS AN OBSERVATION AND NEVER A CONTROL. Nothing in production reads it
/// to decide anything; no deadline, admission, difficulty or acceptance
/// depends on it. The nonce sequence, the hash, the target comparison and the
/// block that is produced are all byte-for-byte what they were -- which is
/// what makes this instrumentation rather than a consensus change.
///
/// PUBLISHED IN BATCHES because the alternative is an atomic read-modify-write
/// per nonce in the tightest loop in the program. `PUBLISH_EVERY` nonces
/// bounds the staleness of the reading and makes the cost of maintaining it
/// unmeasurable; a partial batch is published on every exit path, so a search
/// that ends between batches does not lose its tail.
pub mod mining_progress {
    use std::sync::atomic::{AtomicU64, Ordering};

    static ATTEMPTED: AtomicU64 = AtomicU64::new(0);

    /// Nonces this process has tried since it started. Monotone; saturating.
    ///
    /// READ IT TWICE AND COMPARE. A single reading means nothing -- the
    /// question is always whether it has MOVED since the last look.
    pub fn attempted() -> u64 {
        ATTEMPTED.load(Ordering::Relaxed)
    }

    /// PUBLISHED ONCE PER NONCE, AND THE BATCHING THAT WAS HERE FIRST WAS A
    /// DEFECT. CYCLE 23, PRIORITY 4 requirement 3.
    ///
    /// This was first written to accumulate locally and publish every 1,024
    /// nonces, on the assumption that an atomic per hash would be measurable
    /// overhead. `sq793` measured the hash instead of assuming it: on this
    /// target one `pow_hash` costs about **22.7 ms** -- seven real blocks took
    /// 36,308 ms for 1,593 nonces, and the per-block wall time tracks the
    /// per-block nonce count to within 2% across a 44x spread (14 nonces /
    /// 380 ms up to 613 nonces / 13,877 ms). See `evidence/198`.
    ///
    /// WHICH PARAMETERS THAT 22.7 ms WAS TAKEN AT, because the figure has since
    /// been quoted as though it described the network. It is the **reduced CI
    /// tier**, 1,024 iterations; `veltrishash --benchmark --scratchpad-size 16`
    /// measures 18.8 ms for that tier on this target, which agrees. The public
    /// testnet and mainnet run **524,288** iterations at 16 MiB, measured at
    /// **48.9 ms in release** and 1,633 ms in debug. The conclusion `sq793`
    /// drew is unaffected -- an atomic is negligible beside any of these -- but
    /// the number is not the network's, and SD640 is what happens when a
    /// cost figure is reused at parameters it was not taken at.
    ///
    /// THE CONSTANT IS DATED. Re-measured at 18:25Z the same day on the same
    /// machine: 34.7 ms a nonce (29.3-49.1 across seven blocks), about 1.5x
    /// more, with nothing changed but the hour -- `evidence/202`. A larger
    /// quantum only makes the batching worse, so the conclusion below is
    /// unaffected; the figure simply must not be quoted as a host property.
    ///
    /// At 22.7 ms a nonce, a 1,024-nonce batch publishes about once every
    /// **23 SECONDS**, and the first interruption run proved it: the children
    /// wrote exactly SEVEN `hashes=` lines for SEVEN blocks. That is
    /// block-granularity progress wearing an intra-search label, which is
    /// precisely the record Codex said "cannot distinguish useful nonce
    /// searching from a stalled child".
    ///
    /// A relaxed `fetch_add` is single-digit nanoseconds. Against 22.7 ms it
    /// is one part in a million, and it buys the resolution the requirement is
    /// actually about: a reader sampling a few times a second sees movement
    /// inside a single search.
    pub(crate) fn tried() {
        ATTEMPTED.fetch_add(1, Ordering::Relaxed);
    }
}
/// The result of a bounded nonce search.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GrindOutcome {
    /// A nonce met the target.
    Found {
        /// The winning nonce.
        nonce: u64,
        /// Its proof-of-work digest.
        hash: [u8; 32],
        /// Nonces tried.
        hashes: u64,
    },
    /// The nonce budget ran out.
    Exhausted {
        /// Nonces tried.
        hashes: u64,
    },
    /// The search was cancelled between nonces.
    Interrupted {
        /// Nonces tried.
        hashes: u64,
    },
}

/// Grind nonces for `mt`, starting at `start_nonce`, for at most `max_hashes`
/// attempts. Cancellation is observed **between** nonces, so nothing partial is
/// ever produced. Uses the unchanged frozen proof-of-work hash and comparison; the
/// miner sees only the [`MiningTemplate`] and never how the block was assembled.
pub fn grind(
    mt: &MiningTemplate,
    start_nonce: u64,
    max_hashes: u64,
    stop: &AtomicBool,
) -> GrindOutcome {
    let mut nonce = start_nonce;
    let mut hashes = 0u64;
    while hashes < max_hashes {
        if stop.load(Ordering::Relaxed) {
            return GrindOutcome::Interrupted { hashes };
        }
        let digest = mt.pow_hash(nonce);
        hashes += 1;
        // CYCLE 23, PRIORITY 4 requirement 3: THE ONLY STATEMENT ADDED TO
        // THIS LOOP. One relaxed increment per nonce actually tried, after
        // the hash it counts, so the published count is never ahead of the
        // work. See `mining_progress::tried` for why it is per-nonce and not
        // batched, and for the measurement that settled it.
        mining_progress::tried();
        if hash_meets_target(&digest, mt.target) {
            return GrindOutcome::Found {
                nonce,
                hash: digest,
                hashes,
            };
        }
        nonce = nonce.wrapping_add(1);
    }
    GrindOutcome::Exhausted { hashes }
}

/// Grind `template` and assemble the mined block on success.
pub fn mine_template(
    template: &BlockTemplate,
    start_nonce: u64,
    max_hashes: u64,
    stop: &AtomicBool,
) -> Result<MinedBlock, MineError> {
    match grind(&template.mining_template(), start_nonce, max_hashes, stop) {
        GrindOutcome::Found { nonce, .. } => template
            .assemble(nonce)
            .ok_or(MineError::Exhausted { hashes: max_hashes }),
        GrindOutcome::Exhausted { hashes } => Err(MineError::Exhausted { hashes }),
        GrindOutcome::Interrupted { hashes } => Err(MineError::Interrupted { hashes }),
    }
}

/// Submit a mined block to the chain. Acceptance is decided **only** by the
/// existing pipeline (`add_header` → `add_body` → economic validation); this is the
/// same path a block received from the network takes.
pub fn submit_mined(
    chain: &mut EconomicChain,
    mined: &MinedBlock,
) -> Result<ConnectOutcome, ChainIntegrationError> {
    chain.connect_block(&mined.serialized_header, mined.body.clone())
}

/// Re-point the mempool at the chain's current active economic state. Call after
/// **any** chain event — connect, disconnect, or reorganization — passing the
/// transactions the event confirmed and the ones it restored. Deterministic and
/// convergent (the mempool re-validates every retained transaction).
pub fn resync_mempool(
    chain: &EconomicChain,
    mempool: &mut Mempool,
    confirmed: &[Txid],
    restored: &[Transaction],
) {
    let tip = chain.economic_tip();
    mempool.update_chain(chain.utxo_set().clone(), tip.height, confirmed, restored);
}

/// Submit a mined block **only if its template still describes the current state**,
/// then resynchronize the mempool. A template whose tip moved (new block,
/// disconnect, reorganization) or whose mempool changed is stale and is discarded
/// with [`TemplateError::Stale`] rather than connected.
pub fn submit_template_if_current(
    chain: &mut EconomicChain,
    mempool: &mut Mempool,
    template: &BlockTemplate,
    mined: &MinedBlock,
) -> Result<ConnectOutcome, MineError> {
    if template.is_stale(chain, mempool) {
        return Err(MineError::Template(TemplateError::Stale {
            expected_parent: template.binding.parent_hash,
            actual_parent: chain.economic_tip().hash,
        }));
    }
    let confirmed = template.confirmed_txids();
    let outcome = submit_mined(chain, mined)?;
    resync_mempool(chain, mempool, &confirmed, &[]);
    Ok(outcome)
}

/// Build a template, mine it, submit it, and resynchronize the mempool.
///
/// Refuses to submit a template that went stale while it was being mined
/// ([`TemplateError::Stale`]) — a stale candidate is discarded, never connected.
pub fn mine_next_block(
    chain: &mut EconomicChain,
    mempool: &mut Mempool,
    builder: &BlockTemplateBuilder,
    now: u64,
    max_hashes: u64,
    stop: &AtomicBool,
) -> Result<(MinedBlock, ConnectOutcome), MineError> {
    let template = builder.build(chain, mempool, now)?;
    let mined = mine_template(&template, 0, max_hashes, stop)?;
    let outcome = submit_template_if_current(chain, mempool, &template, &mined)?;
    Ok((mined, outcome))
}

#[cfg(test)]
mod tests {
    include!("block_template_tests.rs");
}
