//! Core types: transactions, blocks, emission schedule, and difficulty rules.
//!
//! A `Tx` moves Stardust from one address to another. The signable portion is
//! `from | to | amount | fee | nonce | timestamp` joined with `|` (addresses
//! are hex, so the separator is unambiguous). The tx id is the hex-encoded
//! SHA-256 of those signable bytes; the signature signs the same bytes.
//!
//! A `Block` commits to its transactions and its own difficulty by hashing:
//! `hash = SHA256(height | prev_hash | timestamp | nonce | difficulty | txids)`.
//! Proof of work requires the hex hash to start with `difficulty` zeroes.
//! The genesis block (height 0, prev_hash "GENESIS", difficulty 3) carries no
//! transactions, so no coins exist before mining: no premine.
//!
//! Emission schedule: 100 VLTR per block, halving every 210,000 blocks, with
//! the last reward at [`FINAL_SUBSIDY_HEIGHT`] (940,000, inside era 4 at 6.25
//! VLTR). Heights 1..=940,000 issue exactly the 40,000,000 VLTR cap; every later
//! height earns 0.
//!
//! Difficulty: retargeted every [`DIFFICULTY_WINDOW`] blocks toward a
//! [`TARGET_BLOCK_TIME_SECS`] average, one step at a time, clamped to
//! [[`MIN_DIFFICULTY`], [`MAX_DIFFICULTY`]].

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ed25519_dalek::Signature;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use std::sync::OnceLock;

use crate::STARDUST_PER_VLTR;
use crate::network::{Network, PowAlgorithm};
use crate::veltrishash::{VeltrisHashInput, VeltrisHashParams, veltris_hash};
use crate::wallet::{Wallet, is_valid_address, public_key_from_b64, verify_signature};

/// Length in bytes of an Ed25519 signature.
pub const SIGNATURE_LENGTH: usize = 64;

/// Difficulty of the genesis block (leading zero hex digits).
pub const GENESIS_DIFFICULTY: u32 = 3;

/// Lowest allowed difficulty.
pub const MIN_DIFFICULTY: u32 = 1;

/// Highest allowed difficulty.
pub const MAX_DIFFICULTY: u32 = 12;

/// Target average time between blocks, in seconds (2.5 minutes).
pub const TARGET_BLOCK_TIME_SECS: u64 = 150;

/// Number of blocks between difficulty adjustments.
pub const DIFFICULTY_WINDOW: u64 = 100;

/// Block reward of the first era, in VLTR.
pub const INITIAL_BLOCK_REWARD_VLTR: u64 = 100;

/// Block reward of the first era, in Stardust.
pub const INITIAL_BLOCK_REWARD_STARDUST: u64 = INITIAL_BLOCK_REWARD_VLTR * STARDUST_PER_VLTR;

/// Number of blocks between reward halvings.
pub const HALVING_INTERVAL_BLOCKS: u64 = 210_000;

/// The last height that earns a block reward. Through this height the halving
/// schedule issues exactly [`crate::MAX_SUPPLY_VLTR`] (40,000,000 VLTR); every
/// later height earns 0. Height 940,000 falls inside era 4 (6.25 VLTR per block),
/// so the cut-off lands on a whole block and no partial final reward is paid.
pub const FINAL_SUBSIDY_HEIGHT: u64 = 940_000;

/// Sentinel `from` address of a coinbase transaction.
pub const COINBASE_FROM: &str = "COINBASE";

/// Sentinel `prev_hash` of the genesis block.
pub const GENESIS_PREV_HASH: &str = "GENESIS";

/// Devnet genesis timestamp (2025-01-01 00:00:00 UTC). Kept for tests;
/// per-network genesis timestamps live in [`Network::genesis_timestamp`],
/// and this equals `Network::Devnet.genesis_timestamp()`.
pub const GENESIS_TIMESTAMP: u64 = 1_735_689_600;

/// True if `hash` (hex) meets `difficulty` leading zero digits.
pub fn hash_meets_difficulty(hash: &str, difficulty: u32) -> bool {
    let required = difficulty as usize;
    hash.len() >= required && hash.bytes().take(required).all(|b| b == b'0')
}

// ---------------------------------------------------------------------------
// G-03 timestamp consensus (Veltris-Consensus-Spec-v1.1 §2, §3, §4).
//
// These implement the frozen specification exactly. They are pure and
// integer-only — no floating point, no clock read inside the objective rule.
// Two paths use them:
//
// - The frozen economic consensus path enforces these rules directly during
//   block validation: `crate::block_validation::validate_header` applies R1
//   through `median_time_past` and R2 through `MAX_FUTURE_DRIFT_SECS`, with no
//   activation gate.
// - The legacy activation-gated path (`crate::chain`) may still route its
//   timestamp check through the activation framework (`Rule::TimestampBounds`),
//   applying it only where that rule is active.
// ---------------------------------------------------------------------------

/// Number of most-recent ancestor timestamps that define median time past
/// (spec §3, `N = 11`).
pub const MEDIAN_TIME_SPAN: usize = 11;

/// Maximum seconds a block timestamp may lead the validator's own clock before
/// it is deferred (spec §4, `MAX_DRIFT` = 30 minutes).
pub const MAX_FUTURE_DRIFT_SECS: u64 = 1800;

/// Median time past of `ancestors` (spec §3).
///
/// `ancestors` is in chain order, oldest first, with the parent last. The
/// window is the **last** `min(len, MEDIAN_TIME_SPAN)` elements, sorted
/// non-decreasing; the result is the **lower** median `S[floor((|S|-1)/2)]`.
/// The three normative subtleties — most-recent window, sort-before-index,
/// lower median for even counts — are each covered by a published vector.
///
/// Requires a non-empty slice. Genesis is exempt from the timestamp rules and
/// never reaches this function; any block validated through the chain has at
/// least the genesis block as an ancestor.
pub fn median_time_past(ancestors: &[u64]) -> u64 {
    // Genesis is exempt from the timestamp rules and any block validated through
    // the chain has at least the genesis ancestor, so an empty slice is an
    // unreachable precondition violation. Fail closed with an `assert!` (active
    // in every build) rather than silently indexing an empty window: a
    // deterministic panic is safer than a garbage median.
    assert!(
        !ancestors.is_empty(),
        "median_time_past requires at least one ancestor; genesis is exempt"
    );
    let start = ancestors.len().saturating_sub(MEDIAN_TIME_SPAN);
    let mut window: Vec<u64> = ancestors[start..].to_vec();
    window.sort_unstable();
    window[(window.len() - 1) / 2]
}

/// The objective (chain-data-only) timestamp rule: spec R1, `ts > MTP`.
///
/// This is the **only** timestamp rule that belongs in deterministic block
/// validation. It reads no clock, so validation stays a pure function of
/// `(state, block)` and historical blocks re-validate identically forever.
pub fn timestamp_meets_mtp(ts: u64, ancestors: &[u64]) -> bool {
    ts > median_time_past(ancestors)
}

