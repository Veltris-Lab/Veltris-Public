//! Typed pool errors and the stable reject codes clients are told about
//! (Phase 118).
//!
//! Two layers, deliberately separated:
//!
//! - [`PoolError`] — the **internal** error. Rich enough to debug with, and used
//!   by every internal API. It never carries a credential, a file path, or a
//!   private key.
//! - [`RejectReason`] — the **client-visible** classification: a stable numeric
//!   code and a short fixed phrase. A client is only ever told one of these;
//!   internal `Debug` output is never written to a socket.
//!
//! The mapping between them is [`PoolError::reason`], and it is total — every
//! internal failure has a defined public classification.

use crate::block_template::TemplateError;
use crate::econ_address::AddressError;

use super::protocol::WireError;

// ---------------------------------------------------------------------------
// Client-visible reasons
// ---------------------------------------------------------------------------

/// A stable, client-visible rejection classification.
///
/// The numeric codes are part of the wire protocol and never change meaning.
/// Accounting counts rejections by this classification, so its ordering is also
/// part of the persisted accounting format ([`RejectReason::ALL`]).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum RejectReason {
    /// The frame or its payload could not be interpreted.
    Malformed,
    /// The session has not authorized a worker.
    Unauthorized,
    /// The job id is not one this session holds.
    UnknownJob,
    /// The job existed but has passed its lifetime and was evicted.
    ExpiredJob,
    /// The job's template no longer describes the current chain/mempool state.
    Stale,
    /// This `(job, nonce)` was already submitted.
    Duplicate,
    /// The nonce is outside the session's assigned search partition.
    NonceOutsidePartition,
    /// The proof-of-work digest does not meet the assigned share target.
    BelowTarget,
    /// A submission that claimed the network target failed re-verification.
    InvalidPow,
    /// A configured resource bound was reached.
    ResourceLimit,
    /// The server is shutting down.
    ShuttingDown,
    /// The server could not complete the request for an internal reason.
    InternalError,
    /// The supplied credential did not authenticate the worker.
    AuthFailed,
    /// Too many failed authentication attempts from this address.
    TooManyAuthFailures,
    /// The client speaks a protocol version this server does not.
    ProtocolMismatch,
    /// The worker name is not acceptable.
    InvalidWorkerName,
    /// The duplicate-session policy refused this session.
    DuplicateSession,
    /// The session has not subscribed, so it holds no search partition.
    NotSubscribed,
    /// No mining job could be produced from the current chain state.
    TemplateUnavailable,
    /// A network-target solution was refused by economic validation.
    BlockRejected,
}

impl RejectReason {
    /// Every reason, in wire-code order. The index in this slice is the index in
    /// the persisted per-reason accounting array, so it must never be reordered.
    pub const ALL: [RejectReason; 20] = [
        RejectReason::Malformed,
        RejectReason::Unauthorized,
        RejectReason::UnknownJob,
        RejectReason::ExpiredJob,
        RejectReason::Stale,
        RejectReason::Duplicate,
        RejectReason::NonceOutsidePartition,
        RejectReason::BelowTarget,
        RejectReason::InvalidPow,
        RejectReason::ResourceLimit,
        RejectReason::ShuttingDown,
        RejectReason::InternalError,
        RejectReason::AuthFailed,
        RejectReason::TooManyAuthFailures,
        RejectReason::ProtocolMismatch,
        RejectReason::InvalidWorkerName,
        RejectReason::DuplicateSession,
        RejectReason::NotSubscribed,
        RejectReason::TemplateUnavailable,
        RejectReason::BlockRejected,
    ];

    /// The stable wire code (`1`-based, matching the position in [`ALL`](Self::ALL)).
    pub fn code(self) -> u16 {
        (self.index() + 1) as u16
    }

    /// The index into the per-reason accounting array.
    pub fn index(self) -> usize {
        RejectReason::ALL
            .iter()
            .position(|r| *r == self)
            .expect("ALL lists every reason")
    }

    /// The reason for a wire code, or `None` if the code is unknown.
    pub fn from_code(code: u16) -> Option<RejectReason> {
        if code == 0 {
            return None;
        }
        RejectReason::ALL.get((code - 1) as usize).copied()
    }

