//! Deterministic wallet core for the frozen UTXO chain (Phase 115).
//!
//! **The wallet is not consensus, and it contains no transaction validator.**
//! It observes the authoritative active chain ([`crate::econ_chain::EconomicChain`])
//! and the deterministic mempool ([`crate::econ_mempool::Mempool`]), decides which
//! coins it owns, builds candidate transactions, and hands them to
//! [`Mempool::admit`] — the same admission path every relayed transaction takes.
//! Every rule it could get wrong belongs to code it calls rather than code it
//! contains:
//!
//! | concern | reused, never re-implemented |
//! |---|---|
//! | ownership (`pkh`) | [`crate::authorization::pubkey_hash`] |
//! | sighash | [`crate::authorization::sighash`] + [`TxSighashCache`] |
//! | signature check | [`crate::authorization::verify_input_authorization`] |
//! | transaction bytes / `txid` / `wtxid` | [`crate::block_body::Transaction`] |
//! | coin model | [`crate::utxo::Utxo`] / [`crate::utxo::OutPoint`] / [`UtxoSet`] |
//! | maturity | [`crate::econ_block::COINBASE_MATURITY`] |
//! | dust floor | [`crate::utxo::MIN_OUTPUT_STARDUST`] |
//! | admission (fees, double-spends, policy) | [`Mempool::admit`] |
//! | active state | [`EconomicChain::utxo_set`] / [`EconomicChain::economic_tip`] |
//!
//! The wallet **never** constructs a signature format, a serialization, an
//! identifier, or a validity judgement of its own. After signing it re-checks its
//! own work with the frozen verifier, so a transaction that leaves this module has
//! already been accepted by the code that will judge it.
//!
//! # State model
//!
//! Confirmed state is maintained incrementally from block bodies and can always be
//! rebuilt from the chain by [`Wallet::rescan`]; cached state is never trusted over
//! active-chain data — [`Wallet::verify_against_chain`] proves the two agree.
//! Pending state is **derived fresh from the mempool** on every
//! [`Wallet::sync_mempool`], so it cannot drift.
//!
//! # Scope
//!
//! Wallet core only. No JSON-RPC, no GUI, no relay: a wallet submits to the local
//! mempool and relay stays a node concern. Key storage is
//! [`crate::econ_wallet_store`]; encrypted-at-rest storage and HD derivation are
//! documented as deferred rather than invented here.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ed25519_dalek::Signer;

use crate::authorization::{AuthError, TxSighashCache, sighash, verify_input_authorization};
use crate::block_body::BlockBody;
use crate::block_body::{
    INPUT_LEN, OUTPUT_LEN, OUTPUT_TYPE_P2PKH_ED25519, SEQUENCE_FINAL, TX_VERSION, Transaction,
    TxInput, TxOutput,
};
use crate::econ_address::{Address, AddressError, AddressNetwork};
use crate::econ_block::COINBASE_MATURITY;
use crate::econ_chain::{EconomicChain, HeaderId};
use crate::econ_mempool::{Mempool, MempoolConfig, MempoolError, TxAdmissionResult};
use crate::econ_wallet_store::{
    self as store, Keyring, Passphrase, WalletCipher, WalletDocument, WalletLock, WalletStoreError,
};
use crate::utxo::{MIN_OUTPUT_STARDUST, OutPoint, Utxo, UtxoSet};

/// A transaction identity.
pub type Txid = [u8; 32];

/// Fixed serialized overhead of a transaction: `version(4) ‖ in_count(4) ‖
/// out_count(4) ‖ locktime(8)`. Inputs and outputs are fixed width
/// ([`INPUT_LEN`] / [`OUTPUT_LEN`]), so a transaction's size is known exactly
/// before it is built — and, because a signature is always 64 bytes, signing
/// never changes it.
pub const TX_FIXED_OVERHEAD: usize = 4 + 4 + 4 + 8;

/// The exact serialized size of a transaction with `inputs` inputs and `outputs`
/// outputs. Asserted against [`Transaction::serialize`] by a test.
pub fn transaction_size(inputs: usize, outputs: usize) -> usize {
    TX_FIXED_OVERHEAD + inputs * INPUT_LEN + outputs * OUTPUT_LEN
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why a wallet operation failed. Every class the wallet can distinguish has its
/// own variant; no variant carries key material, and none is string-only.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum WalletError {
    /// An address could not be decoded (the [`AddressError`] names the exact
    /// class: checksum, alphabet, length, padding, version, prefix).
    InvalidAddress(AddressError),
    /// An address decoded but belongs to another network.
    WrongNetwork {
        /// The network this wallet uses.
        expected: AddressNetwork,
        /// The network the address carries.
        got: AddressNetwork,
    },
    /// An address checksum did not match.
    ChecksumMismatch,
    /// A private key was not accepted (not a usable Ed25519 key).
    InvalidPrivateKey,
    /// No wallet key owns the `pkh` a coin locks to.
    UnknownKey {
        /// The `pkh` that is not owned.
        pkh: [u8; 32],
    },
    /// The owning key is watch-only, so the wallet cannot sign for it.
    WatchOnlyKey {
        /// The watch-only `pkh`.
        pkh: [u8; 32],
    },
    /// A planned input is not a coin this wallet currently holds.
    UnknownInput {
        /// The offending outpoint.
        outpoint: OutPoint,
    },
    /// Spendable funds do not cover the amount plus the fee.
    InsufficientFunds {
        /// Amount plus fee required.
        required: u64,
        /// Spendable balance.
        available: u64,
    },
    /// Only immature coinbase funds would have covered the request.
    ImmatureFunds {
        /// Amount plus fee required.
        required: u64,
        /// Spendable (mature) balance.
        available: u64,
        /// Balance held in immature coinbase coins.
        immature: u64,
    },
    /// An explicit fee is below the minimum relay fee for the transaction's size.
    FeeTooLow {
        /// The fee offered.
        fee: u64,
        /// The minimum the policy requires.
        min: u64,
    },
    /// Amount arithmetic overflowed.
    AmountOverflow,
    /// A requested output is below the consensus dust floor.
    DustOutput {
        /// Index of the output in the request.
        index: usize,
        /// The amount requested.
        amount: u64,
        /// [`MIN_OUTPUT_STARDUST`].
        min: u64,
    },
    /// A spend request has no outputs.
    NoOutputs,
    /// Covering the request would need more inputs than the policy allows.
    TooManyInputs {
        /// Inputs that would be needed.
        needed: usize,
        /// The policy maximum.
        max: usize,
    },
    /// A signature could not be produced for an input (for example the revealed
    /// key is not the one that owns the coin).
    SigningFailed {
        /// The input being signed.
        input_index: usize,
        /// The reason, in the frozen verifier's own vocabulary.
        source: AuthError,
    },
    /// A signature was produced but the **frozen verifier** rejected it. This is
    /// the wallet checking its own work; it should be unreachable.
    AuthorizationFailed {
        /// The offending input.
        input_index: usize,
        /// The frozen verifier's reason.
        source: AuthError,
    },
    /// The mempool refused the transaction (its exact reason is carried through).
    MempoolRejected(MempoolError),
    /// The wallet is locked: secrets are not available for signing.
    Locked,
    /// The wallet store is corrupt.
    StoreCorrupt,
    /// The wallet file's version is not one this build understands.
    UnsupportedWalletVersion {
        /// The version in the file.
        got: u32,
        /// The version this build writes.
        expected: u32,
    },
    /// Another process holds the wallet lock.
    LockContention,
    /// A wallet-store failure that is not one of the classes above.
    Store(WalletStoreError),
    /// A rescan needs a block body this node does not have.
    RescanUnavailable {
        /// The height whose body is missing.
        height: u64,
    },
    /// Cached wallet state disagrees with the active chain.
    StateDivergence {
        /// Coins the wallet believes it holds.
        wallet_coins: usize,
        /// Wallet-owned coins the active chain holds.
        chain_coins: usize,
    },
}