/// The verdict of the full timestamp rules (spec §2, §18).
///
/// The three-way split is normative: `TooFarInFuture` is **not** invalidity.
/// A node **must** defer such a block (retain and re-evaluate as its clock
/// advances) and **must not** treat it as invalid or as peer misbehaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimestampCheck {
    /// Both bounds satisfied.
    Valid,
    /// `ts <= MTP`. Permanent invalidity — spec R1 / `TIMESTAMP_TOO_OLD`.
    TooOld,
    /// `ts > now + MAX_DRIFT`. Deferred, not invalid — spec R2 /
    /// `TOO_FAR_IN_FUTURE`.
    TooFarInFuture,
}

/// Apply both timestamp rules to a candidate block timestamp (spec §2).
///
/// `ancestors` is as for [`median_time_past`]; `now` is the validator's own
/// Unix time in whole seconds. The future-drift addition is **saturating** so a
/// clock near `u64::MAX` cannot wrap into acceptance (spec §12). Genesis is
/// exempt and must not be passed here.
///
/// R2 reads the clock, so this function is **not** part of the deterministic
/// validator; it is applied by the node when it decides whether to accept or
/// defer a received block.
pub fn check_timestamp(ts: u64, ancestors: &[u64], now: u64) -> TimestampCheck {
    if ts <= median_time_past(ancestors) {
        return TimestampCheck::TooOld;
    }
    if ts > now.saturating_add(MAX_FUTURE_DRIFT_SECS) {
        return TimestampCheck::TooFarInFuture;
    }
    TimestampCheck::Valid
}

/// Proof-of-work a block at `difficulty` represents: each additional
/// leading zero hex digit is 16x more expected hash attempts. Chains are
/// compared by the sum of this over their blocks (cumulative work), never
/// by height alone.
pub fn block_work(difficulty: u32) -> u128 {
    16u128.saturating_pow(difficulty)
}

/// One difficulty retarget step: windows faster than `target_block_time_secs`
/// raise difficulty by 1, slower windows lower it by 1, always clamped to
/// [[`MIN_DIFFICULTY`], [`MAX_DIFFICULTY`]]. The target is per-network (see
/// [`Network::target_block_time_secs`](crate::network::Network::target_block_time_secs)).
pub fn adjust_difficulty(
    current: u32,
    average_block_time_secs: u64,
    target_block_time_secs: u64,
) -> u32 {
    let adjusted = if average_block_time_secs < target_block_time_secs {
        current.saturating_add(1)
    } else if average_block_time_secs > target_block_time_secs {
        current.saturating_sub(1)
    } else {
        current
    };
    adjusted.clamp(MIN_DIFFICULTY, MAX_DIFFICULTY)
}

/// Block reward in Stardust for a block at `height`.
///
/// Heights 1..=210_000 form era 0 (100 VLTR), the next 210,000 blocks era 1
/// (50 VLTR), and so on. The reward is 0 after [`FINAL_SUBSIDY_HEIGHT`], by
/// which point exactly the 40,000,000 VLTR cap has been emitted. Genesis
/// (height 0) mints nothing.
pub fn block_reward_stardust(height: u64) -> u64 {
    if height == 0 || height > FINAL_SUBSIDY_HEIGHT {
        return 0;
    }
    let era = (height - 1) / HALVING_INTERVAL_BLOCKS;
    if era >= 64 {
        return 0;
    }
    INITIAL_BLOCK_REWARD_STARDUST >> era
}

/// Errors produced by transaction verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxError {
    /// The transaction has no signature.
    MissingSignature,
    /// `signature_b64` is not valid base64 or not 64 bytes.
    MalformedSignature,
    /// `public_key_b64` is missing, not valid base64, or not a valid key.
    InvalidPublicKey,
    /// The signature does not match the signable bytes.
    BadSignature,
    /// `from` does not equal SHA-256 of the public key.
    FromAddressMismatch,
    /// `amount` must be greater than zero.
    ZeroAmount,
    /// `to` is not a well-formed address.
    InvalidToAddress,
}

impl fmt::Display for TxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TxError::MissingSignature => write!(f, "transaction is unsigned"),
            TxError::MalformedSignature => write!(f, "signature is malformed"),
            TxError::InvalidPublicKey => write!(f, "public key is invalid"),
            TxError::BadSignature => write!(f, "signature does not match transaction"),
            TxError::FromAddressMismatch => {
                write!(f, "from address does not match the public key")
            }
            TxError::ZeroAmount => write!(f, "amount must be greater than zero"),
            TxError::InvalidToAddress => write!(f, "to address is malformed"),
        }
    }
}

impl std::error::Error for TxError {}

/// A Veltris transaction. `amount` and `fee` are in Stardust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tx {
    /// Sender address: hex SHA-256 of the sender's public key, or
    /// `"COINBASE"` for the block reward transaction.
    pub from: String,
    /// Recipient address.
    pub to: String,
    /// Amount transferred, in Stardust. Must be > 0.
    pub amount: u64,
    /// Miner fee, in Stardust. Zero is allowed.
    pub fee: u64,
    /// Sender's per-account counter; prevents replaying an old transaction.
    /// For a coinbase tx this is the block height.
    pub nonce: u64,
    /// Unix timestamp (seconds) when the transaction was created.
    pub timestamp: u64,
    /// Sender's public key, base64. Empty until signed.
    pub public_key_b64: String,
    /// Ed25519 signature over the signable bytes, base64. Empty until signed.
    pub signature_b64: String,
}

impl Tx {
    /// Create an unsigned transaction stamped with the current time.
    pub fn new_unsigned(from: String, to: String, amount: u64, fee: u64, nonce: u64) -> Self {
        Tx {
            from,
            to,
            amount,
            fee,
            nonce,
            timestamp: now_unix_seconds(),
            public_key_b64: String::new(),
            signature_b64: String::new(),
        }
    }

    /// Create the coinbase transaction for a block: pays the height's block
    /// reward plus the block's total fees to the miner. Unsigned by design;
    /// its nonce is the block height so every coinbase has a unique id.
    pub fn coinbase(miner_address: String, height: u64, total_fees: u64) -> Self {
        Tx {
            from: COINBASE_FROM.to_string(),
            to: miner_address,
            amount: block_reward_stardust(height)
                .checked_add(total_fees)
                .expect("reward + fees cannot overflow u64"),
            fee: 0,
            nonce: height,
            timestamp: now_unix_seconds(),
            public_key_b64: String::new(),
            signature_b64: String::new(),
        }
    }

    /// True if this is a coinbase (block reward) transaction.
    pub fn is_coinbase(&self) -> bool {
        self.from == COINBASE_FROM
    }

    /// The canonical bytes covered by the tx id and the signature.
    pub fn signable_bytes(&self) -> Vec<u8> {
        format!(
            "{}|{}|{}|{}|{}|{}",
            self.from, self.to, self.amount, self.fee, self.nonce, self.timestamp
        )
        .into_bytes()
    }

    /// Transaction id: hex-encoded SHA-256 of the signable bytes.
    pub fn id(&self) -> String {
        hex::encode(Sha256::digest(self.signable_bytes()))
    }

    /// Sign this transaction with `wallet`, filling in `public_key_b64` and
    /// `signature_b64`.
    pub fn sign(&mut self, wallet: &Wallet) {
        self.public_key_b64 = wallet.pk_b64();
        self.signature_b64 = BASE64.encode(wallet.sign(&self.signable_bytes()).to_bytes());
    }

