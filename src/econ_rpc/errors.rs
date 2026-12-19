//! Typed JSON-RPC errors and the mapping from internal errors to **stable** wire
//! codes (Phase 116).
//!
//! Two rules govern this file:
//!
//! 1. **Codes are stable.** A client may switch on them forever; they are part of
//!    the public API in a way messages are not.
//! 2. **Nothing internal leaks.** A message is built from a fixed vocabulary plus
//!    values that are already public (heights, amounts, hashes, method names). It
//!    never embeds a `Debug` rendering of an internal error, because those can
//!    carry filesystem paths (`WalletStoreError::Io`, `ChainIntegrationError::Storage`)
//!    — and never key material, which the wallet layer already refuses to render.

use crate::econ_address::AddressError;
use crate::econ_chain::ChainIntegrationError;
use crate::econ_mempool::MempoolError;
use crate::econ_wallet::WalletError;

// ---------------------------------------------------------------------------
// Codes
// ---------------------------------------------------------------------------

/// Invalid JSON was received (JSON-RPC 2.0).
pub const PARSE_ERROR: i64 = -32700;
/// The payload is not a valid Request object (JSON-RPC 2.0).
pub const INVALID_REQUEST: i64 = -32600;
/// The method does not exist (JSON-RPC 2.0).
pub const METHOD_NOT_FOUND: i64 = -32601;
/// Invalid method parameters (JSON-RPC 2.0).
pub const INVALID_PARAMS: i64 = -32602;
/// Internal error (JSON-RPC 2.0).
pub const INTERNAL_ERROR: i64 = -32603;

/// The requested object is not known to this node.
pub const NOT_FOUND: i64 = -1;
/// The node state could not be accessed (a previous handler panicked).
pub const NODE_UNAVAILABLE: i64 = -2;
/// The address could not be decoded.
pub const INVALID_ADDRESS: i64 = -5;
/// The address belongs to a different network.
pub const WRONG_NETWORK: i64 = -6;
/// Spendable funds do not cover the amount plus the fee.
pub const INSUFFICIENT_FUNDS: i64 = -7;
/// Only immature coinbase funds would have covered the request.
pub const IMMATURE_FUNDS: i64 = -8;
/// The fee is below the minimum relay fee.
pub const FEE_TOO_LOW: i64 = -9;
/// An output is below the consensus dust floor.
pub const DUST_OUTPUT: i64 = -10;
/// The wallet is locked.
pub const WALLET_LOCKED: i64 = -13;
/// Another wallet failure (its class is named in the message).
pub const WALLET_ERROR: i64 = -14;
/// A raw transaction could not be decoded.
pub const INVALID_TRANSACTION: i64 = -25;
/// The mempool refused the transaction.
pub const MEMPOOL_REJECTED: i64 = -26;
/// A submitted block was refused by the chain.
pub const INVALID_BLOCK: i64 = -27;
/// A submitted block no longer extends the active tip.
pub const STALE_TEMPLATE: i64 = -28;
/// A block template could not be built.
pub const TEMPLATE_ERROR: i64 = -29;
/// A chain-integration failure.
pub const CHAIN_ERROR: i64 = -30;
/// A rescan needs a block body this node does not have.
pub const RESCAN_UNAVAILABLE: i64 = -32;

// ---------------------------------------------------------------------------
// The error type
// ---------------------------------------------------------------------------

/// A JSON-RPC error: a stable code and a message safe to show a client.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RpcError {
    /// The stable wire code.
    pub code: i64,
    /// A human message built only from public vocabulary and public values.
    pub message: String,
}

impl RpcError {
    /// A new error.
    pub fn new(code: i64, message: impl Into<String>) -> RpcError {
        RpcError {
            code,
            message: message.into(),
        }
    }
    /// Invalid parameters.
    pub fn invalid_params(message: impl Into<String>) -> RpcError {
        RpcError::new(INVALID_PARAMS, message)
    }
    /// Object not known to this node.
    pub fn not_found(what: &str) -> RpcError {
        RpcError::new(NOT_FOUND, format!("{what} not found"))
    }
    /// Method not found.
    pub fn method_not_found(method: &str) -> RpcError {
        RpcError::new(METHOD_NOT_FOUND, format!("unknown method '{method}'"))
    }

    /// The JSON body of this error.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "code": self.code, "message": self.message })
    }
}

impl core::fmt::Display for RpcError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}
impl std::error::Error for RpcError {}

// ---------------------------------------------------------------------------
// Mapping from internal errors
// ---------------------------------------------------------------------------