impl core::fmt::Display for WalletError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for WalletError {}

impl From<AddressError> for WalletError {
    fn from(e: AddressError) -> WalletError {
        match e {
            AddressError::ChecksumMismatch => WalletError::ChecksumMismatch,
            AddressError::WrongNetwork { expected, got } => {
                WalletError::WrongNetwork { expected, got }
            }
            other => WalletError::InvalidAddress(other),
        }
    }
}

impl From<WalletStoreError> for WalletError {
    fn from(e: WalletStoreError) -> WalletError {
        match e {
            WalletStoreError::Corrupt(_) => WalletError::StoreCorrupt,
            WalletStoreError::UnsupportedVersion { got, expected } => {
                WalletError::UnsupportedWalletVersion { got, expected }
            }
            WalletStoreError::LockContention(_) => WalletError::LockContention,
            WalletStoreError::WrongNetwork { expected, got } => {
                WalletError::WrongNetwork { expected, got }
            }
            other => WalletError::Store(other),
        }
    }
}

// ---------------------------------------------------------------------------
// Balances & history
// ---------------------------------------------------------------------------

/// The wallet's balances, in Stardust. Definitions are exact and disjoint where
/// stated:
///
/// - `confirmed` — every wallet coin on the active chain, mature or not, spent by
///   a mempool transaction or not.
/// - `immature` — the part of `confirmed` held in coinbase coins that cannot yet
///   be spent at `tip + 1` ([`COINBASE_MATURITY`]).
/// - `pending_outgoing` — the part of `confirmed` consumed by a mempool
///   transaction.
/// - `available` — `confirmed` minus `immature` minus `pending_outgoing`: exactly
///   what coin selection may spend.
/// - `pending_incoming` — wallet outputs created by mempool transactions and not
///   themselves already spent in the mempool. **Not** part of `confirmed`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Balance {
    /// Confirmed total.
    pub confirmed: u64,
    /// Immature coinbase portion of `confirmed`.
    pub immature: u64,
    /// Spendable now.
    pub available: u64,
    /// Incoming, still unconfirmed.
    pub pending_incoming: u64,
    /// Confirmed coins consumed by mempool transactions.
    pub pending_outgoing: u64,
}

/// Where a wallet transaction currently sits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TxStatus {
    /// In the mempool only.
    Pending,
    /// In a block on the active chain.
    Confirmed {
        /// The block height.
        height: u64,
        /// The block identity.
        block: HeaderId,
    },
}

/// One transaction that touched this wallet.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WalletTxRecord {
    /// The transaction identity.
    pub txid: Txid,
    /// Pending or confirmed.
    pub status: TxStatus,
    /// Wallet outputs this transaction created.
    pub received: Vec<(OutPoint, Utxo)>,
    /// Wallet coins this transaction consumed (kept in full so a disconnect can
    /// restore them exactly).
    pub spent: Vec<(OutPoint, Utxo)>,
    /// Whether this was a coinbase.
    pub is_coinbase: bool,
}

impl WalletTxRecord {
    /// Value received by the wallet.
    pub fn received_value(&self) -> u64 {
        self.received.iter().map(|(_, c)| c.amount).sum()
    }
    /// Value spent from the wallet.
    pub fn spent_value(&self) -> u64 {
        self.spent.iter().map(|(_, c)| c.amount).sum()
    }
    /// Net effect on the wallet (may be negative: the fee plus what left).
    pub fn net_value(&self) -> i128 {
        self.received_value() as i128 - self.spent_value() as i128
    }
    /// The confirmation count at `tip_height`, or `0` while pending.
    pub fn confirmations(&self, tip_height: u64) -> u64 {
        match self.status {
            TxStatus::Pending => 0,
            TxStatus::Confirmed { height, .. } => tip_height.saturating_sub(height) + 1,
        }
    }
}

// ---------------------------------------------------------------------------
// Spend policy, requests & plans
// ---------------------------------------------------------------------------

/// How the wallet chooses fees and change. The fee rate is the **mempool's own**
/// minimum-relay rate unless the caller raises it, so a wallet transaction is
/// relayable by construction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SpendPolicy {
    /// Stardust per serialized byte.
    pub fee_rate: u64,
    /// The mempool's minimum relay rate; a fee below `rate × size` is refused.
    pub min_relay_fee_rate: u64,
    /// Change below this is uneconomic and is given to the miner instead.
    pub dust_threshold: u64,
    /// Maximum inputs one transaction may use.
    pub max_inputs: usize,
}

impl Default for SpendPolicy {
    fn default() -> SpendPolicy {
        SpendPolicy::from_mempool_config(&MempoolConfig::default())
    }
}

impl SpendPolicy {
    /// Derive the fee policy from the mempool policy the transaction will face —
    /// the wallet does not invent a fee schedule.
    pub fn from_mempool_config(cfg: &MempoolConfig) -> SpendPolicy {
        SpendPolicy {
            fee_rate: cfg.min_relay_fee_rate,
            min_relay_fee_rate: cfg.min_relay_fee_rate,
            dust_threshold: 1_000,
            max_inputs: 200,
        }
    }

    /// The minimum fee the mempool will accept for `size` bytes.
    pub fn min_fee_for_size(&self, size: usize) -> u64 {
        (self.min_relay_fee_rate as u128 * size as u128).min(u64::MAX as u128) as u64
    }

    /// This policy's fee for `size` bytes.
    pub fn fee_for_size(&self, size: usize) -> u64 {
        (self.fee_rate as u128 * size as u128).min(u64::MAX as u128) as u64
    }
}

/// How the fee for a spend is determined.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FeeChoice {
    /// Compute it from the policy rate and the exact serialized size.
    Estimated,
    /// Pay exactly this, provided it clears the minimum relay fee.
    Explicit(u64),
}

/// One recipient.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SpendOutput {
    /// The `pkh` to lock to.
    pub pkh: [u8; 32],
    /// The amount in Stardust.
    pub amount: u64,
}