    /// True if the transaction carries a signature.
    pub fn is_signed(&self) -> bool {
        !self.signature_b64.is_empty()
    }

    /// Amount plus fee, or `None` on overflow.
    pub fn total_cost(&self) -> Option<u64> {
        self.amount.checked_add(self.fee)
    }

    /// Verify the transaction:
    /// 1. a signature exists,
    /// 2. the public key is valid,
    /// 3. the signature matches the signable bytes,
    /// 4. `from` equals SHA-256 of the public key,
    /// 5. `amount` > 0,
    /// 6. `fee` may be 0 or higher (u64, nothing to check),
    /// 7. `to` is a well-formed address.
    ///
    /// Coinbase transactions are not verified here; block validation checks
    /// them against the block's reward and fees instead.
    pub fn verify(&self) -> Result<(), TxError> {
        // 1. Signature exists.
        if !self.is_signed() {
            return Err(TxError::MissingSignature);
        }
        let sig_bytes = BASE64
            .decode(&self.signature_b64)
            .map_err(|_| TxError::MalformedSignature)?;
        let sig_bytes: [u8; SIGNATURE_LENGTH] = sig_bytes
            .try_into()
            .map_err(|_| TxError::MalformedSignature)?;
        let signature = Signature::from_bytes(&sig_bytes);

        // 2. Public key is valid.
        let public_key =
            public_key_from_b64(&self.public_key_b64).map_err(|_| TxError::InvalidPublicKey)?;

        // 3. Signature matches the signable bytes.
        if !verify_signature(&public_key, &self.signable_bytes(), &signature) {
            return Err(TxError::BadSignature);
        }

        // 4. `from` equals SHA-256 of the public key.
        if self.from != crate::wallet::address_from_public_key(&public_key) {
            return Err(TxError::FromAddressMismatch);
        }

        // 5. Amount is positive.
        if self.amount == 0 {
            return Err(TxError::ZeroAmount);
        }

        // 6. Fee: any u64 value (including 0) is allowed.

        // 7. `to` address format.
        if !is_valid_address(&self.to) {
            return Err(TxError::InvalidToAddress);
        }

        Ok(())
    }
}

/// Errors produced by block validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockError {
    /// The stored hash does not match the recomputed block hash.
    HashMismatch,
    /// The block hash does not satisfy the block's difficulty.
    BadProofOfWork,
    /// A height-0 block must have prev_hash "GENESIS", difficulty 3, and no
    /// transactions.
    BadGenesis,
    /// A non-genesis block's first transaction must be a coinbase.
    MissingCoinbase,
    /// The coinbase pays the wrong amount, has a nonzero fee, the wrong
    /// nonce, or an invalid recipient.
    InvalidCoinbase,
    /// A coinbase transaction appears outside position 0.
    UnexpectedCoinbase,
    /// A regular transaction failed verification.
    InvalidTx { index: usize, error: TxError },
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BlockError::HashMismatch => write!(f, "block hash does not match contents"),
            BlockError::BadProofOfWork => {
                write!(f, "block hash does not meet its difficulty target")
            }
            BlockError::BadGenesis => write!(f, "malformed genesis block"),
            BlockError::MissingCoinbase => write!(f, "first transaction must be the coinbase"),
            BlockError::InvalidCoinbase => write!(f, "coinbase transaction is invalid"),
            BlockError::UnexpectedCoinbase => {
                write!(f, "coinbase transaction outside position 0")
            }
            BlockError::InvalidTx { index, error } => {
                write!(f, "transaction {index} is invalid: {error}")
            }
        }
    }
}

impl std::error::Error for BlockError {}

/// One step of a Merkle proof: a sibling hash and which side it sits on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerkleStep {
    /// The sibling node's hash.
    pub hash: String,
    /// True if the sibling is the left child (so the running hash is right).
    pub left: bool,
}

/// A Merkle proof that a transaction is committed by a block's `tx_root`.
/// A light client verifies `txid` + `proof_path` recompute to `root`, then
/// checks `root` equals the `tx_root` of a proof-of-work-valid header at
/// `block_height` - all without downloading the block's transactions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerkleProof {
    /// The transaction being proven.
    pub txid: String,
    /// Hash of the block that contains it.
    pub block_hash: String,
    /// Height of that block.
    pub block_height: u64,
    /// Sibling hashes from the leaf up to the root.
    pub proof_path: Vec<MerkleStep>,
    /// The Merkle root the path recomputes to (the block's `tx_root`).
    pub root: String,
}

/// The parent hash of two Merkle children.
fn merkle_parent(left: &str, right: &str) -> String {
    hex::encode(Sha256::digest(format!("{left}{right}").into_bytes()))
}

/// Merkle root over `leaves` (transaction ids). Empty set hashes the empty
/// string; a single leaf is its own root; odd levels duplicate the last
/// node (Bitcoin-style).
pub fn merkle_root_of(leaves: &[String]) -> String {
    if leaves.is_empty() {
        return hex::encode(Sha256::digest([]));
    }
    let mut level: Vec<String> = leaves.to_vec();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut i = 0;
        while i < level.len() {
            let left = &level[i];
            let right = if i + 1 < level.len() {
                &level[i + 1]
            } else {
                left
            };
            next.push(merkle_parent(left, right));
            i += 2;
        }
        level = next;
    }
    level
        .into_iter()
        .next()
        .expect("non-empty level has a root")
}

/// The sibling path proving `leaves[index]` is in the tree.
pub fn merkle_proof_of(leaves: &[String], mut index: usize) -> Vec<MerkleStep> {
    let mut path = Vec::new();
    let mut level: Vec<String> = leaves.to_vec();
    while level.len() > 1 {
        let sibling_index = if index % 2 == 0 {
            // This node is a left child; its sibling is the right one, or
            // itself when it is the last node of an odd level.
            if index + 1 < level.len() {
                index + 1
            } else {
                index
            }
        } else {
            index - 1
        };
        path.push(MerkleStep {
            hash: level[sibling_index].clone(),
            left: sibling_index < index,
        });
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut i = 0;
        while i < level.len() {
            let left = &level[i];
            let right = if i + 1 < level.len() {
                &level[i + 1]
            } else {
                left
            };
            next.push(merkle_parent(left, right));
            i += 2;
        }
        index /= 2;
        level = next;
    }
    path
}

/// Verify a Merkle proof: recompute the root from the txid and sibling path
/// and check it equals the proof's claimed root. (A full SPV check then
/// confirms that root matches a PoW-valid header's `tx_root`.)
pub fn verify_merkle_proof(proof: &MerkleProof) -> bool {
    let mut current = proof.txid.clone();
    for step in &proof.proof_path {
        current = if step.left {
            merkle_parent(&step.hash, &current)
        } else {
            merkle_parent(&current, &step.hash)
        };
    }
    current == proof.root
}