impl From<AddressError> for RpcError {
    fn from(e: AddressError) -> RpcError {
        match e {
            AddressError::WrongNetwork { expected, got } => RpcError::new(
                WRONG_NETWORK,
                format!("address is for {got}, this node is {expected}"),
            ),
            AddressError::ChecksumMismatch => {
                RpcError::new(INVALID_ADDRESS, "address checksum mismatch")
            }
            // Every remaining class names itself without exposing anything internal.
            other => RpcError::new(INVALID_ADDRESS, format!("invalid address: {other}")),
        }
    }
}

impl From<MempoolError> for RpcError {
    fn from(e: MempoolError) -> RpcError {
        RpcError::new(
            MEMPOOL_REJECTED,
            format!("rejected by mempool: {}", mempool_reason(&e)),
        )
    }
}

/// A short, stable phrase for each mempool rejection. Values quoted here (fees,
/// sizes, counts, txids) are already public.
pub fn mempool_reason(e: &MempoolError) -> String {
    match e {
        MempoolError::Duplicate => "already in mempool".into(),
        MempoolError::DoubleSpend { conflict } => {
            format!(
                "conflicts with mempool transaction {}",
                hex::encode(conflict)
            )
        }
        MempoolError::MissingInputs => "missing or unknown inputs".into(),
        MempoolError::InsufficientFee { fee, min } => {
            format!("fee {fee} below minimum {min}")
        }
        MempoolError::Oversized { size, max } => format!("size {size} exceeds {max}"),
        MempoolError::TooManyAncestors { count, max } => {
            format!("{count} ancestors exceeds {max}")
        }
        MempoolError::TooManyDescendants { count, max } => {
            format!("{count} descendants exceeds {max}")
        }
        MempoolError::InvalidAuthorization => "invalid authorization".into(),
        MempoolError::EconomicallyInvalid(_) => "economically invalid".into(),
        MempoolError::ResourceLimit(_) => "mempool resource limit".into(),
        MempoolError::Cycle => "ancestor cycle".into(),
        MempoolError::NonCanonical => "not canonically serialized".into(),
        MempoolError::IsCoinbase => "coinbase transactions are not relayed".into(),
    }
}

impl From<WalletError> for RpcError {
    fn from(e: WalletError) -> RpcError {
        match e {
            WalletError::InvalidAddress(a) => RpcError::from(a),
            WalletError::ChecksumMismatch => {
                RpcError::new(INVALID_ADDRESS, "address checksum mismatch")
            }
            WalletError::WrongNetwork { expected, got } => RpcError::new(
                WRONG_NETWORK,
                format!("address is for {got}, this node is {expected}"),
            ),
            WalletError::InsufficientFunds {
                required,
                available,
            } => RpcError::new(
                INSUFFICIENT_FUNDS,
                format!("insufficient funds: need {required}, have {available}"),
            ),
            WalletError::ImmatureFunds {
                required,
                available,
                immature,
            } => RpcError::new(
                IMMATURE_FUNDS,
                format!(
                    "insufficient mature funds: need {required}, have {available}, {immature} immature"
                ),
            ),
            WalletError::FeeTooLow { fee, min } => {
                RpcError::new(FEE_TOO_LOW, format!("fee {fee} below minimum {min}"))
            }
            WalletError::DustOutput { index, amount, min } => RpcError::new(
                DUST_OUTPUT,
                format!("output {index} amount {amount} is below the dust floor {min}"),
            ),
            WalletError::Locked => RpcError::new(WALLET_LOCKED, "wallet is locked"),
            WalletError::MempoolRejected(m) => RpcError::from(m),
            WalletError::RescanUnavailable { height } => RpcError::new(
                RESCAN_UNAVAILABLE,
                format!("block body for height {height} is not available on this node"),
            ),
            WalletError::UnknownKey { pkh } => RpcError::new(
                WALLET_ERROR,
                format!("no wallet key owns {}", hex::encode(pkh)),
            ),
            WalletError::WatchOnlyKey { pkh } => RpcError::new(
                WALLET_ERROR,
                format!("key {} is watch-only", hex::encode(pkh)),
            ),
            WalletError::UnknownInput { outpoint } => RpcError::new(
                WALLET_ERROR,
                format!(
                    "input {}:{} is not a wallet coin",
                    hex::encode(outpoint.txid),
                    outpoint.index
                ),
            ),
            WalletError::NoOutputs => RpcError::new(INVALID_PARAMS, "no outputs requested"),
            WalletError::TooManyInputs { needed, max } => RpcError::new(
                WALLET_ERROR,
                format!("{needed} inputs would be needed, the policy allows {max}"),
            ),
            WalletError::AmountOverflow => RpcError::new(INVALID_PARAMS, "amount overflow"),
            WalletError::InvalidPrivateKey => RpcError::new(WALLET_ERROR, "invalid private key"),
            WalletError::SigningFailed { input_index, .. } => {
                RpcError::new(WALLET_ERROR, format!("could not sign input {input_index}"))
            }
            WalletError::AuthorizationFailed { input_index, .. } => RpcError::new(
                WALLET_ERROR,
                format!("authorization failed for input {input_index}"),
            ),
            WalletError::StateDivergence { .. } => {
                RpcError::new(WALLET_ERROR, "wallet state disagrees with the active chain")
            }
            WalletError::StoreCorrupt => RpcError::new(WALLET_ERROR, "wallet file is corrupt"),
            WalletError::UnsupportedWalletVersion { got, expected } => RpcError::new(
                WALLET_ERROR,
                format!("wallet file version {got} is not supported (expected {expected})"),
            ),
            WalletError::LockContention => {
                RpcError::new(WALLET_ERROR, "the wallet is in use by another process")
            }
            // `Store` can carry an OS message with a path: name the class only.
            WalletError::Store(_) => RpcError::new(WALLET_ERROR, "wallet storage error"),
        }
    }
}