impl SpendOutput {
    /// Pay `amount` to `address`.
    pub fn to_address(address: &Address, amount: u64) -> SpendOutput {
        SpendOutput {
            pkh: address.pkh(),
            amount,
        }
    }
}

/// A request to build a spend.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SpendRequest {
    /// Recipients, in the order they will appear in the transaction.
    pub outputs: Vec<SpendOutput>,
    /// How to price the transaction.
    pub fee: FeeChoice,
    /// Where change goes; defaults to the wallet's first key.
    pub change_to: Option<[u8; 32]>,
    /// Absolute-height locktime (`0` = no locktime).
    pub locktime: u64,
}

impl SpendRequest {
    /// A single-recipient request at the policy fee rate.
    pub fn pay(address: &Address, amount: u64) -> SpendRequest {
        SpendRequest {
            outputs: vec![SpendOutput::to_address(address, amount)],
            fee: FeeChoice::Estimated,
            change_to: None,
            locktime: 0,
        }
    }
}

/// The coins a spend will consume, and what it costs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CoinSelection {
    /// Chosen coins, ordered canonically by outpoint.
    pub inputs: Vec<(OutPoint, Utxo)>,
    /// Σ of the chosen coins.
    pub total_in: u64,
    /// The fee this spend pays.
    pub fee: u64,
    /// The change amount (`0` when there is no change output).
    pub change: u64,
}

/// An unsigned transaction plus everything needed to sign and audit it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TransactionPlan {
    /// The transaction with public keys filled in and signatures still zero.
    /// Its `txid` is already final (the `txid` preimage zeroes signatures).
    pub unsigned: Transaction,
    /// The coins each input spends, in input order.
    pub inputs: Vec<(OutPoint, Utxo)>,
    /// Σ inputs.
    pub total_in: u64,
    /// Σ outputs.
    pub total_out: u64,
    /// The fee (`total_in − total_out`).
    pub fee: u64,
    /// The change amount, if a change output was created.
    pub change: u64,
    /// Where the change output sits, if any (always last).
    pub change_index: Option<usize>,
    /// The exact serialized size, identical before and after signing.
    pub size: usize,
}

impl TransactionPlan {
    /// The identity this spend will have — unchanged by signing.
    pub fn txid(&self) -> Txid {
        self.unsigned.txid()
    }
}

// ---------------------------------------------------------------------------
// Coin selection
// ---------------------------------------------------------------------------

/// Deterministically choose coins covering `target` plus the fee.
///
/// Candidates are ordered **largest first, ties broken by outpoint**, and consumed
/// in that order, so identical wallet state and an identical request always give
/// an identical result — no randomness, no privacy shuffling (deliberately out of
/// scope for this phase).
///
/// At each step the requirement is recomputed, because adding an input raises the
/// size and therefore the fee. A change output is created only when it is worth
/// at least `dust_threshold`; otherwise the remainder is given to the miner rather
/// than creating an uneconomic output.
pub fn select_coins(
    candidates: &[(OutPoint, Utxo)],
    target: u64,
    recipient_outputs: usize,
    fee: FeeChoice,
    policy: &SpendPolicy,
) -> Result<CoinSelection, WalletError> {
    let mut ordered: Vec<(OutPoint, Utxo)> = candidates.to_vec();
    ordered.sort_by(|a, b| b.1.amount.cmp(&a.1.amount).then_with(|| a.0.cmp(&b.0)));

    let fee_for = |n_in: usize, n_out: usize| -> u64 {
        match fee {
            FeeChoice::Estimated => policy.fee_for_size(transaction_size(n_in, n_out)),
            FeeChoice::Explicit(f) => f,
        }
    };
    let required = |n_in: usize, with_change: bool| -> Result<u64, WalletError> {
        let n_out = recipient_outputs + usize::from(with_change);
        target
            .checked_add(fee_for(n_in, n_out))
            .ok_or(WalletError::AmountOverflow)
    };

    let available: u64 = ordered
        .iter()
        .try_fold(0u64, |a, (_, c)| a.checked_add(c.amount))
        .ok_or(WalletError::AmountOverflow)?;

    let mut chosen: Vec<(OutPoint, Utxo)> = Vec::new();
    let mut total: u64 = 0;
    for (op, coin) in ordered {
        if chosen.len() + 1 > policy.max_inputs {
            return Err(WalletError::TooManyInputs {
                needed: chosen.len() + 1,
                max: policy.max_inputs,
            });
        }
        total = total
            .checked_add(coin.amount)
            .ok_or(WalletError::AmountOverflow)?;
        chosen.push((op, coin));
        let k = chosen.len();

        // Exact spend: no change output at all.
        let need_exact = required(k, false)?;
        if total == need_exact {
            return finish(chosen, total, total - target, 0);
        }
        // With a change output.
        let need_change = required(k, true)?;
        if total >= need_change {
            let change = total - need_change;
            if change >= policy.dust_threshold {
                return finish(chosen, total, need_change - target, change);
            }
            // Uneconomic change: give it to the miner instead of creating dust.
            if total >= need_exact {
                return finish(chosen, total, total - target, 0);
            }
        } else if total >= need_exact {
            // Covers the amount and the (cheaper) no-change fee, but not the extra
            // output — spend it all as fee.
            return finish(chosen, total, total - target, 0);
        }
    }

    // Nothing covered it. Report the most specific reason the caller can act on.
    let required_min = required(chosen.len().max(1), true)?;
    Err(WalletError::InsufficientFunds {
        required: required_min,
        available,
    })
}

fn finish(
    mut inputs: Vec<(OutPoint, Utxo)>,
    total_in: u64,
    fee: u64,
    change: u64,
) -> Result<CoinSelection, WalletError> {
    // Canonical input order: by outpoint, independent of selection order.
    inputs.sort_by(|a, b| a.0.cmp(&b.0));
    debug_assert!(
        inputs.windows(2).all(|w| w[0].0 != w[1].0),
        "selection must never repeat an outpoint"
    );
    Ok(CoinSelection {
        inputs,
        total_in,
        fee,
        change,
    })
}

/// An Ed25519 private key is any 32 bytes, but a key whose public half is not a
/// canonical point could never authorize a spend.
fn check_private_key(bytes: &[u8; 32]) -> Result<(), WalletError> {
    let sk = ed25519_dalek::SigningKey::from_bytes(bytes);
    let pk = sk.verifying_key().to_bytes();
    ed25519_dalek::VerifyingKey::from_bytes(&pk).map_err(|_| WalletError::InvalidPrivateKey)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// The wallet
// ---------------------------------------------------------------------------

/// What [`Wallet::save`] did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SaveOutcome {
    /// The persistent state had changed and was written to the wallet's file.
    Written,
    /// Nothing persistent had changed, so the file already holds this state and
    /// was not rewritten.
    Unchanged,
    /// The wallet has no file (it was made with [`Wallet::new`]); nothing was
    /// written.
    InMemory,
}