    /// A short fixed phrase. Fixed on purpose: it can never leak internal state,
    /// a path, or a credential, because it does not depend on any of them.
    pub fn phrase(self) -> &'static str {
        match self {
            RejectReason::Malformed => "malformed request",
            RejectReason::Unauthorized => "not authorized",
            RejectReason::UnknownJob => "unknown job",
            RejectReason::ExpiredJob => "expired job",
            RejectReason::Stale => "stale job",
            RejectReason::Duplicate => "duplicate share",
            RejectReason::NonceOutsidePartition => "nonce outside assigned partition",
            RejectReason::BelowTarget => "share below target",
            RejectReason::InvalidPow => "invalid proof of work",
            RejectReason::ResourceLimit => "resource limit reached",
            RejectReason::ShuttingDown => "server shutting down",
            RejectReason::InternalError => "internal error",
            RejectReason::AuthFailed => "authentication failed",
            RejectReason::TooManyAuthFailures => "too many authentication failures",
            RejectReason::ProtocolMismatch => "unsupported protocol version",
            RejectReason::InvalidWorkerName => "invalid worker name",
            RejectReason::DuplicateSession => "duplicate session",
            RejectReason::NotSubscribed => "not subscribed",
            RejectReason::TemplateUnavailable => "no mining job available",
            RejectReason::BlockRejected => "block rejected",
        }
    }

    /// Whether a share counted under this reason was *stale* (the chain moved
    /// under the miner) rather than the miner's fault.
    pub fn is_stale(self) -> bool {
        matches!(self, RejectReason::Stale | RejectReason::ExpiredJob)
    }
}

/// The number of distinct reject reasons (the width of the accounting array).
pub const REJECT_REASON_COUNT: usize = RejectReason::ALL.len();

// ---------------------------------------------------------------------------
// Why a worker name was refused
// ---------------------------------------------------------------------------

/// Why a worker name is not acceptable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NameError {
    /// The canonical form is empty.
    Empty,
    /// The name is longer than the configured bound.
    TooLong {
        /// Its length.
        got: usize,
        /// The bound.
        max: usize,
    },
    /// The name contains a character outside `[a-z0-9._-]` (after canonicalization).
    BadCharacter,
}

// ---------------------------------------------------------------------------
// Why an accounting file could not be read
// ---------------------------------------------------------------------------

/// Why a stored accounting file is unusable. Structured, never a bare string.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CorruptReason {
    /// The file does not begin with the accounting magic.
    BadMagic,
    /// The file ended before the format did.
    Truncated {
        /// Bytes the format needed at that point.
        needed: usize,
        /// Bytes available.
        available: usize,
    },
    /// The trailing integrity digest does not match the payload.
    Integrity,
    /// A field held a value the format does not allow.
    BadField {
        /// Which field.
        field: &'static str,
    },
    /// Bytes remained after the last record.
    TrailingBytes {
        /// How many.
        count: usize,
    },
}

// ---------------------------------------------------------------------------
// The internal error
// ---------------------------------------------------------------------------

/// Why a pool operation failed. Every class the phase specification distinguishes
/// is a distinct variant, and none of them carries secret material.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PoolError {
    /// A frame failed to decode structurally.
    MalformedFrame(WireError),
    /// A frame declared a length beyond the bound (never allocated).
    FrameTooLarge {
        /// The declared length.
        got: usize,
        /// The bound.
        max: usize,
    },
    /// The client's protocol version is not supported.
    ProtocolMismatch {
        /// What the client offered.
        got: u16,
        /// What this server speaks.
        expected: u16,
    },
    /// The handshake did not complete inside its bound.
    HandshakeTimeout,
    /// The operation requires an authorized session.
    Unauthorized,
    /// The credential did not authenticate the worker.
    AuthenticationFailed,
    /// This address has failed authentication too often.
    TooManyAuthFailures {
        /// Seconds until another attempt is accepted.
        retry_after_secs: u64,
    },
    /// The worker name is not acceptable.
    InvalidWorkerName(NameError),
    /// The duplicate-session policy refused this session.
    DuplicateSession {
        /// How many sessions the worker already has.
        existing: usize,
        /// The bound.
        max: usize,
    },
    /// The session does not hold this job.
    UnknownJob {
        /// The job id submitted.
        job_id: u64,
    },
    /// The job passed its lifetime and was evicted.
    ExpiredJob {
        /// The job id submitted.
        job_id: u64,
    },
    /// The job's template no longer matches the current chain/mempool state.
    StaleJob {
        /// The job id submitted.
        job_id: u64,
    },
    /// This `(job, nonce)` was already submitted by this session.
    DuplicateShare {
        /// The job id.
        job_id: u64,
        /// The nonce.
        nonce: u64,
    },
    /// The nonce is outside the session's assigned partition.
    InvalidNonceRange {
        /// The nonce submitted.
        nonce: u64,
        /// The partition's first nonce.
        start: u64,
        /// The partition's last nonce.
        end: u64,
    },
    /// The digest does not meet the assigned share target.
    ShareBelowTarget {
        /// The job id.
        job_id: u64,
        /// The nonce.
        nonce: u64,
    },
    /// A submission that met the share target failed to re-verify against the
    /// network target during block assembly (defensive; never expected).
    InvalidPow {
        /// The job id.
        job_id: u64,
        /// The nonce.
        nonce: u64,
    },
    /// A template could not be built from the current chain state.
    TemplateAssembly(TemplateError),
    /// The current template went stale between selection and submission.
    StaleTemplate,
    /// Economic validation refused a network-target solution. The message is the
    /// chain's own classification, never an internal path.
    BlockRejected(String),
    /// The configured payout address is not usable.
    PayoutAddress(AddressError),
    /// The payout address belongs to another network.
    WrongNetwork {
        /// The network the pool serves.
        expected: &'static str,
        /// The network the value belongs to.
        got: &'static str,
    },
    /// The stored accounting file is corrupt.
    AccountingCorruption(CorruptReason),
    /// The stored accounting format is not one this build understands.
    UnsupportedStoreVersion {
        /// The version in the file.
        got: u32,
        /// The version this build writes.
        expected: u32,
    },
    /// Another process holds the accounting directory lock.
    LockContention,
    /// The server is shutting down.
    ShuttingDown,
    /// A configured bound was reached.
    ResourceLimit {
        /// Which bound.
        what: &'static str,
        /// The value required.
        got: usize,
        /// The bound.
        max: usize,
    },
    /// The session is not subscribed.
    NotSubscribed,
    /// The session referenced does not exist (already closed).
    UnknownSession {
        /// The session id.
        id: u64,
    },
    /// An I/O failure. The message never contains an internal path.
    Io(&'static str),
}