impl From<ChainIntegrationError> for RpcError {
    fn from(e: ChainIntegrationError) -> RpcError {
        // Chain errors can carry store paths and I/O strings; each is reduced to a
        // stable class name plus values that are already public.
        let msg: String = match &e {
            ChainIntegrationError::InvalidHeader(_) => "invalid header".into(),
            // The inner string names a store path and is deliberately dropped:
            // this is the sanitising boundary, and a chain directory is not a
            // value an RPC caller is already entitled to.
            ChainIntegrationError::WouldModifyReadOnly(_) => {
                "a read-only open would have had to change the chain on disk".into()
            }
            ChainIntegrationError::DeferredHeader => "header timestamp is too far ahead".into(),
            ChainIntegrationError::UnknownParent { parent } => {
                format!("unknown parent {}", hex::encode(parent))
            }
            ChainIntegrationError::DuplicateHeader { hash } => {
                format!("block {} is already known", hex::encode(hash))
            }
            ChainIntegrationError::UnknownHeader { hash } => {
                format!("unknown block {}", hex::encode(hash))
            }
            ChainIntegrationError::MissingBody { hash } => {
                format!("no body for block {}", hex::encode(hash))
            }
            ChainIntegrationError::MerkleMismatch { .. } => {
                "body does not match the header's merkle root".into()
            }
            ChainIntegrationError::EconomicallyInvalidBody { .. } => {
                "body is economically invalid".into()
            }
            ChainIntegrationError::IncompletePreferredBranch => {
                "the preferred branch is missing bodies".into()
            }
            ChainIntegrationError::MissingBranchBlock { height } => {
                format!("branch block at height {height} is missing")
            }
            ChainIntegrationError::ReorgFailure(_) => "reorganization failed".into(),
            ChainIntegrationError::TipLinkageCorrupt
            | ChainIntegrationError::StorageInconsistency(_)
            | ChainIntegrationError::Storage(_)
            | ChainIntegrationError::EconStorage(_)
            | ChainIntegrationError::BodyStorage(_)
            | ChainIntegrationError::ReplayMismatch(_)
            | ChainIntegrationError::ReorgCommit(_) => "chain storage error".into(),
            ChainIntegrationError::Genesis(_) => "genesis error".into(),
            ChainIntegrationError::LockContention(_) => {
                "the chain is in use by another process".into()
            }
            // NOT "in use by another process", which is the claim this variant
            // exists to stop being made. A caller on the far side of an RPC
            // cannot see the directory, so the distinction matters more here
            // than anywhere: it is the difference between "wait and retry" and
            // "something is wrong with this node's storage".
            ChainIntegrationError::ChainLockUnavailable(_) => {
                "the chain's lock could not be taken, and not because another process holds \
                 it"
                .into()
            }
        };
        let code = match e {
            ChainIntegrationError::InvalidHeader(_)
            | ChainIntegrationError::MerkleMismatch { .. }
            | ChainIntegrationError::EconomicallyInvalidBody { .. }
            | ChainIntegrationError::DuplicateHeader { .. }
            | ChainIntegrationError::UnknownParent { .. }
            | ChainIntegrationError::DeferredHeader => INVALID_BLOCK,
            _ => CHAIN_ERROR,
        };
        RpcError::new(code, msg)
    }
}