/// How a wallet's file is stored (M-13). Decided when the wallet is opened or
/// created and kept for every later save and backup: nothing turns an
/// encrypted wallet into a plaintext one, or the reverse.
#[derive(Debug)]
enum Encryption {
    /// The v1 plaintext form.
    Plaintext,
    /// The encrypted form, with the key, salt and parameters for later saves.
    /// The passphrase is not kept; the key is wiped on drop and never cloned.
    Encrypted(WalletCipher),
}

/// A deterministic wallet over the frozen UTXO chain.
#[derive(Debug)]
pub struct Wallet {
    network: AddressNetwork,
    chain_id: u32,
    birth_height: u64,
    keyring: Keyring,
    policy: SpendPolicy,
    locked: bool,
    path: Option<PathBuf>,
    /// The lock for [`Wallet::path`], and NO LONGER MERELY HELD FOR ITS
    /// `Drop`. CYCLE 21, PRIORITY 6: it was `_lock`, which is exactly what the
    /// underscore said -- the pairing of "has a path" with "holds a lock" was
    /// kept by three constructors setting both on adjacent lines and checked
    /// by nothing. Every write now goes THROUGH this value, so the pairing is
    /// a requirement of the code that writes rather than a habit of the code
    /// that constructs.
    lock: Option<WalletLock>,
    encryption: Encryption,
    /// The persistent document — birth height and persistent keys — changed
    /// since it was last loaded or saved. A clean wallet is never rewritten, so
    /// an encrypted one does not take a new nonce for nothing.
    dirty: bool,
    confirmed: BTreeMap<OutPoint, Utxo>,
    pending_outputs: BTreeMap<OutPoint, Utxo>,
    pending_spends: BTreeSet<OutPoint>,
    history: BTreeMap<Txid, WalletTxRecord>,
    tip_height: u64,
    tip_hash: HeaderId,
}

impl Wallet {
    /// A new in-memory wallet (no file, no lock).
    pub fn new(network: AddressNetwork, chain_id: u32) -> Wallet {
        Wallet {
            network,
            chain_id,
            birth_height: 0,
            keyring: Keyring::new(),
            policy: SpendPolicy::default(),
            locked: false,
            path: None,
            lock: None,
            encryption: Encryption::Plaintext,
            dirty: false,
            confirmed: BTreeMap::new(),
            pending_outputs: BTreeMap::new(),
            pending_spends: BTreeSet::new(),
            history: BTreeMap::new(),
            tip_height: 0,
            tip_hash: [0u8; 32],
        }
    }

    /// Open the wallet file at `path`, creating it if absent, holding its
    /// exclusive lock for as long as the returned wallet lives. Wallet *state* is
    /// not stored: it is re-derived from the chain by [`Wallet::rescan`].
    pub fn open(
        path: &Path,
        network: AddressNetwork,
        chain_id: u32,
    ) -> Result<Wallet, WalletError> {
        let lock = WalletLock::acquire(path)?;
        let doc = if path.exists() {
            store::load_for(path, network, chain_id)?
        } else {
            let doc = WalletDocument {
                network,
                chain_id,
                birth_height: 0,
                keyring: Keyring::new(),
            };
            // Through the lock acquired above for this same `path`.
            store::save(&lock, &doc)?;
            doc
        };
        let mut w = Wallet::new(network, chain_id);
        w.birth_height = doc.birth_height;
        w.keyring = doc.keyring;
        w.path = Some(path.to_path_buf());
        w.lock = Some(lock);
        Ok(w)
    }

    /// Open the encrypted wallet file at `path` with `passphrase`, holding its
    /// lock like [`Wallet::open`]. The passphrase is consumed: once the key is
    /// derived it is dropped, and its memory wiped. A missing file is an error
    /// (an encrypted wallet is created only by [`Wallet::create_encrypted`]);
    /// a plaintext file is refused, never opened as plaintext.
    pub fn open_encrypted(
        path: &Path,
        network: AddressNetwork,
        chain_id: u32,
        passphrase: Passphrase,
    ) -> Result<Wallet, WalletError> {
        let lock = WalletLock::acquire(path)?;
        let (doc, cipher) = store::load_encrypted_for(path, network, chain_id, &passphrase)?;
        drop(passphrase);
        let mut w = Wallet::new(network, chain_id);
        w.birth_height = doc.birth_height;
        w.keyring = doc.keyring;
        w.path = Some(path.to_path_buf());
        w.lock = Some(lock);
        w.encryption = Encryption::Encrypted(cipher);
        Ok(w)
    }

    /// Create a new, empty encrypted wallet at `path` under `passphrase`, which
    /// must meet the setting minimum. A fresh salt and the writer-default
    /// parameters are used; the passphrase is consumed and wiped once the key is
    /// derived. Refused if a file already exists at `path`: no wallet is ever
    /// replaced, and no plaintext form is written first.
    pub fn create_encrypted(
        path: &Path,
        network: AddressNetwork,
        chain_id: u32,
        passphrase: Passphrase,
    ) -> Result<Wallet, WalletError> {
        let lock = WalletLock::acquire(path)?;
        if path.exists() {
            return Err(WalletError::Store(WalletStoreError::Io(format!(
                "{} already exists",
                path.display()
            ))));
        }
        let cipher = WalletCipher::create(&passphrase)?;
        drop(passphrase);
        Wallet::create_encrypted_with(path, network, chain_id, cipher, lock)
    }

    /// [`Wallet::create_encrypted`] once the key exists.
    fn create_encrypted_with(
        path: &Path,
        network: AddressNetwork,
        chain_id: u32,
        cipher: WalletCipher,
        lock: WalletLock,
    ) -> Result<Wallet, WalletError> {
        let doc = WalletDocument {
            network,
            chain_id,
            birth_height: 0,
            keyring: Keyring::new(),
        };
        // THROUGH THE LOCK THIS FUNCTION WAS GIVEN, which is the lock for
        // `path`: the caller acquired it by that name. Writing through it
        // rather than through `path` means the two cannot come apart.
        store::save_encrypted(&lock, &doc, &cipher)?;
        let mut w = Wallet::new(network, chain_id);
        w.path = Some(path.to_path_buf());
        w.lock = Some(lock);
        w.encryption = Encryption::Encrypted(cipher);
        Ok(w)
    }

    /// Whether this wallet's file is encrypted.
    pub fn is_encrypted(&self) -> bool {
        matches!(self.encryption, Encryption::Encrypted(_))
    }

    /// Whether the persistent document has changed since it was last loaded or
    /// saved.
    pub fn has_unsaved_changes(&self) -> bool {
        self.dirty
    }

    /// Apply `change` to the keyring, marking the wallet dirty exactly when its
    /// persistent keys changed. Session keys are not persistent and never do.
    fn change_keys<R>(&mut self, change: impl FnOnce(&mut Keyring) -> R) -> R {
        let before = self.keyring.persistent_only();
        let out = change(&mut self.keyring);
        if self.keyring.persistent_only() != before {
            self.dirty = true;
        }
        out
    }