/// A block header: the block's identity and proof-of-work commitment
/// without its transactions. Headers are downloaded first during sync so a
/// node can decide which full blocks it actually needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    /// Position in the chain.
    pub height: u64,
    /// Hash of the previous block.
    pub previous_hash: String,
    /// The block's own hash.
    pub hash: String,
    /// Unix timestamp (seconds).
    pub timestamp: u64,
    /// Required leading zero hex digits.
    pub difficulty: u32,
    /// Proof-of-work counter.
    pub nonce: u64,
    /// Commitment to the block's transactions: SHA-256 of the joined tx ids.
    pub tx_root: String,
}

/// A Veltris block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// Position in the chain; genesis is 0.
    pub height: u64,
    /// Hash of the previous block, or "GENESIS" for height 0.
    pub prev_hash: String,
    /// Unix timestamp (seconds) when mining started.
    pub timestamp: u64,
    /// Proof-of-work counter.
    pub nonce: u64,
    /// Required leading zero hex digits of this block's hash. Committed to
    /// by the hash itself, so it cannot be tampered with after mining.
    pub difficulty: u32,
    /// Transactions; for non-genesis blocks the coinbase must be first.
    pub txs: Vec<Tx>,
    /// SHA-256 of the block contents (see [`Block::compute_hash`]).
    pub hash: String,
}

impl Block {
    /// The deterministic devnet genesis block. Equivalent to
    /// [`Block::genesis_for`]`(Network::Devnet)`.
    pub fn genesis() -> Self {
        Self::genesis_for(Network::Devnet)
    }

    /// The deterministic genesis block for `network`: height 0, prev_hash
    /// "GENESIS", difficulty [`GENESIS_DIFFICULTY`], no transactions (no
    /// premine), and the network's genesis timestamp - so each network's
    /// genesis hashes differently and chains cannot cross networks. Mined with
    /// the network's proof-of-work algorithm and memoized (genesis is
    /// deterministic, so it is computed once per process and cloned after).
    ///
    /// # Panics
    ///
    /// For [`Network::Mainnet`]. The legacy mainnet genesis values are stale and
    /// are not the mainnet consensus; mainnet uses the frozen economic consensus
    /// path. Every real legacy-mainnet entry path is refused before reaching here.
    pub fn genesis_for(network: Network) -> Self {
        // Before a cache is chosen or anything is mined.
        assert!(
            network != Network::Mainnet,
            "legacy Network::Mainnet genesis is unavailable: it is not the mainnet \
             consensus. Mainnet uses the frozen economic consensus path (veltris-node, \
             network `veltris-mainnet`)"
        );
        fn cache(network: Network) -> &'static OnceLock<Block> {
            static DEVNET: OnceLock<Block> = OnceLock::new();
            static BETA: OnceLock<Block> = OnceLock::new();
            static TESTNET: OnceLock<Block> = OnceLock::new();
            match network {
                Network::Devnet => &DEVNET,
                Network::Beta => &BETA,
                Network::Testnet => &TESTNET,
                Network::Mainnet => unreachable!("legacy mainnet genesis is refused above"),
            }
        }
        cache(network)
            .get_or_init(|| {
                Self::mine_with_timestamp_pow(
                    0,
                    GENESIS_PREV_HASH.to_string(),
                    Vec::new(),
                    network.genesis_timestamp(),
                    network.genesis_difficulty(),
                    network.pow_algorithm(),
                )
            })
            .clone()
    }

    /// Mine a block with the legacy SHA-256 proof of work. Stamps the block
    /// with the current time. See [`Block::mine_with_pow`] to select an
    /// algorithm.
    pub fn mine(height: u64, prev_hash: String, txs: Vec<Tx>, difficulty: u32) -> Self {
        Self::mine_with_pow(height, prev_hash, txs, difficulty, PowAlgorithm::Sha256)
    }

    /// Mine a block under a chosen proof-of-work algorithm: grind the nonce
    /// until the algorithm's hash has `difficulty` leading zero hex digits.
    pub fn mine_with_pow(
        height: u64,
        prev_hash: String,
        txs: Vec<Tx>,
        difficulty: u32,
        algo: PowAlgorithm,
    ) -> Self {
        Self::mine_with_timestamp_pow(height, prev_hash, txs, now_unix_seconds(), difficulty, algo)
    }

    /// Mine with an explicit timestamp and proof-of-work algorithm.
    pub(crate) fn mine_with_timestamp_pow(
        height: u64,
        prev_hash: String,
        txs: Vec<Tx>,
        timestamp: u64,
        difficulty: u32,
        algo: PowAlgorithm,
    ) -> Self {
        let mut block = Block {
            height,
            prev_hash,
            timestamp,
            nonce: 0,
            difficulty,
            txs,
            hash: String::new(),
        };
        loop {
            let hash = block.pow_hash(algo);
            if hash_meets_difficulty(&hash, block.difficulty) {
                block.hash = hash;
                return block;
            }
            block.nonce += 1;
        }
    }

    /// The block hash: SHA-256 over height, prev_hash, timestamp, nonce,
    /// difficulty, and the transactions' Merkle root. Committing the Merkle
    /// root (rather than the raw joined tx ids) authenticates a header's
    /// `tx_root` under proof of work, which is what makes SPV sound. Any
    /// change to any transaction changes the root and thus the block hash.
    pub fn compute_hash(&self) -> String {
        let contents = format!(
            "{}|{}|{}|{}|{}|{}",
            self.height,
            self.prev_hash,
            self.timestamp,
            self.nonce,
            self.difficulty,
            self.merkle_root()
        );
        hex::encode(Sha256::digest(contents.into_bytes()))
    }

    /// The block's proof-of-work hash (hex) under `algo`. For
    /// [`PowAlgorithm::Sha256`] this is the legacy [`Block::compute_hash`]; for
    /// VeltrisHash it feeds the same committed fields - height, prev_hash,
    /// timestamp, nonce, difficulty, and the transaction Merkle root - into the
    /// memory-hard function, so tampering with any of them (difficulty
    /// included) changes the hash. Both are checked against the same difficulty
    /// (leading zero hex digits).
    pub fn pow_hash(&self, algo: PowAlgorithm) -> String {
        match algo {
            PowAlgorithm::Sha256 => self.compute_hash(),
            PowAlgorithm::Veltrishash {
                network_magic,
                scratchpad_bytes,
                iterations,
            } => {
                let input = self.veltrishash_input(network_magic);
                let params = VeltrisHashParams::new(scratchpad_bytes, iterations);
                hex::encode(veltris_hash(&input, &params))
            }
        }
    }

    /// Map the block's committed fields into a [`VeltrisHashInput`]. Difficulty
    /// is folded into the prev-hash commitment so it is authenticated by the
    /// proof of work exactly as it is in the legacy hash preimage.
    fn veltrishash_input(&self, network_magic: u32) -> VeltrisHashInput {
        let prev_commit = sha256_32(format!("{}|{}", self.prev_hash, self.difficulty).as_bytes());
        // `merkle_root()` is a 32-byte SHA-256 in hex; decode it directly, and
        // fall back to hashing the string if it is ever not 32 bytes.
        let merkle_hex = self.merkle_root();
        let mut merkle_commit = [0u8; 32];
        match hex::decode(&merkle_hex) {
            Ok(bytes) if bytes.len() == 32 => merkle_commit.copy_from_slice(&bytes),
            _ => merkle_commit = sha256_32(merkle_hex.as_bytes()),
        }
        VeltrisHashInput {
            network_magic,
            height: self.height,
            prev_hash: prev_commit,
            merkle_root: merkle_commit,
            timestamp: self.timestamp,
            nonce: self.nonce,
        }
    }

    /// Merkle root over this block's transaction ids. Committed inside the
    /// block hash (see [`Block::compute_hash`]), so a PoW-valid header's
    /// `tx_root` cannot be forged - the basis for SPV.
    pub fn merkle_root(&self) -> String {
        let tx_ids: Vec<String> = self.txs.iter().map(|tx| tx.id()).collect();
        merkle_root_of(&tx_ids)
    }

    /// Alias for [`Block::merkle_root`]; the value carried in a [`Header`].
    pub fn tx_root(&self) -> String {
        self.merkle_root()
    }

    /// A Merkle proof that `txid` is in this block, or `None` if the block
    /// does not contain it.
    pub fn merkle_proof(&self, txid: &str) -> Option<MerkleProof> {
        let tx_ids: Vec<String> = self.txs.iter().map(|tx| tx.id()).collect();
        let index = tx_ids.iter().position(|id| id == txid)?;
        Some(MerkleProof {
            txid: txid.to_string(),
            block_hash: self.hash.clone(),
            block_height: self.height,
            proof_path: merkle_proof_of(&tx_ids, index),
            root: merkle_root_of(&tx_ids),
        })
    }

    /// This block's header (identity + PoW, without the transactions).
    pub fn header(&self) -> Header {
        Header {
            height: self.height,
            previous_hash: self.prev_hash.clone(),
            hash: self.hash.clone(),
            timestamp: self.timestamp,
            difficulty: self.difficulty,
            nonce: self.nonce,
            tx_root: self.tx_root(),
        }
    }

    /// Sum of the fees of all non-coinbase transactions, or `None` on
    /// overflow.
    pub fn total_fees(&self) -> Option<u64> {
        self.txs
            .iter()
            .filter(|tx| !tx.is_coinbase())
            .try_fold(0u64, |acc, tx| acc.checked_add(tx.fee))
    }

    /// Validate the block:
    /// - stored hash matches the recomputed hash,
    /// - hash meets the block's difficulty,
    /// - genesis (height 0) has prev_hash "GENESIS", difficulty 3, and no
    ///   transactions,
    /// - otherwise the first tx is a valid coinbase paying exactly the
    ///   height's block reward + total fees, no other coinbase appears,
    /// - every other transaction passes [`Tx::verify`].
    ///
    /// Whether `difficulty` is the value the chain expects at this height is
    /// a chain-level check (`Chain::validate_next_block`). Uses the legacy
    /// SHA-256 proof of work; see [`Block::validate_with_pow`] to validate
    /// under a chosen algorithm.
    pub fn validate(&self) -> Result<(), BlockError> {
        self.validate_with_pow(PowAlgorithm::Sha256)
    }

    /// Like [`Block::validate`] but checks the proof of work under `algo`. The
    /// stored `hash` must equal the block's `pow_hash(algo)` and meet the
    /// block's difficulty; every other rule (genesis shape, coinbase, tx
    /// signatures) is algorithm-independent.
    pub fn validate_with_pow(&self, algo: PowAlgorithm) -> Result<(), BlockError> {
        // Hash correctness under the selected proof-of-work algorithm.
        if self.hash != self.pow_hash(algo) {
            return Err(BlockError::HashMismatch);
        }

        // Proof of work against the block's own difficulty.
        if !hash_meets_difficulty(&self.hash, self.difficulty) {
            return Err(BlockError::BadProofOfWork);
        }

        // Genesis: fixed prev_hash, an in-range difficulty, no transactions,
        // no premine. The exact per-network genesis difficulty is pinned by
        // `Chain::load` (full-equality against `Block::genesis_for`), so here
        // we only bound-check it rather than hard-coding one network's value.
        if self.height == 0 {
            if self.prev_hash != GENESIS_PREV_HASH
                || self.difficulty < MIN_DIFFICULTY
                || self.difficulty > MAX_DIFFICULTY
                || !self.txs.is_empty()
            {
                return Err(BlockError::BadGenesis);
            }
            return Ok(());
        }

        // Coinbase must exist and be first.
        let Some(coinbase) = self.txs.first() else {
            return Err(BlockError::MissingCoinbase);
        };
        if !coinbase.is_coinbase() {
            return Err(BlockError::MissingCoinbase);
        }

        // Coinbase must pay exactly the height's reward + fees, with no fee
        // of its own, the block height as nonce, and a well-formed recipient.
        let expected_amount = self
            .total_fees()
            .and_then(|fees| block_reward_stardust(self.height).checked_add(fees))
            .ok_or(BlockError::InvalidCoinbase)?;
        if coinbase.amount != expected_amount
            || coinbase.fee != 0
            || coinbase.nonce != self.height
            || !is_valid_address(&coinbase.to)
        {
            return Err(BlockError::InvalidCoinbase);
        }

        // Every other transaction must verify and must not be a coinbase.
        for (index, tx) in self.txs.iter().enumerate().skip(1) {
            if tx.is_coinbase() {
                return Err(BlockError::UnexpectedCoinbase);
            }
            tx.verify()
                .map_err(|error| BlockError::InvalidTx { index, error })?;
        }

        Ok(())
    }
}