impl core::fmt::Display for PoolError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for PoolError {}

impl From<WireError> for PoolError {
    fn from(e: WireError) -> PoolError {
        match e {
            WireError::Oversized { got, max } => PoolError::FrameTooLarge { got, max },
            WireError::BadVersion { got, expected } => {
                PoolError::ProtocolMismatch { got, expected }
            }
            other => PoolError::MalformedFrame(other),
        }
    }
}

impl From<TemplateError> for PoolError {
    fn from(e: TemplateError) -> PoolError {
        PoolError::TemplateAssembly(e)
    }
}

impl From<AddressError> for PoolError {
    fn from(e: AddressError) -> PoolError {
        PoolError::PayoutAddress(e)
    }
}

impl PoolError {
    /// The client-visible classification of this failure. Total by construction:
    /// a client is never shown anything but one of these.
    pub fn reason(&self) -> RejectReason {
        match self {
            PoolError::MalformedFrame(_) => RejectReason::Malformed,
            PoolError::FrameTooLarge { .. } => RejectReason::ResourceLimit,
            PoolError::ProtocolMismatch { .. } => RejectReason::ProtocolMismatch,
            PoolError::HandshakeTimeout => RejectReason::ResourceLimit,
            PoolError::Unauthorized => RejectReason::Unauthorized,
            PoolError::AuthenticationFailed => RejectReason::AuthFailed,
            PoolError::TooManyAuthFailures { .. } => RejectReason::TooManyAuthFailures,
            PoolError::InvalidWorkerName(_) => RejectReason::InvalidWorkerName,
            PoolError::DuplicateSession { .. } => RejectReason::DuplicateSession,
            PoolError::UnknownJob { .. } => RejectReason::UnknownJob,
            PoolError::ExpiredJob { .. } => RejectReason::ExpiredJob,
            PoolError::StaleJob { .. } | PoolError::StaleTemplate => RejectReason::Stale,
            PoolError::DuplicateShare { .. } => RejectReason::Duplicate,
            PoolError::InvalidNonceRange { .. } => RejectReason::NonceOutsidePartition,
            PoolError::ShareBelowTarget { .. } => RejectReason::BelowTarget,
            PoolError::InvalidPow { .. } => RejectReason::InvalidPow,
            PoolError::TemplateAssembly(_) => RejectReason::TemplateUnavailable,
            PoolError::BlockRejected(_) => RejectReason::BlockRejected,
            PoolError::PayoutAddress(_) | PoolError::WrongNetwork { .. } => {
                RejectReason::InternalError
            }
            PoolError::AccountingCorruption(_)
            | PoolError::UnsupportedStoreVersion { .. }
            | PoolError::LockContention
            | PoolError::Io(_) => RejectReason::InternalError,
            PoolError::ShuttingDown => RejectReason::ShuttingDown,
            PoolError::ResourceLimit { .. } => RejectReason::ResourceLimit,
            PoolError::NotSubscribed => RejectReason::NotSubscribed,
            PoolError::UnknownSession { .. } => RejectReason::Unauthorized,
        }
    }

    /// The exact text a client is told. Always the fixed phrase of the
    /// classification — never a `Debug` of this error.
    pub fn client_message(&self) -> &'static str {
        self.reason().phrase()
    }
}