    /// Persist the keyring to the wallet's file, in the form the wallet was
    /// opened or created in, and say what happened: written, or nothing to
    /// write because the file already holds this state, or no file at all. A
    /// failed save is an error, leaves the wallet dirty and the previous file in
    /// place; nothing falls back to another form.
    pub fn save(&mut self) -> Result<SaveOutcome, WalletError> {
        let Some(p) = &self.path else {
            return Ok(SaveOutcome::InMemory);
        };
        if !self.dirty {
            return Ok(SaveOutcome::Unchanged);
        }
        // A WALLET WITH A FILE AND NO LOCK DOES NOT GET WRITTEN. CYCLE 21,
        // PRIORITY 6.
        //
        // UNREACHABLE BY CONSTRUCTION TODAY, and written as an error so that
        // it stays that way: the three constructors that set `path` each set
        // `lock` on the next line, and `Wallet::new` sets neither. Before
        // this cycle nothing checked that pairing, so a fourth constructor
        // that set a path and no lock would have written wallet files with no
        // lock at all and no test would have noticed. The refusal is the
        // check; `p` is now only used to say which file in the message.
        let Some(lock) = &self.lock else {
            return Err(WalletError::Store(WalletStoreError::Io(format!(
                "refusing to write {}: this wallet holds no lock for it, and a wallet \
                 file is written only through the lock that guards it",
                p.display()
            ))));
        };
        self.write_through(lock)?;
        self.dirty = false;
        Ok(SaveOutcome::Written)
    }

    /// Write a backup of the key material to `path`, in the wallet's own form:
    /// a plaintext wallet's backup is plaintext; an encrypted wallet's is
    /// encrypted with the same key and salt and a fresh nonce, so the same
    /// passphrase opens it. Either way a backup is itself a wallet file, and
    /// session keys are never in it.
    /// THE DESTINATION'S OWN LOCK IS TAKEN FOR THE WRITE. CYCLE 21,
    /// PRIORITY 6.
    ///
    /// This wrote a complete wallet file to an ARBITRARY path while this
    /// process held only the lock for its OWN wallet, so a backup aimed at
    /// another wallet's path overwrote a file that a different process could
    /// be holding the lock for, and the locking protocol never saw it. The
    /// destination is a wallet file, so it is locked like one: a destination
    /// in use is refused with the same `LockContention` any other contender
    /// gets, and nothing is written.
    ///
    /// The lock is released when this returns, because a backup is not a
    /// wallet this process goes on using.
    ///
    /// A CONSEQUENCE, STATED RATHER THAN SPECIAL-CASED: exporting a backup
    /// ONTO THIS WALLET'S OWN FILE is now refused, because this process
    /// already holds that file's lock and the operating system does not
    /// exempt the holder. The alternative would be to compare the
    /// destination against `self.path` and skip the acquisition when they
    /// match -- and that comparison is precisely the instrument
    /// `WalletLock`'s documentation explains cannot be written correctly, so
    /// a degenerate backup is refused instead of a correct one being risked.
    pub fn export_backup(&self, path: &Path) -> Result<(), WalletError> {
        let lock = WalletLock::acquire(path)?;
        self.write_through(&lock)
    }

    /// Write this wallet's document to the file `lock` guards.
    ///
    /// TAKES A LOCK AND NOT A PATH, so there is no call site in this type that
    /// can write a wallet file without one.
    fn write_through(&self, lock: &WalletLock) -> Result<(), WalletError> {
        match &self.encryption {
            Encryption::Plaintext => store::save(lock, &self.document())?,
            Encryption::Encrypted(cipher) => store::save_encrypted(lock, &self.document(), cipher)?,
        }
        Ok(())
    }

    /// Import keys from a plaintext backup, merging them into this wallet.
    /// Refuses a backup from another network or chain, and an encrypted backup
    /// ([`Wallet::import_encrypted_backup`] takes its passphrase). The wallet
    /// keeps its own form: the keys are saved however this wallet is saved.
    pub fn import_backup(&mut self, path: &Path) -> Result<usize, WalletError> {
        let doc = store::load_for(path, self.network, self.chain_id)?;
        Ok(self.merge(doc))
    }

    /// Import keys from an encrypted backup opened with `passphrase`, which is
    /// consumed. The backup is authenticated in full before anything is merged:
    /// a wrong passphrase or a modified backup imports nothing. The wallet keeps
    /// its own form.
    pub fn import_encrypted_backup(
        &mut self,
        path: &Path,
        passphrase: Passphrase,
    ) -> Result<usize, WalletError> {
        let (doc, _backup_cipher) =
            store::load_encrypted_for(path, self.network, self.chain_id, &passphrase)?;
        drop(passphrase);
        Ok(self.merge(doc))
    }

    /// Merge a loaded document's keys. The document was decoded — and, if
    /// encrypted, authenticated — in full before this is called, and no step
    /// below can fail, so an import is all or nothing. Marks the wallet dirty
    /// only when its persistent keys actually changed.
    fn merge(&mut self, doc: WalletDocument) -> usize {
        self.change_keys(|keyring| {
            let mut added = 0usize;
            for key in doc.keyring.keys() {
                let count = keyring.len();
                match (key.secret(), key.pubkey) {
                    (Some(s), _) => {
                        keyring.import_secret(s.expose_secret(), &key.label);
                    }
                    (None, Some(pk)) => {
                        keyring.import_watch_only(pk, &key.label);
                    }
                    (None, None) => {
                        keyring.import_watch_only_pkh(key.pkh, &key.label);
                    }
                }
                if keyring.len() > count {
                    added += 1;
                }
            }
            added
        })
    }

    fn document(&self) -> WalletDocument {
        WalletDocument {
            network: self.network,
            chain_id: self.chain_id,
            birth_height: self.birth_height,
            // Session keys never reach a wallet file or a backup.
            keyring: self.keyring.persistent_only(),
        }
    }

    // -- configuration -----------------------------------------------------

    /// The network this wallet's addresses belong to.
    pub fn network(&self) -> AddressNetwork {
        self.network
    }
    /// The sighash chain id this wallet signs for.
    pub fn chain_id(&self) -> u32 {
        self.chain_id
    }
    /// The spend policy.
    pub fn policy(&self) -> &SpendPolicy {
        &self.policy
    }
    /// Replace the spend policy.
    pub fn set_policy(&mut self, policy: SpendPolicy) {
        self.policy = policy;
    }
    /// The height a rescan starts from.
    pub fn birth_height(&self) -> u64 {
        self.birth_height
    }
    /// Set the height a rescan starts from.
    pub fn set_birth_height(&mut self, height: u64) {
        if self.birth_height != height {
            self.dirty = true;
        }
        self.birth_height = height;
    }
    /// The keys (secrets are redacted in `Debug`).
    pub fn keyring(&self) -> &Keyring {
        &self.keyring
    }
    /// Whether signing is currently refused.
    pub fn is_locked(&self) -> bool {
        self.locked
    }
    /// Refuse signing until [`Wallet::unlock`]. An in-memory guard, **not**
    /// encryption — the file is still plaintext.
    pub fn lock(&mut self) {
        self.locked = true;
    }
    /// Allow signing again.
    pub fn unlock(&mut self) {
        self.locked = false;
    }