/// SHA-256 of `bytes` as a fixed 32-byte array.
fn sha256_32(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&Sha256::digest(bytes));
    out
}

/// Current Unix time in seconds.
pub fn now_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is set before 1970")
        .as_secs()
}

/// Parse a decimal VLTR amount ("1", "0.5", "12.00000001") into Stardust.
/// At most 8 fractional digits; no signs.
pub fn parse_vltr(s: &str) -> Option<u64> {
    let s = s.trim();
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, f),
        None => (s, ""),
    };
    if whole.is_empty() && frac.is_empty() {
        return None;
    }
    if frac.len() > 8 || whole.contains(['+', '-']) {
        return None;
    }
    let whole: u64 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let frac: u64 = format!("{frac:0<8}").parse().ok()?;
    whole.checked_mul(STARDUST_PER_VLTR)?.checked_add(frac)
}

/// Format Stardust as a decimal VLTR string with trailing zeros trimmed.
pub fn format_vltr(stardust: u64) -> String {
    let whole = stardust / STARDUST_PER_VLTR;
    let frac = stardust % STARDUST_PER_VLTR;
    if frac == 0 {
        whole.to_string()
    } else {
        let frac = format!("{frac:08}");
        format!("{whole}.{}", frac.trim_end_matches('0'))
    }
}