    // -- keys --------------------------------------------------------------

    /// Generate a key from the OS CSPRNG and return its address.
    pub fn new_address(&mut self, label: &str) -> Address {
        let pkh = self.change_keys(|k| k.generate(label));
        Address::p2pkh(self.network, pkh)
    }

    /// Import a private key; returns its address. The key becomes part of the
    /// wallet and is saved with it.
    pub fn import_private_key(
        &mut self,
        bytes: [u8; 32],
        label: &str,
    ) -> Result<Address, WalletError> {
        check_private_key(&bytes)?;
        let pkh = self.change_keys(|k| k.import_secret(bytes, label));
        Ok(Address::p2pkh(self.network, pkh))
    }

    /// Use a private key for this session only; returns its address. It signs
    /// and owns coins like an imported key while the process runs, but is never
    /// written: not by [`Wallet::save`], not at shutdown, not by
    /// [`Wallet::export_backup`]. For a secret its operator supplies at runtime,
    /// such as the faucet's key file, which then stays the only durable copy.
    pub fn import_session_private_key(
        &mut self,
        bytes: [u8; 32],
        label: &str,
    ) -> Result<Address, WalletError> {
        check_private_key(&bytes)?;
        let pkh = self.keyring.import_session_secret(bytes, label);
        Ok(Address::p2pkh(self.network, pkh))
    }

    /// Track an address without its private key.
    pub fn import_watch_only(&mut self, address: &Address) -> Result<(), WalletError> {
        if address.network() != self.network {
            return Err(WalletError::WrongNetwork {
                expected: self.network,
                got: address.network(),
            });
        }
        // Watch-only by pkh: the public key is unknown until the coin is spent, so
        // ownership detection works while signing (correctly) does not.
        self.change_keys(|k| k.import_watch_only_pkh(address.pkh(), "watch-only"));
        Ok(())
    }

    /// Track a public key without its private key (the key is known, so a plan can
    /// be built for it even though this wallet cannot sign it).
    pub fn import_watch_only_pubkey(&mut self, pubkey: [u8; 32], label: &str) -> Address {
        let pkh = self.change_keys(|k| k.import_watch_only(pubkey, label));
        Address::p2pkh(self.network, pkh)
    }

    /// Parse an address, requiring this wallet's network.
    pub fn parse_address(&self, text: &str) -> Result<Address, WalletError> {
        Ok(Address::decode_for(text, self.network)?)
    }

    /// Every wallet address, ordered by `pkh`.
    pub fn addresses(&self) -> Vec<Address> {
        self.keyring
            .pkhs()
            .into_iter()
            .map(|p| Address::p2pkh(self.network, p))
            .collect()
    }

    /// Whether an output locking to `pkh` belongs to this wallet.
    pub fn owns(&self, pkh: &[u8; 32]) -> bool {
        self.keyring.owns(pkh)
    }

    // -- state -------------------------------------------------------------

    /// The active-chain height this wallet has observed.
    pub fn tip_height(&self) -> u64 {
        self.tip_height
    }
    /// The active-chain tip this wallet has observed.
    pub fn tip_hash(&self) -> HeaderId {
        self.tip_hash
    }
    /// Confirmed wallet coins, ordered by outpoint.
    pub fn confirmed_coins(&self) -> &BTreeMap<OutPoint, Utxo> {
        &self.confirmed
    }
    /// Wallet outputs created by mempool transactions.
    pub fn pending_coins(&self) -> &BTreeMap<OutPoint, Utxo> {
        &self.pending_outputs
    }
    /// Confirmed coins consumed by mempool transactions.
    pub fn pending_spends(&self) -> &BTreeSet<OutPoint> {
        &self.pending_spends
    }
    /// Transaction history, ordered by `txid`.
    pub fn history(&self) -> &BTreeMap<Txid, WalletTxRecord> {
        &self.history
    }

    /// Whether `coin` can be spent in the next block (`tip + 1`), reusing the
    /// frozen [`COINBASE_MATURITY`].
    pub fn is_mature(&self, coin: &Utxo) -> bool {
        if !coin.is_coinbase {
            return true;
        }
        match coin.height_created.checked_add(COINBASE_MATURITY) {
            Some(matures_at) => self.tip_height.saturating_add(1) >= matures_at,
            None => false,
        }
    }

    /// The coins coin selection may use: confirmed, mature, not already consumed
    /// by a mempool transaction, and owned by a key this wallet holds.
    pub fn spendable_coins(&self) -> Vec<(OutPoint, Utxo)> {
        self.confirmed
            .iter()
            .filter(|(op, c)| !self.pending_spends.contains(*op) && self.is_mature(c))
            .map(|(op, c)| (*op, c.clone()))
            .collect()
    }

    /// The wallet's balances.
    pub fn balance(&self) -> Balance {
        let mut b = Balance::default();
        for (op, c) in &self.confirmed {
            b.confirmed = b.confirmed.saturating_add(c.amount);
            if !self.is_mature(c) {
                b.immature = b.immature.saturating_add(c.amount);
            }
            if self.pending_spends.contains(op) {
                b.pending_outgoing = b.pending_outgoing.saturating_add(c.amount);
            }
        }
        for (op, c) in &self.pending_outputs {
            if !self.pending_spends.contains(op) {
                b.pending_incoming = b.pending_incoming.saturating_add(c.amount);
            }
        }
        b.available = b
            .confirmed
            .saturating_sub(b.immature)
            .saturating_sub(b.pending_outgoing);
        b
    }

    // -- chain events ------------------------------------------------------

    /// Apply a connected block: consume wallet coins its inputs spend, add wallet
    /// coins its outputs create, and confirm the affected history entries.
    pub fn connect_block(&mut self, height: u64, hash: HeaderId, body: &BlockBody) {
        for (i, tx) in body.transactions.iter().enumerate() {
            let is_coinbase = i == 0;
            let txid = tx.txid();
            let mut spent: Vec<(OutPoint, Utxo)> = Vec::new();
            if !is_coinbase {
                for inp in &tx.inputs {
                    let op = OutPoint::new(inp.prev_txid, inp.prev_index);
                    if let Some(coin) = self.confirmed.remove(&op) {
                        spent.push((op, coin));
                    }
                }
            }
            let mut received: Vec<(OutPoint, Utxo)> = Vec::new();
            for (j, out) in tx.outputs.iter().enumerate() {
                if self.keyring.owns(&out.pkh) {
                    let op = OutPoint::new(txid, j as u32);
                    let coin = Utxo {
                        amount: out.amount,
                        output_type: out.output_type,
                        pkh: out.pkh,
                        height_created: height,
                        is_coinbase,
                    };
                    self.confirmed.insert(op, coin.clone());
                    received.push((op, coin));
                }
            }
            if !spent.is_empty() || !received.is_empty() {
                self.history.insert(
                    txid,
                    WalletTxRecord {
                        txid,
                        status: TxStatus::Confirmed {
                            height,
                            block: hash,
                        },
                        received,
                        spent,
                        is_coinbase,
                    },
                );
            }
        }
        self.tip_height = height;
        self.tip_hash = hash;
    }