/// Format a signed Stardust delta (pending balances can be negative).
pub fn format_vltr_signed(stardust: i128) -> String {
    let magnitude = u64::try_from(stardust.unsigned_abs()).unwrap_or(u64::MAX);
    if stardust < 0 {
        format!("-{}", format_vltr(magnitude))
    } else {
        format_vltr(magnitude)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::Wallet;

    fn signed_tx(wallet: &Wallet) -> Tx {
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(wallet.address(), recipient, 1_000, 10, 0);
        tx.sign(wallet);
        tx
    }

    /// A valid height-1 block on top of genesis: coinbase plus one signed tx.
    fn mined_block(txs_after_coinbase: Vec<Tx>) -> Block {
        let genesis = Block::genesis();
        let miner = Wallet::generate().address();
        let fees: u64 = txs_after_coinbase.iter().map(|tx| tx.fee).sum();
        let mut txs = vec![Tx::coinbase(miner, 1, fees)];
        txs.extend(txs_after_coinbase);
        Block::mine(1, genesis.hash, txs, GENESIS_DIFFICULTY)
    }

    // ---- Tx tests (Phase 3) ----

    #[test]
    fn sign_and_verify_valid_tx() {
        let wallet = Wallet::generate();
        let tx = signed_tx(&wallet);
        assert_eq!(tx.verify(), Ok(()));
    }

    #[test]
    fn reject_tampered_amount() {
        let wallet = Wallet::generate();
        let mut tx = signed_tx(&wallet);
        tx.amount += 1;
        assert_eq!(tx.verify(), Err(TxError::BadSignature));
    }

    #[test]
    fn reject_wrong_from_address() {
        let wallet = Wallet::generate();
        let imposter = Wallet::generate();
        let recipient = Wallet::generate().address();
        // Claim to spend from `imposter` but sign with `wallet`'s key over
        // those exact bytes, so the signature itself is valid.
        let mut tx = Tx::new_unsigned(imposter.address(), recipient, 1_000, 10, 0);
        tx.sign(&wallet);
        assert_eq!(tx.verify(), Err(TxError::FromAddressMismatch));
    }

    #[test]
    fn reject_missing_signature() {
        let wallet = Wallet::generate();
        let recipient = Wallet::generate().address();
        let tx = Tx::new_unsigned(wallet.address(), recipient, 1_000, 10, 0);
        assert_eq!(tx.verify(), Err(TxError::MissingSignature));
    }

    #[test]
    fn reject_invalid_to_address() {
        let wallet = Wallet::generate();
        let mut tx = Tx::new_unsigned(wallet.address(), "not-an-address".to_string(), 1_000, 0, 0);
        tx.sign(&wallet);
        assert_eq!(tx.verify(), Err(TxError::InvalidToAddress));
    }

    #[test]
    fn reject_zero_amount() {
        let wallet = Wallet::generate();
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(wallet.address(), recipient, 0, 10, 0);
        tx.sign(&wallet);
        assert_eq!(tx.verify(), Err(TxError::ZeroAmount));
    }

    #[test]
    fn zero_fee_is_allowed() {
        let wallet = Wallet::generate();
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(wallet.address(), recipient, 1_000, 0, 0);
        tx.sign(&wallet);
        assert_eq!(tx.verify(), Ok(()));
    }

    #[test]
    fn tx_id_is_sha256_of_signable_bytes_and_deterministic() {
        let wallet = Wallet::generate();
        let tx = signed_tx(&wallet);
        assert_eq!(tx.id(), hex::encode(Sha256::digest(tx.signable_bytes())));
        assert_eq!(tx.id().len(), 64);
        assert_eq!(tx.id(), tx.clone().id());

        let mut other = tx.clone();
        other.nonce += 1;
        assert_ne!(tx.id(), other.id());
    }

    #[test]
    fn signing_does_not_change_the_id() {
        let wallet = Wallet::generate();
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(wallet.address(), recipient, 1_000, 10, 0);
        let id_before = tx.id();
        tx.sign(&wallet);
        assert_eq!(tx.id(), id_before);
    }

    #[test]
    fn parse_vltr_handles_whole_and_decimal_amounts() {
        assert_eq!(parse_vltr("1"), Some(STARDUST_PER_VLTR));
        assert_eq!(parse_vltr("0.5"), Some(50_000_000));
        assert_eq!(parse_vltr("1.5"), Some(150_000_000));
        assert_eq!(parse_vltr("0.00000001"), Some(1)); // one Stardust
        assert_eq!(parse_vltr("40000000"), Some(crate::MAX_SUPPLY_STARDUST));
        assert_eq!(parse_vltr(".5"), Some(50_000_000));
        assert_eq!(parse_vltr("2."), Some(200_000_000));
    }

    #[test]
    fn parse_vltr_rejects_malformed_amounts() {
        assert_eq!(parse_vltr(""), None);
        assert_eq!(parse_vltr("."), None);
        assert_eq!(parse_vltr("abc"), None);
        assert_eq!(parse_vltr("1.2.3"), None);
        assert_eq!(parse_vltr("-1"), None);
        assert_eq!(parse_vltr("+1"), None);
        assert_eq!(parse_vltr("0.123456789"), None); // 9 decimals
        assert_eq!(parse_vltr("99999999999999999999"), None); // overflow
    }

    #[test]
    fn format_vltr_trims_trailing_zeros() {
        assert_eq!(format_vltr(STARDUST_PER_VLTR), "1");
        assert_eq!(format_vltr(150_000_000), "1.5");
        assert_eq!(format_vltr(1), "0.00000001");
        assert_eq!(format_vltr(0), "0");
    }

    #[test]
    fn format_vltr_signed_handles_negatives() {
        assert_eq!(format_vltr_signed(-150_000_000), "-1.5");
        assert_eq!(format_vltr_signed(150_000_000), "1.5");
        assert_eq!(format_vltr_signed(0), "0");
    }

    #[test]
    fn total_cost_checks_overflow() {
        let wallet = Wallet::generate();
        let recipient = Wallet::generate().address();
        let tx = Tx::new_unsigned(wallet.address(), recipient.clone(), 1_000, 10, 0);
        assert_eq!(tx.total_cost(), Some(1_010));

        let overflow = Tx::new_unsigned(wallet.address(), recipient, u64::MAX, 1, 0);
        assert_eq!(overflow.total_cost(), None);
    }

    // ---- Block tests (Phase 4 + Phase 11 difficulty) ----

    #[test]
    fn genesis_is_valid_at_the_networks_difficulty() {
        // Devnet genesis uses the (reduced) devnet starting difficulty.
        let genesis = Block::genesis();
        assert_eq!(genesis.height, 0);
        assert_eq!(genesis.prev_hash, GENESIS_PREV_HASH);
        assert_eq!(genesis.difficulty, Network::Devnet.genesis_difficulty());
        assert!(genesis.txs.is_empty(), "genesis must carry no premine");
        assert!(
            genesis
                .hash
                .starts_with(&"0".repeat(genesis.difficulty as usize))
        );
        // Devnet's proof of work is VeltrisHash; validate under it.
        assert_eq!(
            genesis.validate_with_pow(Network::Devnet.pow_algorithm()),
            Ok(())
        );
        // Deterministic: every node derives the identical genesis block.
        assert_eq!(genesis, Block::genesis());
    }

    /// A block carrying `count` distinct dummy transactions (ids only need
    /// to differ for Merkle math; chain validity is irrelevant here).
    fn block_with_txs(count: usize) -> Block {
        let wallet = Wallet::generate();
        let mut txs = vec![Tx::coinbase(wallet.address(), 1, 0)];
        for nonce in 0..count.saturating_sub(1) as u64 {
            let mut tx = Tx::new_unsigned(
                wallet.address(),
                Wallet::generate().address(),
                1_000,
                0,
                nonce,
            );
            tx.sign(&wallet);
            txs.push(tx);
        }
        Block::mine(1, Block::genesis().hash, txs, GENESIS_DIFFICULTY)
    }

    #[test]
    fn merkle_root_single_tx_is_the_txid() {
        let block = block_with_txs(1);
        assert_eq!(block.txs.len(), 1);
        assert_eq!(block.merkle_root(), block.txs[0].id());
    }

    #[test]
    fn merkle_root_multiple_txs_is_deterministic() {
        let block = block_with_txs(3);
        let ids: Vec<String> = block.txs.iter().map(|t| t.id()).collect();
        // Three leaves: parent(parent(0,1), parent(2,2)).
        let expected = {
            let a = super::merkle_parent(&ids[0], &ids[1]);
            let b = super::merkle_parent(&ids[2], &ids[2]);
            super::merkle_parent(&a, &b)
        };
        assert_eq!(block.merkle_root(), expected);
        // Order matters and the root is stable across calls.
        assert_eq!(block.merkle_root(), merkle_root_of(&ids));
        let mut swapped = ids.clone();
        swapped.swap(0, 1);
        assert_ne!(merkle_root_of(&swapped), block.merkle_root());
    }

    #[test]
    fn merkle_proof_verifies_for_every_tx() {
        let block = block_with_txs(4);
        for tx in &block.txs {
            let proof = block.merkle_proof(&tx.id()).unwrap();
            assert!(verify_merkle_proof(&proof));
            assert_eq!(proof.root, block.merkle_root());
            assert_eq!(proof.block_hash, block.hash);
            assert_eq!(proof.block_height, block.height);
        }
    }

    #[test]
    fn tampered_proof_fails() {
        let block = block_with_txs(4);
        let target = block.txs[2].id();
        let good = block.merkle_proof(&target).unwrap();
        assert!(verify_merkle_proof(&good));

        // Wrong txid.
        let mut wrong_tx = good.clone();
        wrong_tx.txid = block.txs[0].id();
        assert!(!verify_merkle_proof(&wrong_tx));

        // Flipped sibling side.
        let mut flipped = good.clone();
        if let Some(step) = flipped.proof_path.first_mut() {
            step.left = !step.left;
        }
        assert!(!verify_merkle_proof(&flipped));

        // Corrupted sibling hash.
        let mut corrupt = good.clone();
        corrupt.proof_path[0].hash = "00".repeat(32);
        assert!(!verify_merkle_proof(&corrupt));

        // Proof recomputes to a root that no longer matches the header.
        let mut bad_root = good;
        bad_root.root = "ff".repeat(32);
        assert!(!verify_merkle_proof(&bad_root));
    }

    #[test]
    fn tx_not_in_block_returns_none() {
        let block = block_with_txs(3);
        assert!(block.merkle_proof(&"de".repeat(32)).is_none());
    }

    #[test]
    fn header_serializes_and_matches_block() {
        let wallet = Wallet::generate();
        let block = mined_block(vec![signed_tx(&wallet)]);
        let header = block.header();
        assert_eq!(header.height, block.height);
        assert_eq!(header.previous_hash, block.prev_hash);
        assert_eq!(header.hash, block.hash);
        assert_eq!(header.timestamp, block.timestamp);
        assert_eq!(header.difficulty, block.difficulty);
        assert_eq!(header.nonce, block.nonce);
        assert_eq!(header.tx_root, block.tx_root());

        // JSON round trip.
        let json = serde_json::to_string(&header).unwrap();
        let back: Header = serde_json::from_str(&json).unwrap();
        assert_eq!(back, header);

        // tx_root actually commits to the transactions.
        let mut tampered = block.clone();
        tampered.txs[1].amount += 1;
        assert_ne!(tampered.tx_root(), block.tx_root());
    }

    #[test]
    fn genesis_hash_differs_per_network() {
        use crate::network::Network;
        let d = Block::genesis_for(Network::Devnet);
        let b = Block::genesis_for(Network::Beta);
        let t = Block::genesis_for(Network::Testnet);
        assert_eq!(d, Block::genesis(), "genesis() is the devnet genesis");
        assert_ne!(d.hash, t.hash);
        assert_ne!(d.hash, b.hash);
        assert_ne!(b.hash, t.hash);
        // All are valid genesis blocks under their network's proof of work.
        for (g, net) in [
            (&d, Network::Devnet),
            (&b, Network::Beta),
            (&t, Network::Testnet),
        ] {
            assert_eq!(g.validate_with_pow(net.pow_algorithm()), Ok(()));
            assert_eq!(g.height, 0);
            assert!(g.txs.is_empty());
        }
    }

    #[test]
    #[should_panic(expected = "legacy Network::Mainnet genesis is unavailable")]
    fn legacy_mainnet_genesis_fails_closed() {
        let _ = Block::genesis_for(crate::network::Network::Mainnet);
    }

    #[test]
    fn mining_respects_difficulty() {
        let genesis = Block::genesis();
        let miner = Wallet::generate().address();
        for difficulty in [1, 2, 4] {
            let block = Block::mine(
                1,
                genesis.hash.clone(),
                vec![Tx::coinbase(miner.clone(), 1, 0)],
                difficulty,
            );
            assert!(hash_meets_difficulty(&block.hash, difficulty));
            assert!(block.hash.starts_with(&"0".repeat(difficulty as usize)));
            assert_eq!(block.difficulty, difficulty);
            assert_eq!(block.validate(), Ok(()));
        }
    }

    #[test]
    fn difficulty_adjustment_follows_block_times() {
        let target = TARGET_BLOCK_TIME_SECS;
        // Too fast: difficulty rises by exactly 1.
        assert_eq!(adjust_difficulty(3, target - 1, target), 4);
        // Too slow: difficulty falls by exactly 1.
        assert_eq!(adjust_difficulty(3, target + 1, target), 2);
        // On target: unchanged.
        assert_eq!(adjust_difficulty(3, target, target), 3);
        // The target is a parameter: a shorter (devnet-style) target flips the
        // verdict for the same average block time.
        assert_eq!(
            adjust_difficulty(3, 20, 15),
            2,
            "20s avg is slow vs a 15s target"
        );
        assert_eq!(
            adjust_difficulty(3, 10, 15),
            4,
            "10s avg is fast vs a 15s target"
        );
    }

    #[test]
    fn difficulty_never_below_min_or_above_max() {
        let target = TARGET_BLOCK_TIME_SECS;
        assert_eq!(
            adjust_difficulty(MIN_DIFFICULTY, u64::MAX, target),
            MIN_DIFFICULTY
        );
        assert_eq!(adjust_difficulty(MAX_DIFFICULTY, 0, target), MAX_DIFFICULTY);
        // Even out-of-range inputs come back clamped.
        assert_eq!(adjust_difficulty(0, u64::MAX, target), MIN_DIFFICULTY);
        assert_eq!(adjust_difficulty(u32::MAX, 0, target), MAX_DIFFICULTY);
    }

    #[test]
    fn tampering_with_difficulty_breaks_the_hash() {
        let mut block = mined_block(vec![]);
        block.difficulty = 1; // try to lower the bar after mining
        assert_eq!(block.validate(), Err(BlockError::HashMismatch));
    }

    #[test]
    fn mined_block_is_valid() {
        let wallet = Wallet::generate();
        let block = mined_block(vec![signed_tx(&wallet)]);
        assert!(hash_meets_difficulty(&block.hash, block.difficulty));
        assert_eq!(block.validate(), Ok(()));
    }

    #[test]
    fn bad_hash_rejected() {
        let mut block = mined_block(vec![]);
        // Flip the last hash character.
        let flipped = if block.hash.ends_with('0') { '1' } else { '0' };
        block.hash.pop();
        block.hash.push(flipped);
        assert_eq!(block.validate(), Err(BlockError::HashMismatch));
    }

    #[test]
    fn bad_pow_rejected() {
        let mut block = mined_block(vec![]);
        // Walk the nonce until the (correctly computed) hash fails PoW.
        loop {
            block.nonce += 1;
            block.hash = block.compute_hash();
            if !hash_meets_difficulty(&block.hash, block.difficulty) {
                break;
            }
        }
        assert_eq!(block.validate(), Err(BlockError::BadProofOfWork));
    }

    #[test]
    fn missing_coinbase_rejected() {
        let wallet = Wallet::generate();
        let genesis = Block::genesis();

        // No transactions at all.
        let empty = Block::mine(1, genesis.hash.clone(), vec![], GENESIS_DIFFICULTY);
        assert_eq!(empty.validate(), Err(BlockError::MissingCoinbase));

        // A regular transaction in first position instead of the coinbase.
        let no_coinbase = Block::mine(
            1,
            genesis.hash,
            vec![signed_tx(&wallet)],
            GENESIS_DIFFICULTY,
        );
        assert_eq!(no_coinbase.validate(), Err(BlockError::MissingCoinbase));
    }

    #[test]
    fn wrong_coinbase_amount_rejected() {
        let genesis = Block::genesis();
        let miner = Wallet::generate().address();
        let mut coinbase = Tx::coinbase(miner, 1, 0);
        coinbase.amount += 1; // try to mint extra supply
        let block = Block::mine(1, genesis.hash, vec![coinbase], GENESIS_DIFFICULTY);
        assert_eq!(block.validate(), Err(BlockError::InvalidCoinbase));
    }

    #[test]
    fn coinbase_must_include_fees() {
        let wallet = Wallet::generate();
        let genesis = Block::genesis();
        let miner = Wallet::generate().address();
        let tx = signed_tx(&wallet); // fee = 10
        // Coinbase claims 0 fees while the block carries a fee-paying tx.
        let coinbase = Tx::coinbase(miner, 1, 0);
        let block = Block::mine(1, genesis.hash, vec![coinbase, tx], GENESIS_DIFFICULTY);
        assert_eq!(block.validate(), Err(BlockError::InvalidCoinbase));
    }

    #[test]
    fn second_coinbase_rejected() {
        let genesis = Block::genesis();
        let miner = Wallet::generate().address();
        let coinbase = Tx::coinbase(miner.clone(), 1, 0);
        let mut extra = Tx::coinbase(miner, 1, 0);
        extra.timestamp += 1; // distinct id
        let block = Block::mine(1, genesis.hash, vec![coinbase, extra], GENESIS_DIFFICULTY);
        assert_eq!(block.validate(), Err(BlockError::UnexpectedCoinbase));
    }

    #[test]
    fn invalid_tx_in_block_rejected() {
        let wallet = Wallet::generate();
        let mut tx = signed_tx(&wallet);
        tx.amount += 1; // break the signature, then mine the block around it
        let block = mined_block(vec![tx]);
        assert_eq!(
            block.validate(),
            Err(BlockError::InvalidTx {
                index: 1,
                error: TxError::BadSignature
            })
        );
    }

    #[test]
    fn tampering_with_a_tx_breaks_the_block_hash() {
        let wallet = Wallet::generate();
        let mut block = mined_block(vec![signed_tx(&wallet)]);
        block.txs[1].amount += 1; // tx id changes, so the block hash must too
        assert_eq!(block.validate(), Err(BlockError::HashMismatch));
    }

    // ---- Per-network proof-of-work selection (Phase 42) ----

    #[test]
    fn devnet_mines_and_validates_veltrishash_blocks() {
        let algo = Network::Devnet.pow_algorithm();
        assert!(matches!(algo, PowAlgorithm::Veltrishash { .. }));
        let miner = Wallet::generate().address();
        let genesis = Block::genesis_for(Network::Devnet);
        // Difficulty 1 keeps the VeltrisHash grind fast in tests.
        let block = Block::mine_with_pow(1, genesis.hash, vec![Tx::coinbase(miner, 1, 0)], 1, algo);
        // The stored hash is the VeltrisHash digest and meets difficulty.
        assert_eq!(block.hash, block.pow_hash(algo));
        assert!(hash_meets_difficulty(&block.hash, 1));
        assert_eq!(block.validate_with_pow(algo), Ok(()));
        // It is genuinely not the legacy SHA-256 hash: the PoW really changed.
        assert_ne!(block.hash, block.compute_hash());
    }

    #[test]
    fn testnet_still_uses_legacy_sha256() {
        let net = Network::Testnet;
        assert_eq!(net.pow_algorithm(), PowAlgorithm::Sha256);
        let miner = Wallet::generate().address();
        let genesis = Block::genesis_for(net);
        let block = Block::mine_with_pow(
            1,
            genesis.hash,
            vec![Tx::coinbase(miner, 1, 0)],
            2,
            net.pow_algorithm(),
        );
        // Legacy hash == SHA-256 compute_hash; default validate() passes.
        assert_eq!(block.hash, block.compute_hash());
        assert_eq!(block.validate(), Ok(()));
    }

    #[test]
    fn wrong_pow_algorithm_rejected() {
        let dev = Network::Devnet.pow_algorithm();
        let miner = Wallet::generate().address();
        let genesis = Block::genesis_for(Network::Devnet);

        // A VeltrisHash-mined devnet block does not validate as SHA-256.
        let vh = Block::mine_with_pow(
            1,
            genesis.hash.clone(),
            vec![Tx::coinbase(miner.clone(), 1, 0)],
            1,
            dev,
        );
        assert_eq!(
            vh.validate_with_pow(PowAlgorithm::Sha256),
            Err(BlockError::HashMismatch)
        );
        assert_eq!(vh.validate_with_pow(dev), Ok(()));

        // A SHA-256 block does not validate as VeltrisHash.
        let legacy = Block::mine_with_pow(
            1,
            genesis.hash,
            vec![Tx::coinbase(miner, 1, 0)],
            1,
            PowAlgorithm::Sha256,
        );
        assert_eq!(legacy.validate_with_pow(dev), Err(BlockError::HashMismatch));
        assert_eq!(legacy.validate(), Ok(()));
    }
}