    /// Reverse a disconnected block exactly: drop the coins it created, restore
    /// the coins it consumed, and return its transactions to pending (they go back
    /// to the mempool, and [`Wallet::sync_mempool`] will confirm that).
    pub fn disconnect_block(
        &mut self,
        body: &BlockBody,
        parent_height: u64,
        parent_hash: HeaderId,
    ) {
        for (i, tx) in body.transactions.iter().enumerate().rev() {
            let txid = tx.txid();
            for j in 0..tx.outputs.len() {
                self.confirmed.remove(&OutPoint::new(txid, j as u32));
            }
            if let Some(rec) = self.history.get_mut(&txid) {
                for (op, coin) in &rec.spent {
                    self.confirmed.insert(*op, coin.clone());
                }
                if i == 0 {
                    // A coinbase does not return to the mempool; it simply ceases
                    // to exist on this chain.
                    self.history.remove(&txid);
                } else {
                    rec.status = TxStatus::Pending;
                }
            }
        }
        self.tip_height = parent_height;
        self.tip_hash = parent_hash;
    }

    /// Recompute all pending state from the mempool. Derived fresh every time, so
    /// acceptance, removal, and reorganization can never leave it stale.
    pub fn sync_mempool(&mut self, mempool: &Mempool) {
        self.pending_outputs.clear();
        self.pending_spends.clear();
        self.history.retain(|_, r| r.status != TxStatus::Pending);

        let next_height = self.tip_height.saturating_add(1);
        let ids = mempool.pending_relay().txids;
        // Pass 1: wallet outputs the mempool would create.
        for txid in &ids {
            let Some(tx) = mempool.get(txid) else {
                continue;
            };
            for (j, out) in tx.outputs.iter().enumerate() {
                if self.keyring.owns(&out.pkh) {
                    self.pending_outputs.insert(
                        OutPoint::new(*txid, j as u32),
                        Utxo {
                            amount: out.amount,
                            output_type: out.output_type,
                            pkh: out.pkh,
                            height_created: next_height,
                            is_coinbase: false,
                        },
                    );
                }
            }
        }
        // Pass 2: wallet coins the mempool would consume (confirmed or pending).
        for txid in &ids {
            let Some(tx) = mempool.get(txid) else {
                continue;
            };
            let mut spent: Vec<(OutPoint, Utxo)> = Vec::new();
            for inp in &tx.inputs {
                let op = OutPoint::new(inp.prev_txid, inp.prev_index);
                if let Some(coin) = self.confirmed.get(&op) {
                    self.pending_spends.insert(op);
                    spent.push((op, coin.clone()));
                } else if let Some(coin) = self.pending_outputs.get(&op) {
                    self.pending_spends.insert(op);
                    spent.push((op, coin.clone()));
                }
            }
            let received: Vec<(OutPoint, Utxo)> = (0..tx.outputs.len())
                .filter_map(|j| {
                    let op = OutPoint::new(*txid, j as u32);
                    self.pending_outputs.get(&op).map(|c| (op, c.clone()))
                })
                .collect();
            if !spent.is_empty() || !received.is_empty() {
                self.history.insert(
                    *txid,
                    WalletTxRecord {
                        txid: *txid,
                        status: TxStatus::Pending,
                        received,
                        spent,
                        is_coinbase: false,
                    },
                );
            }
        }
    }

    /// Rebuild all confirmed state by replaying the active chain from
    /// [`Wallet::birth_height`]. Authoritative: cached state is discarded first, so
    /// a rescan can only ever agree with the chain.
    pub fn rescan(&mut self, chain: &EconomicChain) -> Result<(), WalletError> {
        self.rescan_from(chain, self.birth_height)
    }

    /// Rebuild confirmed state from `start_height` (`0` = genesis). A missing body
    /// in the scanned range is reported rather than silently skipped.
    pub fn rescan_from(
        &mut self,
        chain: &EconomicChain,
        start_height: u64,
    ) -> Result<(), WalletError> {
        let tip = chain.economic_tip();
        let hashes = chain.frozen_chain().block_hashes();
        self.confirmed.clear();
        self.pending_outputs.clear();
        self.pending_spends.clear();
        self.history.clear();
        self.tip_height = 0;
        self.tip_hash = *hashes.first().unwrap_or(&[0u8; 32]);

        let first = start_height.max(1);
        for h in first..=tip.height {
            let hash = hashes[h as usize];
            let body = chain
                .body_by_hash(&hash)
                .ok_or(WalletError::RescanUnavailable { height: h })?;
            self.connect_block(h, hash, &body);
        }
        self.tip_height = tip.height;
        self.tip_hash = tip.hash;
        Ok(())
    }

    /// Prove the wallet's confirmed state equals the wallet-owned part of the
    /// **active chain's** UTXO set. Cached state is never trusted over chain data;
    /// this is how that is checked rather than assumed.
    pub fn verify_against_chain(&self, chain: &EconomicChain) -> Result<(), WalletError> {
        let owned = self.owned_from(chain.utxo_set());
        if owned != self.confirmed {
            return Err(WalletError::StateDivergence {
                wallet_coins: self.confirmed.len(),
                chain_coins: owned.len(),
            });
        }
        Ok(())
    }

    /// The wallet-owned coins of any UTXO set.
    pub fn owned_from(&self, set: &UtxoSet) -> BTreeMap<OutPoint, Utxo> {
        set.iter()
            .filter(|(_, c)| self.keyring.owns(&c.pkh))
            .map(|(op, c)| (*op, c.clone()))
            .collect()
    }

    /// Adopt the wallet-owned coins of the chain's active UTXO set directly. Exact
    /// and always available (it needs no historical bodies), but it carries no
    /// history — use [`Wallet::rescan`] when history matters.
    pub fn sync_from_chain_state(&mut self, chain: &EconomicChain) {
        let tip = chain.economic_tip();
        self.confirmed = self.owned_from(chain.utxo_set());
        self.tip_height = tip.height;
        self.tip_hash = tip.hash;
    }

    // -- spending ----------------------------------------------------------

    /// Stage 1: build the unsigned transaction plan. Pure — it mutates nothing and
    /// never touches secret material, so it works for a watch-only wallet too.
    ///
    /// Canonical ordering: inputs sorted by outpoint; recipient outputs in request
    /// order; the change output, when present, always last.
    pub fn plan_spend(&self, request: &SpendRequest) -> Result<TransactionPlan, WalletError> {
        if request.outputs.is_empty() {
            return Err(WalletError::NoOutputs);
        }
        let mut target: u64 = 0;
        for (i, o) in request.outputs.iter().enumerate() {
            if o.amount < MIN_OUTPUT_STARDUST {
                return Err(WalletError::DustOutput {
                    index: i,
                    amount: o.amount,
                    min: MIN_OUTPUT_STARDUST,
                });
            }
            target = target
                .checked_add(o.amount)
                .ok_or(WalletError::AmountOverflow)?;
        }

        let spendable = self.spendable_coins();
        let selection = match select_coins(
            &spendable,
            target,
            request.outputs.len(),
            request.fee,
            &self.policy,
        ) {
            Ok(s) => s,
            Err(WalletError::InsufficientFunds {
                required,
                available,
            }) => {
                // Distinguish "you have nothing" from "your coins are not mature".
                let immature: u64 = self
                    .confirmed
                    .iter()
                    .filter(|(op, c)| !self.is_mature(c) && !self.pending_spends.contains(*op))
                    .map(|(_, c)| c.amount)
                    .sum();
                if immature > 0 && available.saturating_add(immature) >= required {
                    return Err(WalletError::ImmatureFunds {
                        required,
                        available,
                        immature,
                    });
                }
                return Err(WalletError::InsufficientFunds {
                    required,
                    available,
                });
            }
            Err(e) => return Err(e),
        };

        // An explicit fee must still clear the mempool's minimum relay fee.
        let n_out = request.outputs.len() + usize::from(selection.change > 0);
        let size = transaction_size(selection.inputs.len(), n_out);
        let min = self.policy.min_fee_for_size(size);
        if selection.fee < min {
            return Err(WalletError::FeeTooLow {
                fee: selection.fee,
                min,
            });
        }

        // Inputs: the revealed public key must be present before the txid is
        // computed, so a watch-only-by-pkh coin cannot be planned.
        let mut inputs = Vec::with_capacity(selection.inputs.len());
        for (op, coin) in &selection.inputs {
            let key = self
                .keyring
                .get(&coin.pkh)
                .ok_or(WalletError::UnknownKey { pkh: coin.pkh })?;
            let pubkey = key
                .pubkey
                .ok_or(WalletError::UnknownKey { pkh: coin.pkh })?;
            inputs.push(TxInput {
                prev_txid: op.txid,
                prev_index: op.index,
                pubkey,
                signature: [0u8; 64],
                sequence: SEQUENCE_FINAL,
            });
        }

        let mut outputs: Vec<TxOutput> = request
            .outputs
            .iter()
            .map(|o| TxOutput {
                amount: o.amount,
                output_type: OUTPUT_TYPE_P2PKH_ED25519,
                pkh: o.pkh,
            })
            .collect();
        let mut change_index = None;
        if selection.change > 0 {
            let change_pkh = match request.change_to {
                Some(p) => p,
                None => *self
                    .keyring
                    .pkhs()
                    .first()
                    .ok_or(WalletError::UnknownKey { pkh: [0u8; 32] })?,
            };
            change_index = Some(outputs.len());
            outputs.push(TxOutput {
                amount: selection.change,
                output_type: OUTPUT_TYPE_P2PKH_ED25519,
                pkh: change_pkh,
            });
        }

        let unsigned = Transaction {
            version: TX_VERSION,
            inputs,
            outputs,
            locktime: request.locktime,
        };
        let total_out: u64 = unsigned
            .outputs
            .iter()
            .try_fold(0u64, |a, o| a.checked_add(o.amount))
            .ok_or(WalletError::AmountOverflow)?;
        // The frozen accounting identity, re-derived rather than assumed.
        if selection.total_in
            != total_out
                .checked_add(selection.fee)
                .ok_or(WalletError::AmountOverflow)?
        {
            return Err(WalletError::AmountOverflow);
        }
        let real_size = unsigned.serialize().len();
        debug_assert_eq!(real_size, size, "the size formula must match serialization");

        Ok(TransactionPlan {
            unsigned,
            inputs: selection.inputs,
            total_in: selection.total_in,
            total_out,
            fee: selection.fee,
            change: selection.change,
            change_index,
            size: real_size,
        })
    }

    /// Stage 2: authorize the plan with wallet keys.
    ///
    /// One signature per input, over the **existing** sighash; the result is then
    /// re-checked with the **existing** verifier, so a transaction returned here
    /// has already been accepted by the code that will judge it. The wallet never
    /// implements verification itself.
    pub fn authorize(&self, plan: &TransactionPlan) -> Result<Transaction, WalletError> {
        if self.locked {
            return Err(WalletError::Locked);
        }
        let mut tx = plan.unsigned.clone();
        let cache = TxSighashCache::new(&tx);
        for (i, (op, coin)) in plan.inputs.iter().enumerate() {
            // A plan may have gone stale: only coins the wallet still holds sign.
            if self.confirmed.get(op) != Some(coin) {
                return Err(WalletError::UnknownInput { outpoint: *op });
            }
            let key = self
                .keyring
                .get(&coin.pkh)
                .ok_or(WalletError::UnknownKey { pkh: coin.pkh })?;
            let secret = key
                .secret()
                .ok_or(WalletError::WatchOnlyKey { pkh: coin.pkh })?;
            // The revealed key must be the one that owns the coin.
            if key.pubkey != Some(tx.inputs[i].pubkey) {
                return Err(WalletError::SigningFailed {
                    input_index: i,
                    source: AuthError::PubkeyHashMismatch,
                });
            }
            let msg = sighash(
                &tx,
                &cache,
                i,
                coin.amount,
                coin.output_type,
                &coin.pkh,
                self.chain_id,
            );
            tx.inputs[i].signature = secret.signing_key().sign(&msg).to_bytes();
        }
        // Self-check with the frozen verifier — never a second implementation.
        let cache = TxSighashCache::new(&tx);
        for (i, (_, coin)) in plan.inputs.iter().enumerate() {
            verify_input_authorization(
                &tx,
                &cache,
                i,
                coin.amount,
                coin.output_type,
                &coin.pkh,
                self.chain_id,
            )
            .map_err(|source| WalletError::AuthorizationFailed {
                input_index: i,
                source,
            })?;
        }
        Ok(tx)
    }

    /// Plan and authorize in one step.
    pub fn create_transaction(
        &self,
        request: &SpendRequest,
    ) -> Result<(TransactionPlan, Transaction), WalletError> {
        let plan = self.plan_spend(request)?;
        let tx = self.authorize(&plan)?;
        Ok((plan, tx))
    }

    /// Submit to the local mempool through [`Mempool::admit`] — the only admission
    /// path, never bypassed. The transaction becomes pending **only** if the
    /// mempool accepts it. Relay is a node concern and is not performed here.
    pub fn submit(
        &mut self,
        mempool: &mut Mempool,
        tx: &Transaction,
    ) -> Result<TxAdmissionResult, WalletError> {
        let result = mempool
            .admit(tx.clone())
            .map_err(WalletError::MempoolRejected)?;
        self.sync_mempool(mempool);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    include!("econ_wallet_tests.rs");
}
