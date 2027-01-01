//! `veltris-node send` — spending from a running node's wallet (Phase 127).
//!
//! The running node holds its data directory's locks, the wallet's among them,
//! so a second process cannot open the wallet to sign, and must not: keys never
//! leave the node process, and the node offers no network control surface. A
//! send is therefore a **request file** the CLI drops into the data directory
//! and the running node picks up on its next loop iteration:
//!
//! ```text
//!   CLI:   send/<id>.request            atomic, exclusive; no key, no path
//!   node:  validate → readiness → plan → sign
//!          send/<id>.signed             the exact signed bytes, fsynced FIRST
//!          wallet.submit → Mempool::admit → pending relay → P2P-1 push
//!          send/<id>.result             submitted | failed, with a class
//!   CLI:   polls <id>.result and prints it
//! ```
//!
//! **`.signed` is the claim.** Once it exists for an id, that id is never
//! planned or signed again: after a crash the node re-admits those same bytes —
//! the same txid — and nothing else. Before it exists, nothing has left the node
//! process, so starting over is safe. Journals are re-admitted **before** any new
//! request is looked at, because a restarted node's mempool is empty and would
//! otherwise offer the journaled coins to a second, different spend.
//!
//! WHAT AUTHORIZES A REQUEST, corrected 2026-12-03 (cycle 15, Codex Cycle 14
//! Priority 0A). This paragraph used to read:
//!
//! > The directory is protected by the same boundary as `wallet.vwlt`: whoever
//! > can write a request there can already read the key.
//!
//! and that was WRONG IN THE WAY THAT MATTERS. Reading `wallet.vwlt` gets an
//! account the ENCRYPTED key, which is useless without the passphrase. Reaching
//! this queue gets it a SIGNATURE from a wallet the running node has already
//! unlocked. The two are not the same boundary, and treating them as one is
//! what let an unauthorized request reach `Wallet::create_transaction`.
//!
//! A request carries no signature and there is nowhere for one to come from: the
//! only key in the system is the wallet's, the node will not hand it out, and a
//! secret in a file authenticates nothing against an account that can read the
//! file. So authorization here is what the filesystem can actually carry, and
//! it is checked AT THE CONSUMER, before anything is planned or signed:
//!
//!   * the queue directory is opened once per round and established -- through
//!     that handle -- to be a real directory, not a reparse point, owned by this
//!     account, with a protected access-control list, no foreign grants and no
//!     entries this build cannot classify. A queue that fails any of those is
//!     NOT consumed and NOT repaired: see [`queue_boundary`];
//!   * every request file is then opened RELATIVE to that handle and its owner
//!     read from the same handle that read its bytes, so a file left in the
//!     directory before it was narrowed -- or dropped by another account through
//!     a grant since removed -- is refused as `unauthorized` rather than signed.
//!     Narrowing a directory says nothing about what is already in it.
//!
//! WHAT THIS DOES NOT ESTABLISH, stated here so nothing downstream assumes it:
//! a filesystem can say "this account wrote this object". It cannot say "the
//! process that wrote it was one you would authorize". A second process running
//! as the same account is not distinguished and cannot be by these means -- see
//! the local threat model beside the review archive.
//!
//! Files are 0600 and the directory 0700 where the platform has mode bits;
//! entries that are not regular files are never followed. Everything is
//! bounded: request size, queue length, requests handled per loop iteration,
//! and what is kept afterwards.

use std::fs::{self, File};
// `OpenOptions` IS A PATHNAME OPENER and as of cycle 17 nothing in a Windows
// release build of this module opens anything by name. It is still what the
// non-Windows placement uses, and what the delete probe uses in a test build.
#[cfg(any(not(windows), test))]
use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use super::{Node, NodeError};
use crate::STARDUST_PER_VLTR;
use crate::block_body::Transaction;
use crate::econ_address::AddressError;
use crate::econ_mempool::{MempoolError, TxAdmissionResult};
use crate::econ_wallet::{FeeChoice, SpendOutput, SpendRequest, WalletError};
use crate::types::{format_vltr, parse_vltr};
use crate::utxo::OutPoint;

/// The directory, inside the data directory, that carries send requests.
///
/// A NEW NAME IN CYCLE 16, AND THE NAME IS THE CORRECTION. Through cycle 15
/// this was `send`, and a queue found in a permissive state was REPAIRED in
/// place: its access-control list was narrowed and its existing contents were
/// then renamed aside. Codex's cycle-15 review found the interval between
/// those two steps -- "the consumer can observe a protected queue while legacy
/// requests are still present" -- and four further problems with repairing a
/// directory an attacker may have had write access to:
///
///   * narrowing the directory RE-PROPAGATES INHERITANCE and erases the
///     foreign entries that were the evidence;
///   * the quarantine ignored enumeration and move failures;
///   * it could sweep up a legitimate request queued after the narrowing;
///   * handles opened before the narrowing keep the access they were granted,
///     because Windows checks access when a handle is OPENED.
///
/// None of those can be fixed by ordering the repair differently. So there is
/// no repair: the old queue is retired unread under its old name and this
/// build uses a DIFFERENT OBJECT, created already protected, verified from a
/// handle, and never narrowed. See [`ensure_send_dir`] and
/// [`refuse_if_legacy_queue_holds_entries`].
pub const SEND_DIR: &str = "send.v2";

/// The queue this build will NEVER READ: cycle 15's and earlier.
///
/// Its contents are not quarantined, not narrowed, not enumerated for use and
/// not deleted. A `.signed` journal in there may mean coins are already
/// committed, so discarding one could let a later request spend them twice --
/// which is why the node REFUSES while any entry remains rather than carrying
/// on without it. The operator is told what is there and decides.
pub const LEGACY_SEND_DIR: &str = "send";
/// The request, journal, and result schema version this build reads and writes.
pub const SEND_VERSION: u32 = 1;
/// The largest request file read.
pub const MAX_REQUEST_BYTES: u64 = 4 * 1024;
/// The largest journal file read (a transaction of 200 inputs is ~27 KB).
const MAX_JOURNAL_BYTES: u64 = 256 * 1024;

/// A bound for an [`OperationRecord`], which holds five short fields.
const MAX_OPERATION_BYTES: u64 = 4 * 1024;
/// The largest result file read.
const MAX_RESULT_BYTES: u64 = 16 * 1024;
/// Requests that may wait at once; the CLI refuses to queue beyond this.
pub const MAX_QUEUED: usize = 64;
/// Requests the node handles per loop iteration.
pub const REQUESTS_PER_ROUND: usize = 4;
/// A request older than this when the node reaches it is refused, so a long
/// outage cannot turn into a payment nobody is waiting for.
pub const REQUEST_TTL_SECS: u64 = 600;
/// How recently a peer must have answered for a send to be accepted.
pub const FRESHNESS_SECS: u64 = 300;
/// The largest explicit fee accepted (1 VLTR), against a mistyped amount.
pub const MAX_EXPLICIT_FEE_STARDUST: u64 = STARDUST_PER_VLTR;
/// Confirmations after which a journal is no longer needed.
pub const SETTLED_DEPTH: u64 = 6;
/// Results kept; the oldest go first beyond this.
pub const MAX_RESULTS_KEPT: usize = 256;
/// WHAT USED TO BE ONE OF THE TWO TERMS OF THE PROTECTION BOUND, AND NO
/// LONGER BOUNDS ANYTHING. CYCLE 22, PRIORITY 1; SUPERSEDED BY CYCLE 23,
/// PRIORITY 3.
///
/// Retirement records are now PERMANENT -- see the long comment where the
/// eviction block used to be in `prune_send_dir`, and
/// `CYCLE-23-OPERATION-IDENTITY.md` for why a bound and "never silently
/// accept a new payment under a retired id" cannot both hold.
///
/// THE CONSTANT IS KEPT ON PURPOSE, for two reasons:
///
///   * `sq763` and `sq764` still measure the OLD boundary, because the thing
///     worth asserting now is that crossing it changes nothing. A test that
///     hard-coded 86,400 would stop meaning that the moment anyone edited
///     this line.
///   * it is still the right scale for an operator's expectations -- 24 hours
///     is 144 times [`REQUEST_TTL_SECS`] -- and a later cycle restoring a
///     bound by the ID-format route in §6 of that document would want it.
///
/// NOTHING IN THE SOURCE READS IT TO DECIDE RETENTION ANY MORE. If a future
/// change makes it decide retention again, that change is re-opening a
/// documented reuse window and `sq763` will fail.
pub const TOMBSTONE_TTL_SECS: u64 = 86_400;

/// THE OTHER TERM OF THE SUPERSEDED BOUND. See [`TOMBSTONE_TTL_SECS`].
///
/// Cycle 22's argument for having two terms was that a clock jump can move
/// one and not the other. It was a good argument and it is now unnecessary:
/// with no time term and no count term, NO clock reading and no retirement
/// volume can shorten the protection, which is a stronger answer to Priority
/// 3 requirements 3 and 4 than any pair of bounds could be.
///
/// `sq785` retires more than `MAX_TOMBSTONES` operations and then replays the
/// FIRST one, which is the case this constant used to permit.
pub const MAX_TOMBSTONES: usize = 1024;

/// A tombstone is small and fixed-shape; this is the same order as
/// [`MAX_OPERATION_BYTES`] for the same reason.
const MAX_TOMBSTONE_BYTES: u64 = 4 * 1024;

/// A temporary file older than this is left over from a crash.
const STALE_TMP_SECS: u64 = 600;

// ---------------------------------------------------------------------------
// Schemas
// ---------------------------------------------------------------------------

/// What the CLI asks for. Amounts are integer Stardust; nothing names a key, a
/// passphrase, or a path.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendRequestFile {
    /// [`SEND_VERSION`].
    pub version: u32,
    /// 128 random bits, lowercase hex; also the file name.
    pub id: String,
    /// The network the CLI read from `node.toml`.
    pub network: String,
    /// The destination address.
    pub to: String,
    /// The amount, in Stardust.
    pub amount_stardust: u64,
    /// An explicit fee in Stardust, or `None` for the policy estimate.
    pub fee_stardust: Option<u64>,
    /// When the CLI wrote it (Unix seconds).
    pub created_unix: u64,
}

/// How a request ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SendStatus {
    /// Admitted to this node's mempool and eligible for relay.
    Submitted,
    /// Refused; nothing was spent.
    Failed,
    /// ============== NOT A TERMINAL ANSWER ==============
    ///
    /// CYCLE 19, PRIORITY 1, REQUIREMENT 2: "Never report 'nothing was sent'
    /// when publication is indeterminate."
    ///
    /// The transaction was built and SIGNED, and the attempt to record it
    /// durably neither committed nor provably failed -- the journal may or
    /// may not be in the queue. The node has NOT admitted it, so nothing has
    /// been relayed and nothing is known to have been spent; but
    /// `Failed`, whose documentation says "nothing was spent", would be a
    /// claim this node cannot make.
    ///
    /// WHAT READS IT. This status is the one answer that may be SUPERSEDED.
    /// [`Node::finish_from_journal`] treats `Submitted` and `Failed` as
    /// terminal and will not contradict them; it treats this one as an
    /// invitation to reconcile, and replaces it with whichever terminal
    /// answer the journal turns out to justify. That asymmetry is
    /// requirement 4 -- "recovery cannot admit an indeterminate journal in
    /// contradiction to a terminal result previously shown to the caller" --
    /// and it only works if this variant is never written where a terminal
    /// one belongs.
    ///
    /// A READER THAT DOES NOT KNOW THIS VARIANT. Any `.result` written by
    /// this build can carry it, and a cycle-18 CLI reading one would fail to
    /// parse rather than misread it: `SendStatus` is a closed enumeration
    /// with no catch-all, so an unknown string is a parse error, and
    /// [`read_send_result`] reports a `.result` it cannot parse as
    /// `SendReply::Unusable` -- never as silence and never as an answer.
    /// That is the right failure, and it is why this is added as a variant
    /// rather than smuggled into `error`.
    Indeterminate,
}

/// Why a request was refused.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendFailure {
    /// A stable class name — see [`SendErrorClass::name`].
    pub class: String,
    /// A sentence for the operator. Never key material.
    pub detail: String,
}

/// What the node answers.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendResultFile {
    /// [`SEND_VERSION`].
    pub version: u32,
    /// The request id.
    pub id: String,
    /// Submitted or failed.
    pub status: SendStatus,
    /// The transaction id, when one was created.
    pub txid: Option<String>,
    /// The destination, when the request was readable.
    pub to: Option<String>,
    /// The amount paid, in Stardust.
    pub amount_stardust: Option<u64>,
    /// The fee paid, in Stardust.
    pub fee_stardust: Option<u64>,
    /// The change returned to the wallet, in Stardust.
    pub change_stardust: Option<u64>,
    /// Why it failed.
    pub error: Option<SendFailure>,
    /// The node's economic height when it answered.
    pub height: u64,
    /// When it answered (Unix seconds).
    pub processed_unix: u64,
}

/// THE NODE'S OWN RECORD THAT IT HAS ACCEPTED AN OPERATION.
///
/// ============ CYCLE 21, PRIORITY 1 ============
///
/// WHAT THIS REPLACES AND WHY. Cycle 20 argued that one operation ID could
/// identify only one transaction, as follows: `validate_and_sign` refuses any
/// request reaching it more than [`REQUEST_TTL_SECS`] after
/// `request.created_unix`, so an ID is actionable only inside that window; an
/// answer is retained for at least `processed_unix + REQUEST_TTL_SECS`; so
/// while a replay could still execute, the answer that stops it is there.
/// "There is no third case."
///
/// THERE IS A THIRD CASE, because the two windows are measured on two clocks
/// with two different owners. `created_unix` is a field in a file the CALLER
/// writes; `processed_unix` is written by this node. A repeat that carries a
/// fresh `created_unix` is actionable again whatever the node's retention
/// window has done, so the retention window does not dominate the
/// eligibility window and the argument does not close. `sq730` measures the
/// consequence: a second transaction signed and admitted behind one
/// operation ID whose first transaction had already SETTLED -- so the two
/// cannot conflict and consensus settles both. One instruction, two payments.
///
/// THE CORRECTION IS TO STOP MEASURING ELIGIBILITY ON A CLOCK THE CALLER
/// OWNS. `accepted_unix` below is written by this node when it first accepts
/// the operation, and it is what expiry is measured against from then on. A
/// caller can still write whatever it likes in `created_unix`; it no longer
/// buys anything.
///
/// WHAT THIS DOES NOT CLAIM. This is not permanent exactly-once execution and
/// it is not represented as such. See `CYCLE-21-OPERATION-IDENTITY.md` for
/// the exact guarantee, its lifetime, and what happens after a record
/// retires.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationRecord {
    /// [`SEND_VERSION`].
    pub version: u32,
    /// The operation id this record is for.
    pub id: String,
    /// A digest over the request's BINDING TERMS -- see [`terms_digest`] for
    /// what is in it and, just as importantly, what is not.
    pub terms: String,
    /// WHEN THIS NODE ACCEPTED THE OPERATION, on this node's clock. The
    /// authoritative acceptance time; expiry and retention are both measured
    /// from it.
    pub accepted_unix: u64,
    /// The transaction this operation signed, once it has signed one.
    ///
    /// Set after the journal is durable, so a record carrying a txid is a
    /// record whose journal reached the disk at least once.
    ///
    /// `None` DOES NOT MEAN "NOT YET SIGNED". It did until Cycle 23, and
    /// saying so here was the defect: the write that sets it is a 300-byte
    /// bookkeeping update whose failure the frozen source discarded, so
    /// `None` covered "accepted and not yet signed" AND "signed, and the
    /// record of which transaction did not reach the disk". Read [`signing`]
    /// for which of the two it is.
    ///
    /// [`signing`]: OperationRecord::signing
    pub txid: Option<String>,
    /// WHAT THIS NODE HAS ESTABLISHED ABOUT SIGNING UNDER THIS ID.
    ///
    /// CYCLE 23, PRIORITY 1 requirements 1, 4 and 5. The same type the
    /// tombstone carries, meaning the same thing, so the fact survives the
    /// retirement transition unchanged (requirement 8 of Priority 2).
    ///
    /// THE THREE WRITES, IN ORDER, AND WHY THERE ARE THREE:
    ///
    ///   * AT ACCEPTANCE, before anything is planned:
    ///     [`SigningEvidence::NeverSigned`]. True at that instant by
    ///     construction -- the record is published before the request is
    ///     validated, let alone signed.
    ///   * ON THE LAST LINE BEFORE THE KEY IS USED:
    ///     [`SigningEvidence::Unknown`], and this write MUST COMMIT or the
    ///     request is refused and nothing is signed. That is the whole of
    ///     requirement 1. Nothing has been signed yet at that point, so
    ///     failing closed here costs a retry and claims nothing false.
    ///   * ONCE THE JOURNAL IS DURABLE: [`SigningEvidence::Signed`] with the
    ///     txid. This write stays best-effort -- refusing a journaled
    ///     transaction because a bookkeeping update failed would be the worse
    ///     trade, and the source has always been right about that -- but its
    ///     failure now degrades the record to `Unknown` rather than to a
    ///     claim that nothing was signed.
    ///
    /// `#[serde(default)]` IS THE MIGRATION POLICY (Priority 3 requirement
    /// 7). A record written before Cycle 23 has no such field and reads as
    /// `Unknown`, which is exactly its epistemic status: its `txid: None`
    /// cannot be told apart from a lost binding. A default of `NeverSigned`
    /// would have retro-blessed every one of them.
    #[serde(default)]
    pub signing: SigningEvidence,
}

/// A digest over the terms that MAKE an operation what it is.
///
/// CYCLE 21, PRIORITY 1 requirement 5: an ID reused with a changed
/// destination, amount or fee is a different instruction wearing the same
/// name, and it is refused rather than executed.
///
/// `created_unix` IS DELIBERATELY NOT IN HERE. A retrying caller legitimately
/// writes a new one, and binding it would turn every ordinary retry into a
/// terms conflict -- which would push callers towards fresh IDs, the one
/// habit that defeats idempotency altogether. The timestamp is excluded from
/// the identity AND ignored for expiry; those two together are what make it
/// harmless.
///
/// `version` is not in here either: it describes the file format, not the
/// payment.
pub(super) fn terms_digest(request: &SendRequestFile) -> String {
    let mut h = blake3::Hasher::new();
    // Domain-separated and length-prefixed, so no two different sets of terms
    // can be serialized into the same byte string by moving a boundary --
    // e.g. a destination ending in digits beside an amount.
    h.update(b"Veltris/send/operation-terms/1");
    let amount = request.amount_stardust.to_le_bytes();
    // `None` and `Some(0)` are different instructions: one asks the node to
    // choose a fee and the other names zero. The tag field below keeps them
    // apart even where the bytes could coincide.
    let fee = request.fee_stardust.unwrap_or(0).to_le_bytes();
    let fee_kind: &[u8] = match request.fee_stardust {
        Some(_) => b"explicit",
        None => b"default",
    };
    for field in [
        request.network.as_bytes(),
        request.to.as_bytes(),
        amount.as_slice(),
        fee.as_slice(),
        fee_kind,
    ] {
        h.update(&(field.len() as u64).to_le_bytes());
        h.update(field);
    }
    hex::encode(h.finalize().as_bytes())
}

/// ============ CYCLE 22, PRIORITY 1 ============
///
/// A DURABLE RECORD THAT AN OPERATION ID HAS ALREADY BEEN USED, kept AFTER
/// the answer and the `{id}.op` binding have both retired.
///
/// WHAT THE SUPPLIED CYCLE 21 FINDING SAYS, verbatim: "Codex confirmed that
/// `{id}.op` protects operations while retained, but the same ID may become
/// executable again once its records retire."
///
/// IT IS CORRECT, AND `sq750` MEASURED THE CONSEQUENCE on the frozen cycle-21
/// source before any of this existed: a first payment settled seven blocks
/// deep, its answer and its `{id}.op` retired by ordinary pruning, the same
/// operation ID presented again -- and the round reported `submitted: 1`. A
/// SECOND transaction, signed and admitted, behind one instruction. The first
/// had settled, so its inputs were spent, so the replan necessarily chose
/// different ones, so the two could not conflict and consensus settles both.
///
/// WHY CYCLE 21 DID NOT CLOSE IT. Cycle 21's correction was to stop measuring
/// eligibility on a clock the CALLER owns: `accepted_unix` is written by this
/// node and expiry is measured from it. That is necessary and it is kept. But
/// it bounds the life of a RECORD, and says nothing about the interval after
/// the record is gone -- and `prune_send_dir` retires the record on purpose,
/// because a record that never retires is unbounded storage.
/// `CYCLE-21-OPERATION-IDENTITY.md` said so in its own words ("this is NOT
/// permanent exactly-once execution") and listed post-retirement reuse as a
/// LIMITATION. Cycle 22's instruction is to make the protection outlive the
/// records, and this is the mechanism.
///
/// WHAT IT IS NOT. It is still not unlimited exactly-once execution, and this
/// file will not claim it is. It is exactly-once for a stated, enforced and
/// independently checkable period: see `CYCLE-22-OPERATION-IDENTITY.md` for
/// the guarantee, both terms of its bound, and what happens after it lapses.
/// WHAT THIS NODE ESTABLISHED ABOUT SIGNING WHEN IT RETIRED AN OPERATION.
///
/// CYCLE 23, PRIORITY 1 requirements 4 and 5: "ensure that a missing txid
/// does not become a categorical `Failed` result or a claim that nothing was
/// signed", and "distinguish proven non-execution from unknown execution."
///
/// THE DEFECT THIS TYPE EXISTS TO END. Cycle 22 had one field for two
/// different facts. `OperationTombstone::txid` was `None` both when the node
/// had MEASURED that nothing was ever signed and when the node simply did not
/// know, because the 300-byte write that records which transaction an
/// operation signed is best-effort and its failure was discarded.
/// `answer_retired` read that single `None` and told the caller "NO
/// TRANSACTION WAS EVER SIGNED UNDER IT, so nothing was spent" -- for a
/// transaction that `sq780` measures seven blocks deep in the chain. The
/// absence of evidence had become evidence of absence, and the reply that
/// came out of it invites a resend of a payment that already settled.
///
/// THE DEFAULT IS `Unknown`, AND THAT IS THE WHOLE OF THE MIGRATION POLICY
/// (Priority 3 requirement 7). Every tombstone written by Cycle 22 lacks this
/// field, so `#[serde(default)]` reads them as `Unknown` -- which is exactly
/// what they are: records whose `txid: None` cannot be distinguished from
/// ignorance. A default of `NeverSigned` would have silently blessed every
/// one of them with a claim the node never made.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SigningEvidence {
    /// NOTHING IS ESTABLISHED. A transaction may or may not have been signed
    /// under this operation, and this node cannot tell which. Fail closed:
    /// no terminal `Failed`, no claim of non-execution, and no second
    /// signature.
    #[default]
    Unknown,
    /// MEASURED: no transaction was ever signed under this id. Written only
    /// where the node has established it -- the retirement path for an
    /// operation that carries no txid, has no journal, no request and no
    /// answer, each by an ESTABLISHED lookup, and whose whole lifetime has
    /// elapsed.
    NeverSigned,
    /// MEASURED: a transaction was signed, and `txid` names it.
    Signed,
}

impl SigningEvidence {
    /// Is this evidence enough to say a terminal "nothing was spent"?
    ///
    /// ONLY `NeverSigned`, and the point of writing it as a method is that
    /// the question is asked in exactly one place and cannot drift apart from
    /// the type.
    pub fn proves_non_execution(self) -> bool {
        matches!(self, SigningEvidence::NeverSigned)
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperationTombstone {
    /// [`SEND_VERSION`].
    pub version: u32,
    /// The operation id this tombstone retires.
    pub id: String,
    /// The [`terms_digest`] the operation was accepted on. Requirement 4
    /// ("bind operation identity to the original request terms and signed
    /// transaction"): a repeat is refused either way, and the answer says
    /// whether the terms it carries are the ones that were executed, which is
    /// the difference between a retry and a different payment under a taken
    /// name.
    pub terms: String,
    /// The transaction the operation signed, if it signed one. THE FIELD THAT
    /// DECIDES WHAT A REPEAT IS TOLD: with a txid the node may not say
    /// "nothing was spent", because something may well have been.
    pub txid: Option<String>,
    /// WHETHER `txid: None` MEANS "NOTHING WAS SIGNED" OR "I DO NOT KNOW".
    /// CYCLE 23, PRIORITY 1 requirements 4 and 5. See [`SigningEvidence`] for
    /// what each value is written from and why the default is the ignorant
    /// one.
    ///
    /// `#[serde(default)]` AND THAT IS DELIBERATE under
    /// `deny_unknown_fields`: a Cycle 22 tombstone has no such field and must
    /// still parse, because refusing to read it would turn every pre-Cycle-23
    /// retirement into an unreadable tombstone -- and an unreadable tombstone
    /// stops all further retirements by design.
    #[serde(default)]
    pub signing: SigningEvidence,
    /// When this node accepted the operation, copied from its
    /// [`OperationRecord`].
    pub accepted_unix: u64,
    /// When this node retired the operation's binding, on this node's clock.
    /// The time term of the bound is measured from here.
    pub retired_unix: u64,
    /// WHAT WAS LAST RECORDED ABOUT THE OPERATION, for requirement 6
    /// ("distinguish expired, retired, unresolved and previously-completed
    /// operations"). One of [`RETIRED_ANSWERED`] with a status, or
    /// [`RETIRED_NEVER_EXECUTED`], or [`RETIRED_OUTCOME_UNREAD`].
    pub outcome: String,
    /// A MONOTONE SEQUENCE NUMBER DERIVED FROM THE OTHER TOMBSTONES AND FROM
    /// NO CLOCK AT ALL: one more than the largest `seq` already on disk.
    ///
    /// This field is why requirement 7 holds. The count term of the retention
    /// bound is evaluated on these numbers, so no change to the wall clock --
    /// in either direction, of any size -- can move an operation out of the
    /// protected set. A clock cannot shorten a bound it is not part of.
    pub seq: u64,
}

/// `outcome` prefix for an operation whose answer this node read before
/// retiring it. The terminal status follows the colon.
pub(super) const RETIRED_ANSWERED: &str = "answered";
/// `outcome` for an operation that was accepted and never signed anything --
/// refused, expired, or abandoned. A repeat of one of these may be told
/// `Failed`, because "nothing was spent" is TRUE of it.
pub(super) const RETIRED_NEVER_EXECUTED: &str = "never-executed";
/// `outcome` for an operation retired while its answer could not be read.
/// Treated exactly as a possible payment, because it may have been one.
pub(super) const RETIRED_OUTCOME_UNREAD: &str = "outcome-unread";

/// THE `terms` OF A RETIREMENT WHOSE BINDING WAS NOT THERE TO READ.
///
/// CYCLE 23, PRIORITY 1, required test "terminal `Submitted` result with
/// missing binding" -- which is where this came from. `sq790` measured the
/// gap: the pair-retirement path writes a tombstone from the BINDING, so an
/// operation whose answer retires with no `{id}.op` beside it left NOTHING
/// behind, and at that instant the id became admissible again for an
/// operation that had already paid. The same defect `sq750` measured for the
/// with-binding case, on the one path cycle 22's fix did not cover.
///
/// AND IT NEEDS NO FAULT TO REACH. A data directory written by Cycle 20 or
/// earlier has `{id}.result` files and no `{id}.op` files at all, because the
/// binding did not exist before Cycle 21. EVERY answer in such a directory
/// retires through that path.
///
/// WHY A SENTINEL AND NOT A DIGEST. `terms_digest` covers network,
/// destination, amount, fee AND fee-kind. A `SendResultFile` carries the
/// destination, the amount and the fee that was actually PAID -- not the fee
/// the caller asked for and not whether they asked explicitly -- so the
/// digest cannot be reconstructed from it. Computing one anyway from the
/// three fields that are there would produce a value that looks like a
/// digest, compares unequal to the real one, and silently reports every late
/// retry as "a different payment under a name that is already spent". A
/// sentinel that cannot be mistaken for a digest is the honest shape:
/// 64 hex characters is what a digest is, and this is not hex.
pub(super) const TERMS_NOT_RECORDED: &str = "terms-were-not-recorded-no-binding-existed";

/// WHAT IS AT `{id}.tomb`. Four states, for the same reason
/// [`OperationState`] has four, and fail-closed in the same direction: the
/// only one of them that permits accepting an operation as new is
/// [`TombstoneState::None`].
#[derive(Debug, PartialEq, Eq)]
pub(super) enum TombstoneState {
    /// No tombstone: this id has not been retired within the protected
    /// period.
    None,
    /// One is there.
    Present(OperationTombstone),
    /// Something is there and it could not be read or parsed.
    Unreadable(String),
    /// Whether anything is there could not be established.
    Unestablished(String),
}

/// Read operation `id`'s tombstone.
///
/// Requirement 9 ("fail closed when operation identity or previous outcome
/// cannot be established") is the two error arms: neither of them is reported
/// as absence, and the caller treats both as a bar to acceptance.
/// DETERMINISTIC EVIDENCE FOR `sq841`, counted rather than timed.
///
/// `sq841` establishes that restoring the Cycle 23 derivation restores a cost
/// that TRACKS THE NUMBER OF RECORDS -- that is, that the removed term was a
/// per-record scan and not a fixed overhead the mutation happens to add. It
/// established that by comparing two wall-clock measurements taken minutes
/// apart, and under a full parallel suite that comparison inverted: the
/// restored leg at 1,000 records measured 11,182 ms against 264 ms focused, a
/// 42x inflation, while the 10,000-record leg moved only 1.12x. The restored
/// path opens one file per record, so I/O contention punishes the short window
/// hardest, and the test then read "ten times the records cost four times
/// less".
///
/// A COUNT CANNOT DO THAT. The number of tombstone files opened to retire one
/// payment is a property of the derivation and of nothing else: no amount of
/// host load changes it. So the scan is now evidenced by counting the opens,
/// and timing is kept only where it is compared within a single measurement
/// window.
///
/// THREAD-LOCAL, NOT GLOBAL. ~2,000 library tests run in parallel and many of
/// them read tombstones; a process-wide counter would measure all of them.
/// Each libtest test owns its thread, and the retirements `sq841` measures run
/// synchronously on that thread, so a thread-local counts exactly this test's
/// work and is unaffected by anything else running.
#[cfg(test)]
pub(super) mod probe {
    use std::cell::Cell;

    thread_local! {
        static TOMBSTONE_READS: Cell<u64> = const { Cell::new(0) };
    }

    /// One tombstone file was opened on this thread.
    pub(crate) fn note_tombstone_read() {
        TOMBSTONE_READS.with(|c| c.set(c.get().saturating_add(1)));
    }

    /// Opens counted on this thread since the last [`reset`].
    pub(crate) fn tombstone_reads() -> u64 {
        TOMBSTONE_READS.with(|c| c.get())
    }

    /// Start counting from zero.
    pub(crate) fn reset_tombstone_reads() {
        TOMBSTONE_READS.with(|c| c.set(0));
    }
}

fn read_tombstone(queue: &Queue, id: &str) -> TombstoneState {
    // Counted for `sq841`, which needs the NUMBER of opens rather than how
    // long they took. Test-only: nothing is compiled into a release.
    #[cfg(test)]
    probe::note_tombstone_read();
    let leaf = leaf_for(id, "tomb");
    match queue.holds_established(&leaf) {
        Ok(true) => {}
        Ok(false) => return TombstoneState::None,
        Err(e) => return TombstoneState::Unestablished(e.to_string()),
    }
    let bytes = match queue.read(&leaf, MAX_TOMBSTONE_BYTES) {
        Ok(b) => b,
        Err(e) => return TombstoneState::Unreadable(format!("{:?}", e.reason())),
    };
    match serde_json::from_slice::<OperationTombstone>(&bytes) {
        // A tombstone naming another id retires that other operation, not
        // this one, and nothing is inferred from it either way. The same rule
        // `read_operation` and `existing_result` already apply, and the same
        // rule `sq754` showed was MISSING from one of two reads in
        // `prune_send_dir`.
        Ok(t) if t.id != id => TombstoneState::Unreadable(format!(
            "the tombstone at {id}.tomb retires operation {} instead",
            t.id
        )),
        Ok(t) => TombstoneState::Present(t),
        Err(e) => TombstoneState::Unreadable(e.to_string()),
    }
}

/// Every tombstone on disk, as `(seq, retired_unix, id)`, or why the set
/// could not be established.
///
/// ALL OR NOTHING ON PURPOSE. A single tombstone this node cannot read makes
/// the largest `seq` unknown, and a new tombstone issued with a `seq` that is
/// not actually the largest could be evicted before the operations it is
/// supposed to outlive. So an unreadable tombstone stops new retirements
/// rather than producing a numbering this node cannot vouch for.
///
/// THE COST OF THAT CHOICE, STATED: one corrupt `.tomb` file stops
/// `{id}.op` bindings from retiring, and those files then accumulate until an
/// operator removes the corrupt one. Nothing becomes unsafe and nothing is
/// deleted; a directory grows and a human has to look at it. That is the
/// cheaper of the two failures, and it is recorded as a limitation in
/// `CYCLE-22-OPERATION-IDENTITY.md` rather than discovered later.
fn all_tombstones(queue: &Queue) -> Result<Vec<(u64, u64, String)>, String> {
    let ids = queue
        .ids_of_kind("tomb")
        .map_err(|e| format!("the send directory could not be listed: {e}"))?;
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        match read_tombstone(queue, &id) {
            TombstoneState::Present(t) => out.push((t.seq, t.retired_unix, id)),
            TombstoneState::None => {}
            TombstoneState::Unreadable(why) => {
                return Err(format!("the tombstone {id}.tomb could not be read ({why})"));
            }
            TombstoneState::Unestablished(why) => {
                return Err(format!(
                    "whether {id}.tomb exists could not be established ({why})"
                ));
            }
        }
    }
    Ok(out)
}

/// The name of the durable record holding the largest tombstone sequence
/// number this node has ever RESERVED.
///
/// CYCLE 24, PRIORITY 5. NOT A REQUEST ID, DELIBERATELY: [`is_request_id`]
/// requires exactly 32 lowercase hex characters, so this name can never be
/// returned by [`Queue::ids_of_kind`] for any kind, and no consumer that
/// walks the send directory by operation id can mistake it for one. It is
/// not a staging name either, so no sweep collects it.
pub(super) const TOMB_SEQ_LEAF: &str = "tombstone-high-water.seq";

/// The durable high-water mark for [`OperationTombstone::seq`].
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TombstoneHighWater {
    pub(super) version: u32,
    pub(super) seq: u64,
}

/// The sequence number the next tombstone will carry, WITHOUT opening every
/// tombstone on disk.
///
/// ===== CYCLE 24, PRIORITY 5: WHAT WAS WRONG, MEASURED =====
///
/// [`all_tombstones`] opens and parses EVERY `.tomb` file to produce one
/// number, and Cycle 23 made tombstones permanent, so that read grows with
/// every payment the node has ever retired. ONE retirement over 1,000
/// records costs 189 ms on this host against 19 ms corrected -- about
/// 0.17 ms per record, paid again by every retirement, so N retirements
/// cost O(N^2).
///
/// AND A FIGURE THIS COMMENT GOT WRONG, CORRECTED HERE RATHER THAN QUIETLY
/// DROPPED. The first measurement recorded "36 ms at 1 record, 47,402 ms at
/// 1,259, 221,139 ms at 5,517 -- flat at about 40 ms per record". The per-
/// record figure was wrong by more than two orders of magnitude, because
/// those rounds were not retiring ONE operation: the fixture reached
/// retirement by evicting hundreds of answers, each of which is retired
/// behind a tombstone of its own, so a single round performed about 259 and
/// about 517 scans respectively. The numbers were real and the conclusion
/// was right -- that is the quadratic, visible inside one round -- but
/// "40 ms per record" was not what had been measured. `sq841` measures one
/// retirement and nothing else.
///
/// ===== WHY A NUMBER MAY BE REMEMBERED NOW, AND COULD NOT BE IN CYCLE 22 ==
///
/// The scan's stated purpose is written in [`all_tombstones`]: "a new
/// tombstone issued with a `seq` that is not actually the largest could be
/// evicted before the operations it is supposed to outlive." CYCLE 23
/// REMOVED EVICTION ENTIRELY -- see [`MAX_TOMBSTONES`], which says in terms
/// that nothing in the source reads it to decide retention any more. Nothing
/// is evicted on `seq`, so nothing is decided on `seq`. What the number still
/// owes a reader is that it is MONOTONE and never reused, and a monotone
/// counter does not have to be re-derived from the population it counts.
///
/// ===== THE THREE ANSWERS, AND WHY ONLY ONE OF THEM SCANS =====
///
///   * IN MEMORY. One process at a time may open a data directory -- the
///     data-directory lock -- so within a process the largest `seq` this node
///     has reserved IS the largest reserved anywhere. O(1), no I/O.
///   * ON DISK. [`TOMB_SEQ_LEAF`] is written BEFORE each tombstone, so it is
///     never lower than any committed tombstone's `seq`. O(1), one small
///     read, and it is what makes the FIRST retirement after a restart cheap
///     as well as the second.
///   * BY SCAN, ONCE. A directory written by a build before this cycle has no
///     pointer. That case pays the Cycle 23 read exactly once: the
///     reservation that follows writes the pointer, and no later retirement
///     in that directory scans again.
///
/// ===== AND IT FAILS CLOSED =====
///
/// A pointer that EXISTS but cannot be read or parsed is an error, NOT a
/// reason to fall back to the scan. The pointer is legitimately allowed to be
/// HIGHER than every tombstone on disk -- a reservation whose tombstone was
/// never committed burns its number on purpose -- so a scan in that state
/// would hand back a number that has already been reserved. Refusing is the
/// only answer that cannot reissue one.
///
/// ===== CYCLE 25, PRIORITY 4: TWO THINGS THE POINTER DID NOT ESTABLISH ====
///
/// THE SUPPLIED FINDING, verbatim: *"Codex confirmed that the durable
/// high-water optimization avoids the repeated full scan, but a valid
/// rolled-back pointer can fall behind the retained sequence floor."*
///
/// IT IS A STATEMENT ABOUT A POINTER THAT PARSES. Every refusal this function
/// had was for a pointer that could not be read, could not be parsed, or came
/// from another version. A pointer that is perfectly well formed and simply
/// OLD -- a send directory restored from a file-level backup, a directory
/// copied while a retirement was in flight, a volume snapshot rolled back --
/// passed every one of them, and the number it handed out had already been
/// issued to a tombstone still sitting on the disk. Two tombstones then carry
/// one `seq`, and `sq842`'s "monotone and never reused" is false.
///
/// ===== AND THE FLOOR IS ESTABLISHED WITHOUT OPENING A SINGLE TOMBSTONE,
/// IN EVERY DIRECTORY THAT HAS NEVER BURNED A RESERVATION =====
///
/// THE FIRST DESIGN HERE WAS WRONG AND THE MEASUREMENT IS WHY IT CHANGED.
/// It derived the floor from [`all_tombstones`] on every pointer load, which
/// opens and parses every `.tomb` file. `sq840` measured the first retirement
/// after a start at 22 ms, 562 ms and 2,267 ms over 0, 1,000 and 5,000
/// records -- linear in the population, and across the declared 2,000 ms
/// ceiling at 5,000. It also flattened `sq841`: with both the corrected and
/// the restored leg scanning, the mutation that is supposed to restore the
/// Cycle 23 cost made no difference at all (4,858 ms against 4,831 ms), so
/// the control for Cycle 24's own correction stopped measuring anything.
/// Raising the ceiling would have hidden a real regression in a property the
/// independent review had CONFIRMED, so the floor was made cheap instead.
///
/// ===== CYCLE 26, PRIORITY 3: THE CHEAP FLOOR WAS UNSOUND, AND WHY =====
///
/// Cycle 25 skipped the parse whenever `pointer == count`, on this argument:
///
///   * every tombstone carries a DISTINCT `seq` and the smallest issued is 1,
///     so `max_seq >= count`;
///   * the pointer is written BEFORE the tombstone that will carry the
///     number, so "in a healthy directory it is never below the largest `seq`
///     committed", giving `pointer >= max_seq`;
///   * together `pointer >= max_seq >= count`, so `pointer == count` forces
///     `max_seq == count == pointer` and nothing can hide above the pointer.
///
/// THE SECOND PREMISE IS THE ONE UNDER ATTACK, AND THE ARGUMENT ASSUMES IT.
/// `pointer >= max_seq` holds in a healthy directory. A ROLLED-BACK POINTER
/// IS, BY DEFINITION, THE STATE IN WHICH IT DOES NOT -- and that is the only
/// state this check was added to defend. The reasoning was therefore circular:
/// it used the healthy-directory invariant to prove safety against the
/// invariant being broken. The first premise survives; the conclusion does
/// not.
///
/// AND THE DEEPER REASON, WHICH IS STRONGER THAN "GAPS EXIST": A COUNT GIVES
/// THE WRONG INEQUALITY. What must be proven, to hand out `pointer + 1`, is
///
/// ```text
///     pointer >= max_seq          (every number above the pointer is unused)
/// ```
///
/// What a directory listing can establish is `max_seq >= count`, because the
/// numbers are distinct and start at 1. Substituting the observation
/// `pointer == count` gives
///
/// ```text
///     pointer == count <= max_seq,  i.e.  pointer <= max_seq
/// ```
///
/// which is the OPPOSITE direction. A count can only ever bound `max_seq`
/// from BELOW, and therefore can only ever bound the pointer from ABOVE. It
/// cannot, for any directory, supply the bound the reservation needs. So the
/// cheap test was not unsound in a corner case -- it was structurally
/// incapable of proving its claim, and reached the right answer in dense
/// directories by coincidence. Cycle 25's chain closed only because it also
/// assumed `pointer >= max_seq`, which is the conclusion.
///
/// THE COUNTEREXAMPLE IS SMALL AND `sq890` BUILDS IT ON DISK. Tombstones at
/// seq 3 and seq 4 -- a directory whose reservations 1 and 2 never committed,
/// which the paragraph below describes as deliberate. Then `count == 2` and
/// `max_seq == 4`. A pointer restored from an older backup reading `seq: 2`
/// satisfies `pointer == count`, the floor is never consulted, and the number
/// handed out is 3. Tombstone 3 already holds it. A reissued sequence number
/// is the single outcome this function exists to prevent, and the
/// optimisation produced it.
///
/// SO REQUIREMENT 2 IS MET THE EXPENSIVE WAY: the actual retained maximum is
/// established before any pointer is trusted. `retained_tombstone_count` is
/// still called, for the refusal text alone; it decides nothing. The
/// directive's other option -- "independently durable metadata proving the
/// sequence floor" -- is NOT taken, because such a record would need exactly
/// the rollback protection that is in question here, and adding a second
/// durable pointer to protect the first one is not a protection.
///
/// WHAT THAT COSTS IS MEASURED, NOT ESTIMATED. The scan is paid once per
/// process, because the in-memory cell above answers every later retirement
/// in the same process; what returns is the COLD cost. Priority 4's figures
/// in `CYCLE-26-SEQUENCE-AND-DISK.md` record it at 1,000 and 10,000 records
/// against the preserved Cycle 25 numbers, under the same conditions.
/// `sq840` still holds the cold and warm figures separately and `sq841`
/// remains the control that the cache is what makes the warm path cheap.
///
/// A STALE POINTER IS REPAIRED UPWARD, NOT FAILED CLOSED, and this is a
/// choice worth disagreeing with in the open. Requirement 4 says to fail
/// closed on "unreadable, corrupted or conflicting" sequence state, and this
/// function does, for all three. A pointer BELOW the floor is a fourth thing:
/// it is not ambiguous. The floor is a PROVEN lower bound on what has been
/// issued, so every number above it is provably unused, and there is no
/// uncertainty for a refusal to protect. Failing closed here would stop a
/// restored node from ever retiring another operation while buying no safety
/// at all. A pointer ABOVE the floor is still trusted without question, which
/// is the Cycle 24 behaviour and is right: a reservation whose tombstone never
/// committed burns its number on purpose.
///
/// AND THE ARITHMETIC IS CHECKED. `+ 1` appeared four times in this function,
/// twice on values read from a file. A pointer carrying `u64::MAX` made the
/// successor wrap to 0 in a release build -- reissuing every number the
/// directory has ever used, in order -- and panic in a test build. Requirement
/// 1 asks for checked arithmetic and safe `u64::MAX` handling; exhaustion is
/// now a refusal that says so, and `sq881` reaches it.
fn next_tombstone_seq(queue: &Queue, high: &std::cell::Cell<Option<u64>>) -> Result<u64, String> {
    // THE MUTATION RESTORES THE CYCLE 23 DERIVATION WHOLE, both the memory
    // answer and the pointer, because a timing claim about a cache cannot be
    // established by any evidence weaker than running without it. `sq840`
    // arms it.
    //
    // ===== CYCLE 27, PRIORITY 3: IT CALLS THE SCAN BY NAME, AND THAT IS NOT
    // A STYLISTIC CHOICE =====
    //
    // This line read `retained_seq_floor(queue)` until the marker index
    // existed. The moment the index did exist, that function stopped being
    // the Cycle 23 derivation and started being "the index, or the scan if
    // the index does not apply" -- so the mutation no longer restored
    // anything, and `sq841` measured 310 ms restored against 245 ms
    // corrected and FAILED, saying in its own words: "either the mutation is
    // no longer reaching `all_tombstones` -- in which case `sq840` proves
    // nothing about it".
    //
    // THAT IS THE SECOND TIME THIS EXACT CONTROL HAS BEEN FLATTENED. Cycle 25
    // did it by making both legs scan (4,858 ms against 4,831 ms); Cycle 27
    // did it by making both legs use the index. A mutation must name the
    // derivation it restores, not a function whose meaning a later cycle can
    // change underneath it.
    if mutations::tombstone_seq_cache_disabled() {
        return seq_after(
            retained_seq_floor_by_scan(queue)?,
            "the largest tombstone on disk, by opening every one",
        );
    }
    if let Some(h) = high.get() {
        return seq_after(h, "the number this process last reserved");
    }
    let leaf = std::ffi::OsString::from(TOMB_SEQ_LEAF);
    match queue.holds_established(&leaf) {
        Ok(true) => {}
        Ok(false) => {
            // NO POINTER AT ALL: a send directory written by a build older
            // than this cycle, or one that has never retired anything.
            // CYCLE 27: the number may come from the marker index or from the
            // scan, so the provenance text must be true of BOTH. It used to
            // say "the largest tombstone on disk", which asserts that every
            // tombstone was opened -- and a message that states something the
            // code did not do is the defect this cycle corrected in the
            // regression runner's own reporting.
            return seq_after(
                retained_seq_floor(queue)?,
                "the largest sequence number this directory has reserved",
            );
        }
        Err(e) => {
            return Err(format!(
                "whether {TOMB_SEQ_LEAF} exists could not be established ({e}), so the \
                 largest tombstone sequence number this node has reserved is unknown"
            ));
        }
    }
    let bytes = queue.read(&leaf, MAX_TOMBSTONE_BYTES).map_err(|e| {
        format!(
            "{TOMB_SEQ_LEAF} is present and could not be read ({:?}); it is not re-derived \
             by scanning, because a reserved number may be higher than every tombstone on \
             disk and would be handed out a second time",
            e.reason()
        )
    })?;
    let record: TombstoneHighWater = serde_json::from_slice(&bytes)
        .map_err(|e| format!("{TOMB_SEQ_LEAF} is present and could not be parsed ({e})"))?;
    if record.version != SEND_VERSION {
        return Err(format!(
            "{TOMB_SEQ_LEAF} carries version {} and this build writes version {SEND_VERSION}",
            record.version
        ));
    }
    if mutations::seq_floor_unchecked() {
        // THE CYCLE 24 LINE, RESTORED VERBATIM: a pointer that parses is
        // believed, however far behind the records on disk it is. `sq880`
        // arms this and measures the reused number.
        return seq_after(record.seq, "the pointer on disk");
    }
    // ===== REQUIREMENT 2: THE RETAINED SEQUENCE FLOOR, BEFORE THE POINTER
    // IS TRUSTED -- AND THE CHEAP TEST FIRST =====
    //
    // The reasoning for why equality is conclusive is in this function's doc
    // comment, with the measurement that forced it. In one line: a dense
    // numbering cannot hide a number above its own count.
    // ===== CYCLE 26, PRIORITY 3 requirement 1: THE EQUALITY SHORTCUT IS
    // UNSOUND AND IS GONE FROM THE DECIDING PATH =====
    //
    // What stood here trusted a pointer whenever `record.seq` equalled the
    // number of retained tombstones, on the reasoning that "a dense
    // numbering cannot hide a number above its own count". THE NUMBERING IS
    // NOT DENSE. This function's own doc comment says, of a pointer above
    // the floor, that "a reservation whose tombstone never committed burns
    // its number on purpose" -- so gaps are deliberate, and a count is not
    // a maximum.
    //
    // THE COUNTEREXAMPLE, which `sq890` builds on disk: tombstones at 3 and
    // 4, pointer rolled back to 2. count == 2 == record.seq, the floor was
    // never consulted, and the successor handed out is 3 -- which tombstone
    // 3 already holds. A reissued sequence number is the one thing this
    // function exists to prevent.
    //
    // REQUIREMENT 2 IS THEREFORE MET THE EXPENSIVE WAY: the actual retained
    // maximum is established before any pointer is trusted. That is a scan,
    // and the scan is the price of the guarantee; Priority 4's measurement
    // records what it costs rather than inferring it. No durable generation
    // mechanism is introduced, because the directive offers the retained
    // maximum as the alternative and a new durable record would itself need
    // the rollback protection that is in question here.
    //
    // `retained_tombstone_count` IS STILL CALLED, and only to report the
    // count in the refusal text and the cache note. It no longer decides
    // anything, and the mutation below is the only way back to a path where
    // it does.
    let count = retained_tombstone_count(queue)?;
    if mutations::seq_count_equality_shortcut() && record.seq == count {
        return seq_after(
            record.seq,
            "the pointer on disk, confirmed against the record count without \
             opening a tombstone",
        );
    }
    let floor = retained_seq_floor(queue)?;
    let from = record.seq.max(floor);
    seq_after(
        from,
        if floor > record.seq {
            "the records on disk, which are AHEAD of the pointer"
        } else {
            "the pointer on disk"
        },
    )
}

/// The sequence decision, reachable from a test WITHOUT a node, a peer or a
/// socket.
///
/// CYCLE 26, PRIORITY 3. The independent Cycle 25 review reached NONE of the
/// sequence or agreement assertions: every test that carries them went
/// through `ready_with`, whose `sync_once().unwrap()` needs a peer to answer
/// over a real socket, and on that host the loopback connect was refused with
/// WinSock 10013. Seven tests, one shared prerequisite, zero properties
/// exercised -- see `evidence/codex-cycle25-as-recovered/c25-recovery.log`,
/// which is 0 passed and 6 failed at the same line.
///
/// A SEQUENCE NUMBER IS A FUNCTION OF A DIRECTORY, not of a network. This
/// accessor exposes that function so the property can be asserted against a
/// directory a test builds by hand. It is `#[cfg(test)]`, so it does not
/// exist in any shipped binary, and it holds NO policy: it forwards to
/// [`next_tombstone_seq`] and nothing else, so a test using it exercises the
/// same code a retirement does.
///
/// IT DOES NOT REPLACE THE LIVE TESTS. The directive requires the live
/// fixture to be kept as separate evidence, and it is: `sq883` still runs the
/// whole retirement through a real node. What this adds is a path to the same
/// assertions that an environment cannot silently block.
#[cfg(test)]
pub(super) fn next_tombstone_seq_for_tests(
    queue: &Queue,
    high: &std::cell::Cell<Option<u64>>,
) -> Result<u64, String> {
    next_tombstone_seq(queue, high)
}

/// Retire an operation through the PRODUCTION write path, reachable from a
/// test without a node, a peer or a socket.
///
/// CYCLE 27, PRIORITY 3. The same rationale as
/// [`next_tombstone_seq_for_tests`], and the same limits: `#[cfg(test)]`, so
/// it exists in no shipped binary, and it holds NO policy -- it forwards to
/// [`tombstone_operation`] and nothing else, so a test using it exercises
/// exactly what a retirement does.
///
/// WHY `sq933` NEEDS IT. The state a LOST MARKER leaves can be imitated by
/// hand -- `sq932` does -- but imitating it proves only that the completeness
/// check rejects a fixture. What has to be shown is that the check fires on a
/// directory THIS BUILD produced, with the marker write suppressed by its own
/// mutation, which is the directive's rule: do not accept a test as passing
/// "merely because it rejects a malformed fixture rather than reaching the
/// intended check".
#[cfg(test)]
pub(super) fn tombstone_operation_for_tests(
    queue: &Queue,
    high: &std::cell::Cell<Option<u64>>,
    record: &OperationRecord,
    outcome: String,
    signing: SigningEvidence,
    now: u64,
) -> Result<Option<OperationTombstone>, String> {
    tombstone_operation(queue, high, record, outcome, signing, now)
}

/// How many tombstones this directory holds, by LISTING it and nothing more.
///
/// CYCLE 25, PRIORITY 4. This is the cheap half of the floor check: no file is
/// opened and nothing is parsed, so it costs what an idle round already costs
/// to enumerate the directory. [`retained_seq_floor`] is the expensive half
/// and runs only when this one cannot settle the question.
///
/// A LISTING THAT FAILS IS NOT AN EMPTY DIRECTORY, which is the Cycle 17
/// defect [`Queue::ids_of_kind`] carries its own note about. The error travels
/// and the retirement is refused: a count this node could not take is not a
/// floor, and the whole point of the floor is that the number above it is
/// provably unused.
fn retained_tombstone_count(queue: &Queue) -> Result<u64, String> {
    let ids = queue.ids_of_kind("tomb").map_err(|e| {
        format!(
            "the send directory could not be listed ({e}), so the number of retained \
             tombstones is unknown and no sequence number can be shown to be unused"
        )
    })?;
    Ok(ids.len() as u64)
}

/// The extension a tombstone's SEQUENCE MARKER carries.
///
/// ===== CYCLE 27, PRIORITY 3 =====
///
/// THE INDEX IS THE DIRECTORY. A marker is a zero-byte file whose NAME is
/// `<16 lowercase hex seq>-<32 hex operation id>.tseq`, so one directory
/// listing yields every sequence number this directory has reserved, keyed by
/// the operation that reserved it, WITHOUT OPENING ANYTHING.
///
/// WHY THAT IS THE SHAPE, MEASURED. `evidence/291` decomposes the cold cost at
/// 10,000 records: the single enumeration is 28 ms, and the per-record open +
/// read + JSON parse that [`retained_seq_floor_by_scan`] performs is 1,612 ms
/// -- 96.6% of the total, 161 us per record against 2.8 us for enumeration.
/// The expensive stage is opening and parsing N files to extract one number,
/// so the correction is to put the number somewhere the listing already
/// returns.
///
/// AND WHY IT IS NOT THE OPTION CYCLE 26 REJECTED. Cycle 26 declined
/// "independently durable metadata proving the sequence floor", correctly: a
/// second durable record needs exactly the rollback protection in question,
/// and a pointer protecting a pointer is not a protection. A marker is NOT
/// independent metadata. It is created by the retirement that reserves the
/// number, it lives in the same directory as the tombstone it describes, it
/// is never deleted, and any copy, restore or snapshot that moves one moves
/// the other. What it replaces is the PARSE, not the derivation: the floor is
/// still read off the retained population itself.
///
/// NOT `.seq`, DELIBERATELY: [`TOMB_SEQ_LEAF`] is `tombstone-high-water.seq`,
/// and a marker must not be mistaken for the pointer by any suffix match.
/// `.tseq` does not end in `.seq`.
///
/// INVISIBLE TO [`Queue::ids_of_kind`], also deliberately. That function
/// strips `.<kind>` and keeps the remainder only if it is a 32-hex request
/// id; a marker's remainder is 49 characters, so no existing listing can
/// mistake a marker for a request, a result, a journal or a tombstone.
pub(super) const TOMB_SEQ_MARKER_EXT: &str = "tseq";

/// The marker leaf for `seq` reserved by `id`.
///
/// FIXED WIDTH AND LOWERCASE ON PURPOSE: 16 hex digits order lexicographically
/// in the same order as the numbers they encode, so a listing is ALREADY
/// ordered by sequence. Nothing in this module depends on that yet, and it is
/// what makes the index an ORDERED one.
pub(super) fn seq_marker_leaf(seq: u64, id: &str) -> std::ffi::OsString {
    std::ffi::OsString::from(format!("{seq:016x}-{id}.{TOMB_SEQ_MARKER_EXT}"))
}

/// Every byte a lowercase hex digit, and at least one of them.
///
/// `u64::from_str_radix` accepts `ABC` and `+1`, so it cannot be the only
/// check: two different names would then decode to one number and the index
/// would no longer be a function of the directory.
fn is_lower_hex(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `(seq, id)` out of a marker leaf name, or `None` when the name is not a
/// marker this build wrote.
///
/// PURE, so the whole of the index's name handling is testable without a
/// directory, a node or a socket.
pub(super) fn parse_seq_marker(name: &str) -> Option<(u64, &str)> {
    let body = name.strip_suffix(".tseq")?;
    let (hex, id) = body.split_once('-')?;
    if hex.len() != 16 || !is_lower_hex(hex) {
        return None;
    }
    if !is_request_id(id) {
        return None;
    }
    u64::from_str_radix(hex, 16).ok().map(|seq| (seq, id))
}

/// The operation id out of a `<id>.tomb` leaf name.
pub(super) fn parse_tomb_leaf(name: &str) -> Option<&str> {
    let id = name.strip_suffix(".tomb")?;
    if !is_request_id(id) {
        return None;
    }
    Some(id)
}

/// What one directory listing was able to establish about the floor.
///
/// `Unavailable` IS NOT AN ERROR AND IS NOT A FLOOR. It means the cheap
/// derivation does not apply to this directory, and the caller must fall back
/// to the scan -- which is the derivation Cycle 26 chose and which stays
/// immune to everything the markers are trusted for.
pub(super) enum SeqIndexFloor {
    Established(u64),
    Unavailable(String),
}

/// The floor from the marker names alone: ONE listing, nothing opened except
/// the single tombstone that is checked against the largest claim.
///
/// ===== WHAT MAKES THIS A FLOOR =====
///
/// What a reservation needs is `floor >= max seq over retained tombstones`,
/// so that every number above it is provably unused. Three things give it:
///
///   1. A MARKER IS WRITTEN BEFORE THE TOMBSTONE THAT CARRIES ITS NUMBER --
///      the same order, and for the same reason, as [`TOMB_SEQ_LEAF`]. So in
///      any state a crash can leave, every tombstone's number has a marker.
///   2. COMPLETENESS IS CHECKED, FREE, FROM THE SAME LISTING. If any
///      `<id>.tomb` has no marker naming that id, the markers do not describe
///      the retained population and this returns `Unavailable`. That is the
///      case for EVERY directory written before this cycle, and for any
///      directory whose markers were restored behind its tombstones -- which
///      is the unsafe direction of a partial rollback, and it is detected
///      rather than trusted.
///   3. THE LARGEST CLAIM IS VERIFIED AGAINST ITS OWN TOMBSTONE, one open.
///      A marker whose number disagrees with the tombstone it names is
///      `Unavailable`.
///
/// A marker with NO tombstone is a BURNED RESERVATION and is normal: the
/// pointer has always been allowed to sit above every committed number, and
/// a marker inherits that. Over-estimating the floor is always safe; only
/// under-estimating reissues a number.
///
/// ===== THE ROLLBACK BOUNDARY, STATED RATHER THAN IMPLIED =====
///
/// DETECTED: tombstones present whose markers are missing (2), including every
/// pre-Cycle-27 directory. A disagreement at the maximum (3).
///
/// SAFE WITHOUT DETECTION: markers present whose tombstones are missing --
/// the floor is then an over-estimate, which cannot reissue anything.
/// A consistent rollback of markers AND tombstones together to an older state
/// yields the true maximum of what is retained, which is the correct floor
/// for that population.
///
/// NOT DETECTED, AND THIS IS THE BOUNDARY: a NON-MAXIMAL marker whose name
/// understates the `seq` in the tombstone it names. Only the maximum claim is
/// opened, so a directory hand-edited or corrupted in that specific way would
/// yield a floor below a retained number. The scan remains the only
/// derivation immune to it, it is still what runs whenever (2) or (3) fails,
/// and `CYCLE-27-SEQUENCE-INDEX.md` records this as the accepted residual.
pub(super) fn seq_floor_from_names(queue: &Queue) -> Result<SeqIndexFloor, String> {
    let names = queue.leaf_names().map_err(|e| {
        format!(
            "the send directory could not be listed ({e}), so the largest sequence number \
             it has reserved is unknown and no number can be shown to be unused"
        )
    })?;

    let mut marked: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut largest: Option<(u64, &str)> = None;
    let mut tombs: Vec<&str> = Vec::new();
    for name in &names {
        if let Some((seq, id)) = parse_seq_marker(name) {
            marked.insert(id);
            if largest.map(|(best, _)| seq > best).unwrap_or(true) {
                largest = Some((seq, id));
            }
        } else if let Some(id) = parse_tomb_leaf(name) {
            tombs.push(id);
        }
    }

    // (2) COMPLETENESS.
    if let Some(missing) = tombs.iter().find(|id| !marked.contains(**id)) {
        return Ok(SeqIndexFloor::Unavailable(format!(
            "the tombstone {missing}.tomb has no sequence marker beside it, so the markers \
             do not describe the retained population and the largest number they name is \
             not a floor"
        )));
    }

    let Some((max, holder)) = largest else {
        // No markers at all AND no unmarked tombstones: an empty directory.
        // Zero is not a tombstone numbered zero; the first number issued is 1.
        return Ok(SeqIndexFloor::Established(0));
    };

    // (3) THE LARGEST CLAIM, VERIFIED. One open, independent of the population
    // size, against the record the claim is about.
    match read_tombstone(queue, holder) {
        TombstoneState::Present(t) if t.seq == max => Ok(SeqIndexFloor::Established(max)),
        TombstoneState::Present(t) => Ok(SeqIndexFloor::Unavailable(format!(
            "the marker naming the largest reserved sequence number {max} belongs to \
             operation {holder}, whose tombstone carries {} instead",
            t.seq
        ))),
        // A burned reservation: the number was reserved and its tombstone
        // never committed. Deliberate, and the floor is an over-estimate.
        TombstoneState::None => Ok(SeqIndexFloor::Established(max)),
        TombstoneState::Unreadable(why) => Ok(SeqIndexFloor::Unavailable(format!(
            "the tombstone {holder}.tomb, which the largest marker names, could not be \
             read ({why})"
        ))),
        TombstoneState::Unestablished(why) => Err(format!(
            "whether {holder}.tomb exists could not be established ({why}), so the largest \
             reserved sequence number cannot be confirmed"
        )),
    }
}

/// The largest `seq` any tombstone ON DISK carries, BY OPENING EVERY ONE.
///
/// ZERO WHEN THERE ARE NONE, which is not a tombstone numbered zero -- the
/// first number this function's callers hand out is 1. `all_tombstones`
/// refuses as a whole if any single tombstone cannot be read, and that
/// refusal travels: a floor derived from a population this node cannot fully
/// read is not a floor, and issuing a number above an unknown bound is the
/// one thing Cycle 25's Priority 4 exists to prevent.
///
/// CYCLE 27 DID NOT DELETE THIS. It is the derivation that depends on nothing
/// but the tombstones' own contents, and it is what runs for every directory
/// the marker index does not describe. `evidence/291` measures what it costs.
pub(super) fn retained_seq_floor_by_scan(queue: &Queue) -> Result<u64, String> {
    let known = all_tombstones(queue)?;
    Ok(known.iter().map(|(s, _, _)| *s).max().unwrap_or(0))
}

/// The retained sequence floor: from the index when the index describes this
/// directory, and from the scan when it does not.
pub(super) fn retained_seq_floor(queue: &Queue) -> Result<u64, String> {
    // THE MUTATION RESTORES THE CYCLE 26 DERIVATION WHOLE. A claim that the
    // index is what makes the cold path cheap cannot be established by
    // anything weaker than running without it, and a claim that the scan is
    // still correct cannot be established without reaching it.
    if !mutations::seq_name_index_disabled() {
        match seq_floor_from_names(queue)? {
            SeqIndexFloor::Established(n) => return Ok(n),
            // THE CHEAP PATH DOES NOT APPLY. It is not an error and it is not
            // a floor; the scan answers.
            SeqIndexFloor::Unavailable(_why) => {}
        }
    }
    retained_seq_floor_by_scan(queue)
}

/// `n + 1`, or a refusal naming where `n` came from.
///
/// REQUIREMENT 1. There is no safe value to return at `u64::MAX`: 0 reissues
/// every number in the directory and `u64::MAX` itself reissues the last one.
/// Exhaustion is a real state of the world and the only honest answer is to
/// stop retiring and say why. Nothing is deleted and nothing is unprotected --
/// a retirement that does not happen leaves both of its records in place,
/// which is the same direction every other refusal in this module fails in.
fn seq_after(n: u64, source: &str) -> Result<u64, String> {
    n.checked_add(1).ok_or_else(|| {
        format!(
            "the tombstone sequence number is exhausted: {source} is u64::MAX, and there is \
             no successor to reserve. No tombstone is written on a number this node cannot \
             prove is unused, so this retirement does not proceed and both of its records \
             are left in place"
        )
    })
}

/// Retire `record` behind a durable tombstone, or say why it was not retired.
///
/// THE ORDER IS THE CORRECTION, and it is the whole of Cycle 22's requirement
/// 3. The tombstone is COMMITTED BEFORE the caller removes `{id}.op`, so at
/// every instant -- including every instant a crash can land on -- at least
/// one of the two records exists for the operation. There is no window in
/// which an id is unprotected, which is what "durable" has to mean to be
/// worth anything.
///
/// ===== CYCLE 23, PRIORITY 2: `AlreadyExists` IS NOT PROOF =====
///
/// What stood here was `Published::NotCommitted(e) if e.kind() ==
/// AlreadyExists => Ok(())`, with a doc comment that argued "a tombstone for
/// this id is a tombstone for this id". THE SUPPLIED CYCLE 22 DISPOSITION
/// SAYS, verbatim: "`tombstone_operation` treats `AlreadyExists` as success
/// without re-reading the occupant and proving it binds the operation being
/// retired."
///
/// It is right, and the cost is not cosmetic. The caller's very next act is
/// to DELETE `{id}.op`. On the path `sq781` measures, the journal has already
/// been collected and the answer is retiring, so that record is the last
/// statement on disk that this operation signed a particular transaction --
/// and it was being deleted on the strength of a file nobody opened. A
/// no-replace publication tells you a NAME is taken. It tells you nothing
/// about what is under it.
///
/// WHAT THE OCCUPANT NOW HAS TO PROVE. Its id (already checked by
/// [`read_tombstone`]), its terms and its acceptance time must match the
/// operation being retired, and its transaction must not CONTRADICT the one
/// this retirement knows about. Anything mismatched, corrupt, unreadable or
/// unestablished is refused, which leaves `{id}.op` in place and the
/// operation protected -- the safe direction, and the same one
/// [`all_tombstones`] already takes.
///
/// AND A WEAKER OCCUPANT IS UPGRADED RATHER THAN TRUSTED. An occupant that
/// names no transaction while this retirement knows one would, if accepted,
/// lose the txid the moment `{id}.op` went. It is rewritten to carry what it
/// replaces, and the rewrite must COMMIT before the caller is allowed to
/// delete anything.
/// ===== CYCLE 25, PRIORITY 3: WHAT A READBACK HAS TO ESTABLISH =====
///
/// THE FINDING, in the directive's words: "Cycle 24 corrected the publication
/// ordering, but Codex found that readback checks only for
/// `TombstoneState::Present`."
///
/// Cycle 24's readback was `matches!(read_tombstone(queue, id),
/// TombstoneState::Present(_))`. That establishes exactly one thing: a
/// readable tombstone naming this operation is at the name. It does NOT
/// establish that it is the tombstone this retirement meant to publish. A
/// tombstone carrying a different transaction, a different outcome, weaker
/// signing evidence or different payment terms satisfies it completely --
/// and the very next thing the caller does on the strength of it is DELETE
/// the operation's binding and its answer, which are the records that would
/// have let anyone notice.
///
/// EXISTENCE IS NOT REPLACEMENT. The directive puts it as a prohibition:
/// "Never accept mere existence as proof of correct replacement."
///
/// WHAT IS COMPARED, AND WHY EACH ONE. The id, because a tombstone for
/// another operation retires nothing here -- `read_tombstone` already refuses
/// that, and it is asserted again rather than assumed, because this function
/// is the one that would have to notice if that ever stopped being true. The
/// txid, because it is the identity of the money. The terms, because they are
/// what the caller asked for. The signing evidence, because it is what
/// forbids a terminal "nothing was spent". The outcome, because it is what
/// the caller was told. The accepted time, because it anchors the replay
/// window.
///
/// `seq` IS DELIBERATELY NOT COMPARED. Reconciliation keeps the OCCUPANT's
/// number on purpose -- renumbering would move the operation inside the count
/// term of the retention bound for a reason unrelated to retirement order --
/// so the intended record's `seq` is known not to be authoritative. Comparing
/// it would fail every reconciled retirement for the one field designed to
/// differ. `retired_unix` is excluded for the same kind of reason: the merge
/// takes the EARLIER of the two.
fn tombstone_readback_disagrees(
    actual: &OperationTombstone,
    intended: &OperationTombstone,
) -> Option<String> {
    if actual.id != intended.id {
        return Some(format!(
            "the tombstone at {}.tomb names operation {} instead",
            intended.id, actual.id
        ));
    }
    if actual.txid != intended.txid {
        return Some(format!(
            "the tombstone at {}.tomb names transaction {:?} where this retirement \
             published {:?}",
            intended.id, actual.txid, intended.txid
        ));
    }
    if actual.terms != intended.terms {
        return Some(format!(
            "the tombstone at {}.tomb carries different payment terms from the ones \
             this retirement published",
            intended.id
        ));
    }
    if actual.signing != intended.signing {
        return Some(format!(
            "the tombstone at {}.tomb carries signing evidence {:?} where this \
             retirement published {:?}, and that field is what forbids a terminal \
             claim that nothing was signed",
            intended.id, actual.signing, intended.signing
        ));
    }
    if actual.outcome != intended.outcome {
        return Some(format!(
            "the tombstone at {}.tomb records the outcome {:?} where this retirement \
             published {:?}, so the caller's own answer and this node's record of it \
             disagree",
            intended.id, actual.outcome, intended.outcome
        ));
    }
    if actual.accepted_unix != intended.accepted_unix {
        return Some(format!(
            "the tombstone at {}.tomb was accepted at {} where this retirement \
             published {}, which moves the operation's replay window",
            intended.id, actual.accepted_unix, intended.accepted_unix
        ));
    }
    None
}

/// Read `{id}.tomb` back and establish that it is the record `intended`.
///
/// REQUIREMENT 5: substituted, corrupted, unreadable and conflicting
/// tombstones are all UNRESOLVED, and none of them is success. The three
/// non-`Present` states each get their own message because they are three
/// different facts about the world, and an operator reconciling this needs to
/// know which one they have.
fn tombstone_readback_establishes(
    queue: &Queue,
    id: &str,
    intended: Option<&OperationTombstone>,
) -> Result<(), String> {
    // THE SUBSTITUTION SEAM, AND IT FIRES ON BOTH SIDES OF THE MUTATION.
    // `sq870` arms a replacement here and then runs the round twice: once
    // with the comparison below and once with `TombstonePresenceOnly`
    // restoring the frozen presence check. The substitution is identical in
    // both runs, so the only thing that differs between the two outcomes is
    // the check itself -- which is what makes the control a measurement.
    #[cfg(test)]
    let _substituted = tomb_faults::maybe_substitute(id);
    match read_tombstone(queue, id) {
        TombstoneState::Present(actual) => {
            let Some(intended) = intended else {
                // No validated expectation: the presence check is all there
                // is, which is the frozen behaviour a mutation restores.
                return Ok(());
            };
            if mutations::tombstone_presence_only() {
                // THE FROZEN READBACK, restored verbatim: a tombstone is
                // there, so the retirement proceeds. `sq870` arms this.
                return Ok(());
            }
            match tombstone_readback_disagrees(&actual, intended) {
                None => Ok(()),
                Some(why) => Err(why),
            }
        }
        TombstoneState::None => Err(format!(
            "the tombstone for {id} was published and then read back as ABSENT, so the \
             replacement this retirement depends on is not established"
        )),
        TombstoneState::Unreadable(why) => Err(format!(
            "the tombstone for {id} was published and could not be read back ({why}), so \
             it cannot be shown to be the record this retirement published"
        )),
        TombstoneState::Unestablished(why) => Err(format!(
            "whether a tombstone for {id} is at its name could not be established ({why})"
        )),
    }
}

fn tombstone_operation(
    queue: &Queue,
    high: &std::cell::Cell<Option<u64>>,
    record: &OperationRecord,
    outcome: String,
    signing: SigningEvidence,
    now: u64,
    // ===== CYCLE 25, PRIORITY 3 =====
    //
    // IT NOW RETURNS WHAT SHOULD BE AT THE NAME, so the caller can read the
    // name back and compare. Cycle 24's caller asked only whether SOMETHING
    // was there -- `matches!(read_tombstone(..), TombstoneState::Present(_))`
    // -- which is an existence check wearing the clothes of a verification,
    // and the independent review said so: "readback checks only for
    // `TombstoneState::Present`".
    //
    // `Ok(None)` IS NOT "NOTHING IS THERE". It means NO VALIDATED
    // EXPECTATION EXISTS to compare against -- the paths a mutation takes,
    // where the occupant is deliberately never opened. The caller then falls
    // back to the presence check, which is exactly the frozen behaviour those
    // mutations exist to restore. Returning the intended record there instead
    // would have made the new readback catch `sq781`'s armed defect, and a
    // mutation control that can no longer reproduce its defect is a control
    // that has been quietly deleted.
) -> Result<Option<OperationTombstone>, String> {
    // ===== CYCLE 24, PRIORITY 5: THE SCAN IS NO LONGER PAID PER
    // RETIREMENT =====
    //
    // IS THE OPERATION ALREADY RETIRED? ASK BEFORE RESERVING A NUMBER.
    // Retirement is reached more than once for one operation in an ordinary
    // round -- the prune path retires the answer, and the binding sweep comes
    // back for the same id with the answer already gone -- and the second
    // call has always ended in [`reconcile_existing_tombstone`], which KEEPS
    // THE OCCUPANT'S `seq` and discards the one it was handed. Reserving a
    // number for it burned one per retirement: `sq842` measured the pointer
    // at 42 for a tombstone numbered 41. The number was inert, the durable
    // write it cost was not.
    //
    // THIS IS A LOOKUP, NOT A READ. The occupant's contents are still opened
    // by `reconcile_existing_tombstone` and by nothing before it, so the
    // mutation that removes that validation -- which `sq781` arms -- reaches
    // exactly the same branch it did before.
    match queue.holds_established(&leaf_for(&record.id, "tomb")) {
        Ok(false) => {}
        Ok(true) => {
            if mutations::tombstone_validation_removed() {
                // THE FROZEN LINE, restored verbatim: the name is taken, so
                // the retirement proceeds and the binding is deleted without
                // the occupant ever being opened. `sq781` arms this.
                //
                // `None`: no validated expectation. See the note on the
                // return type.
                return Ok(None);
            }
            // `seq` IS NOT A NUMBER THIS CALL OWNS. Reconciliation keeps the
            // occupant's, and nothing downstream of here reads the field on
            // the intended record; a reserved number would be spent and
            // thrown away. The zero is never written anywhere.
            let intended = OperationTombstone {
                version: SEND_VERSION,
                id: record.id.clone(),
                terms: record.terms.clone(),
                txid: record.txid.clone(),
                accepted_unix: record.accepted_unix,
                retired_unix: now,
                outcome,
                signing,
                seq: 0,
            };
            return reconcile_existing_tombstone(queue, &intended);
        }
        Err(e) => {
            return Err(format!(
                "whether {}.tomb exists could not be established ({e}), and a retirement \
                 is not begun against a name whose occupancy is unknown",
                record.id
            ));
        }
    }

    // The number comes from
    // [`next_tombstone_seq`], which carries the whole account of what the
    // Cycle 23 derivation cost and why a remembered number is now sound.
    let seq = next_tombstone_seq(queue, high)?;

    // RESERVED ON DISK BEFORE IT IS USED, AND THAT ORDER IS THE WHOLE
    // GUARANTEE. The pointer is written first, so it is never LOWER than any
    // committed tombstone's `seq` -- which is exactly the property that lets
    // the next process trust it instead of scanning. The cost of putting it
    // first is that a reservation whose tombstone never commits burns its
    // number: the sequence gains a gap. A gap is harmless -- nothing reads
    // `seq` to decide retention since Cycle 23 -- and it is the direction to
    // fail in, because the other order would let a crash hand the same
    // number out twice.
    //
    // THE CACHE IS CLEARED ACROSS THE WRITE, not after it. `Indeterminate`
    // means the pointer may or may not carry `seq`; leaving the cache empty
    // sends the next retirement back to the pointer, which answers that
    // question by being read.
    let reserved = serde_json::to_vec(&TombstoneHighWater {
        version: SEND_VERSION,
        seq,
    })
    .map_err(|e| format!("the tombstone high-water record could not be serialized: {e}"))?;
    high.set(None);
    match queue.write_replacing_reporting(&std::ffi::OsString::from(TOMB_SEQ_LEAF), &reserved) {
        Published::Committed => high.set(Some(seq)),
        Published::NotCommitted(e) => {
            return Err(format!(
                "the tombstone sequence number {seq} for {} was MEASURED not to have been \
                 reserved ({e}), and no tombstone is written on a number this node cannot \
                 prove it holds",
                record.id
            ));
        }
        Published::Indeterminate(e) => {
            return Err(format!(
                "whether the tombstone sequence number {seq} for {} was reserved neither \
                 committed nor provably failed ({e})",
                record.id
            ));
        }
    }

    // ===== CYCLE 27, PRIORITY 3: THE SEQUENCE MARKER =====
    //
    // WRITTEN AFTER THE POINTER AND BEFORE THE TOMBSTONE, and that order is
    // what makes the index a floor rather than a hint: every tombstone that
    // commits below has its number already named on disk, so a listing can
    // never understate the maximum. It is the same discipline, for the same
    // reason, as the pointer write above.
    //
    // A FAILURE HERE DOES NOT REFUSE THE RETIREMENT, deliberately. The marker
    // is NOT a safety record -- the pointer is, and it is committed above. A
    // marker that does not reach its name leaves a tombstone the index does
    // not describe, which `seq_floor_from_names` detects for free and answers
    // by falling back to the scan. So the cost of a lost marker is SLOWNESS,
    // and refusing here would convert a performance fault into a payment that
    // cannot be retired at all -- which is the worse failure, and the wrong
    // direction for this module.
    //
    // WHAT IS NOT CLAIMED: nothing reports the loss. The round has no channel
    // for it at this point and inventing one is a larger change than this
    // correction; `CYCLE-27-SEQUENCE-INDEX.md` records it as a limitation,
    // and the directory stays correct and merely slow until an operator or a
    // later cycle repairs it.
    //
    // ALREADY EXISTS IS SUCCESS: the name carries both the number and the id,
    // so this reservation is the only writer of this exact name.
    if !mutations::seq_marker_write_skipped() {
        let _ = queue.publish_reporting(&seq_marker_leaf(seq, &record.id), &[]);
    }
    let tomb = OperationTombstone {
        version: SEND_VERSION,
        id: record.id.clone(),
        terms: record.terms.clone(),
        txid: record.txid.clone(),
        accepted_unix: record.accepted_unix,
        retired_unix: now,
        outcome,
        signing,
        seq,
    };
    let bytes = serde_json::to_vec(&tomb).map_err(|e| {
        format!(
            "the tombstone for {} could not be serialized: {e}",
            record.id
        )
    })?;
    match queue.publish_reporting(&leaf_for(&record.id, "tomb"), &bytes) {
        // THE CACHE IS NOT TOUCHED HERE. The reservation above already owns
        // it, and a number is spent whether or not the tombstone that was
        // going to carry it reached its name.
        // WHAT WAS WRITTEN IS WHAT SHOULD BE AT THE NAME.
        Published::Committed => Ok(Some(tomb)),
        Published::NotCommitted(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            if mutations::tombstone_validation_removed() {
                // THE FROZEN LINE, restored verbatim: the name is taken, so
                // the retirement proceeds and the binding is deleted without
                // the occupant ever being opened. `sq781` arms this.
                return Ok(None);
            }
            reconcile_existing_tombstone(queue, &tomb)
        }
        Published::NotCommitted(e) => Err(format!(
            "the tombstone for {} was MEASURED not to have been written ({e})",
            record.id
        )),
        Published::Indeterminate(e) => Err(format!(
            "whether the tombstone for {} was written neither committed nor provably \
             failed ({e})",
            record.id
        )),
    }
}

/// A tombstone already occupies `{id}.tomb`. Decide whether it may stand for
/// `intended`, and make it do so if it is merely weaker.
///
/// CYCLE 23, PRIORITY 2 requirements 1, 2 and 3. `Ok(())` here is a statement
/// that the operation is durably retired behind a record which carries
/// everything `intended` would have carried; the caller may delete `{id}.op`
/// on it and on nothing less.
///
/// THE MERGE IS MONOTONE TOWARD SAFETY, and that is the only property worth
/// having here:
///
///   * CONTRADICTING TXIDS ARE REFUSED OUTRIGHT. Two different transactions
///     under one operation id is a state this node cannot explain, and
///     requirement 7 of Priority 1 says to fail closed on exactly that.
///   * A TXID KNOWN TO EITHER SIDE SURVIVES. Requirement 3: a replacement
///     must preserve the identity it replaces.
///   * DISAGREEING EVIDENCE COLLAPSES TO [`SigningEvidence::Unknown`]. If one
///     record says nothing was ever signed and the other does not know, the
///     node does not know -- and `Unknown` is the value that forbids a
///     terminal "nothing was spent".
///   * AN ANSWERED OUTCOME IS NOT LOST to a "never-executed" one. That the
///     caller was once given a terminal reply is a positive fact; the absence
///     of one is not.
fn reconcile_existing_tombstone(
    queue: &Queue,
    intended: &OperationTombstone,
) -> Result<Option<OperationTombstone>, String> {
    let id = &intended.id;
    // `read_tombstone` has already refused an occupant whose own `id` field
    // names a different operation, so reaching `Present` means the file at
    // this name claims to retire THIS operation.
    let occupant = match read_tombstone(queue, id) {
        TombstoneState::Present(t) => t,
        // The publication said the name was taken and the reader says it is
        // empty. Two measurements of one name that disagree: refuse.
        TombstoneState::None => {
            return Err(format!(
                "the tombstone for {id} reported AlreadyExists and then read as absent, \
                 so what is at that name is not established"
            ));
        }
        TombstoneState::Unreadable(why) => {
            return Err(format!(
                "a tombstone already occupies {id}.tomb and could not be read ({why}), \
                 so it cannot be shown to retire this operation"
            ));
        }
        TombstoneState::Unestablished(why) => {
            return Err(format!(
                "whether a tombstone occupies {id}.tomb could not be established ({why})"
            ));
        }
    };
    if occupant.terms != intended.terms {
        return Err(format!(
            "the tombstone already at {id}.tomb was accepted on DIFFERENT terms \
             ({} rather than {}), so it does not retire this operation and the \
             binding stays",
            occupant.terms, intended.terms
        ));
    }
    if occupant.accepted_unix != intended.accepted_unix {
        return Err(format!(
            "the tombstone already at {id}.tomb records acceptance at {} and this \
             operation was accepted at {}, so the two are not the same operation",
            occupant.accepted_unix, intended.accepted_unix
        ));
    }
    let txid = match (occupant.txid.as_deref(), intended.txid.as_deref()) {
        (Some(a), Some(b)) if a != b => {
            return Err(format!(
                "the tombstone already at {id}.tomb names transaction {a} and this \
                 retirement names {b}. One operation id cannot identify two \
                 transactions; nothing is deleted and this needs an operator"
            ));
        }
        (Some(a), _) => Some(a.to_string()),
        (None, Some(b)) => Some(b.to_string()),
        (None, None) => None,
    };
    let signing = if txid.is_some() {
        SigningEvidence::Signed
    } else if occupant.signing == intended.signing {
        occupant.signing
    } else {
        SigningEvidence::Unknown
    };
    let outcome = if occupant.outcome.starts_with(RETIRED_ANSWERED)
        || !intended.outcome.starts_with(RETIRED_ANSWERED)
    {
        occupant.outcome.clone()
    } else {
        intended.outcome.clone()
    };
    // NOTHING TO DO: the occupant already carries everything the intended
    // record would have. This is the ordinary concurrent-or-repeated-pass
    // case the frozen code was written for, and it is still success.
    if occupant.txid.as_deref() == txid.as_deref()
        && occupant.signing == signing
        && occupant.outcome == outcome
    {
        return Ok(Some(occupant));
    }
    // THE OCCUPANT IS WEAKER AND IS MADE TO CARRY WHAT IT REPLACES. Its own
    // `seq` is KEPT rather than renumbered: that number already ranks this
    // operation among the retirements, and reissuing it would move the
    // operation inside the count term of the retention bound for a reason
    // that has nothing to do with retirement order.
    let merged = OperationTombstone {
        version: SEND_VERSION,
        id: id.clone(),
        terms: intended.terms.clone(),
        txid,
        accepted_unix: intended.accepted_unix,
        retired_unix: occupant.retired_unix.min(intended.retired_unix),
        outcome,
        signing,
        seq: occupant.seq,
    };
    let bytes = serde_json::to_vec(&merged)
        .map_err(|e| format!("the merged tombstone for {id} could not be serialized: {e}"))?;
    match queue.write_replacing_reporting(&leaf_for(id, "tomb"), &bytes) {
        Published::Committed => Ok(Some(merged)),
        Published::NotCommitted(e) => Err(format!(
            "the tombstone at {id}.tomb had to be rewritten to carry what the binding \
             holds, and that rewrite was MEASURED not to have happened ({e})"
        )),
        Published::Indeterminate(e) => Err(format!(
            "the tombstone at {id}.tomb had to be rewritten and whether the rewrite \
             happened is not established ({e})"
        )),
    }
}

/// The strongest statement this node can make about one operation when BOTH
/// a tombstone and a binding exist for it.
///
/// CYCLE 23, PRIORITY 2 requirements 4 and 8. The coexistence is a real state
/// -- the tombstone commits before `{id}.op` is removed, on purpose, so every
/// interruption between those two writes lands in it, and a refused deletion
/// leaves it standing indefinitely. The answer a caller gets must not depend
/// on WHICH of the two the node happened to read.
///
/// MONOTONE TOWARD SAFETY, exactly as [`reconcile_existing_tombstone`]:
///
///   * A TXID KNOWN TO EITHER RECORD SURVIVES, and the tombstone's is
///     preferred when both carry one, because the tombstone is the record
///     that was written with the retirement's full view.
///   * DISAGREEING EVIDENCE COLLAPSES TO [`SigningEvidence::Unknown`]. If one
///     record says nothing was ever signed and the other does not know, this
///     node does not know -- and `Unknown` is the value that forbids a
///     terminal "nothing was spent".
///
/// THE RETIRED TIME AND OUTCOME COME FROM THE TOMBSTONE because the binding
/// has no such fields; the terms and acceptance time are the tombstone's for
/// the same reason the caller's branch already checked the record's against
/// the request's.
fn strongest_evidence(tomb: &OperationTombstone, record: &OperationRecord) -> OperationTombstone {
    let txid = tomb.txid.clone().or_else(|| record.txid.clone());
    let signing = if txid.is_some() {
        SigningEvidence::Signed
    } else if tomb.signing == record.signing {
        tomb.signing
    } else {
        SigningEvidence::Unknown
    };
    OperationTombstone {
        version: tomb.version,
        id: tomb.id.clone(),
        terms: tomb.terms.clone(),
        txid,
        accepted_unix: tomb.accepted_unix,
        retired_unix: tomb.retired_unix,
        outcome: tomb.outcome.clone(),
        signing,
        seq: tomb.seq,
    }
}

/// WHAT THIS NODE'S RECORDS SAY, TAKEN TOGETHER, ABOUT ONE OPERATION.
///
/// ===== CYCLE 24, PRIORITY 3 =====
///
/// THE DIRECTIVE: "Create one validated operation/transaction agreement
/// decision used before re-admission, terminal reply publication, and
/// pruning."
///
/// ONE DECISION, THREE READERS, AND THE READERS NEED DIFFERENT FACTS. That
/// is why this is a struct of facts rather than a `bool`. Pruning a retired
/// operation's journal is CORRECT -- retirement is exactly when a journal
/// should go -- while RE-ADMITTING one is the Cycle 24 finding. A single
/// boolean would have had to mean one or the other, and whichever it meant
/// the other site would have had to work around it, which is how two
/// decisions become three.
///
/// WHAT IS COMPARED. Every record's id is already validated by its own
/// reader -- `existing_result`, `read_operation` and `read_tombstone` each
/// refuse a file naming another operation -- so what is left is the TXID,
/// pairwise, over the records that carry one, and the EXISTENCE of a
/// tombstone, which is this node's own statement that it has finished with
/// the operation.
///
/// A RECORD THIS NODE CANNOT READ IS NOT AGREEMENT. Requirement 7 of Cycle
/// 23 Priority 1, fail closed on read errors, and the reason is the same as
/// everywhere else in this module: an existence check that could not be made
/// is not a record that does not exist.
#[derive(Clone, Debug)]
pub(super) struct RecordAgreement {
    /// No two records that name a transaction name different ones.
    pub(super) transactions_agree: bool,
    /// A record could not be read, or its existence could not be
    /// established. `Some` is a reason, for the operator.
    pub(super) not_established: Option<String>,
    /// A tombstone exists for this operation: this node RETIRED it. The
    /// tombstone outlives the binding by design and Cycle 22's acceptance
    /// gate already refuses the id as a new payment on the strength of it.
    pub(super) retired: bool,
    /// CYCLE 25, PRIORITY 2. A durable record CONTRADICTS the terminal
    /// answer in a way equality of txids cannot express: the answer claims
    /// categorical non-execution while another record names a signed
    /// transaction. `Some` is the explanation, for the operator.
    ///
    /// SEPARATE FROM `transactions_agree` ON PURPOSE. That field answers
    /// "do the records that name a transaction name the same one", and the
    /// honest answer here is yes -- there is only one. The question this
    /// field answers is whether one of them says there is no transaction at
    /// all. Folding them together would have made the message wrong in
    /// whichever direction it was folded.
    pub(super) contradicted: Option<String>,
}

impl RecordAgreement {
    /// May a journal for this operation be re-admitted and answered?
    ///
    /// ALL THREE FACTS. CYCLE 24, PRIORITY 3. A mismatch means one of two
    /// records is wrong and this node cannot tell which; an unreadable
    /// record means it cannot tell at all; and a tombstone means the
    /// operation is finished, so a journal at its name is a record that
    /// should not be there and is certainly not an instruction to pay.
    fn permits_readmission(&self) -> bool {
        self.transactions_agree
            && self.not_established.is_none()
            && !self.retired
            && self.contradicted.is_none()
    }

    /// May the journal be collected?
    ///
    /// CYCLE 23, PRIORITY 1 requirement 6, UNCHANGED IN MEANING. A retired
    /// operation's journal is collectable -- that is what retirement is --
    /// so `retired` is deliberately not consulted here. What Cycle 24 adds
    /// is that the TOMBSTONE'S OWN TXID now takes part in the comparison,
    /// which is strictly more than the frozen check did.
    /// CYCLE 25, PRIORITY 2 requirements 5 and 6: a contradicted record set
    /// is NOT collectable either. Collecting it would destroy the evidence
    /// an operator needs to reconcile the contradiction, and requirement 5
    /// says in terms to retain conflicting journals, results, bindings and
    /// tombstones.
    fn permits_collection(&self) -> bool {
        self.transactions_agree && self.not_established.is_none() && self.contradicted.is_none()
    }
}

/// Whether a written answer is coherent ON ITS OWN TERMS, independent of
/// every other record.
///
/// ===== CYCLE 26, PRIORITY 2 requirement 2: WHICH COMBINATIONS ARE VALID ===
///
/// | status        | txid      | valid | why                                 |
/// |---------------|-----------|-------|-------------------------------------|
/// | Submitted     | Some      | YES   | admitted, and it names what it sent |
/// | Submitted     | None      | NO    | claims admission, names nothing     |
/// | Failed        | None      | YES   | "nothing was spent", nothing to name|
/// | Failed        | Some      | NO    | claims nothing was spent AND names  |
/// |               |           |       | a signed transaction                |
/// | Indeterminate | Some/None | YES   | makes no categorical claim at all   |
///
/// WHY THIS CANNOT BE DONE BY COMPARING RECORDS, which is the whole of the
/// finding. Cycle 25 asked the contradiction question of
/// `Terminal(Failed, None)` only, reasoning that a `Failed` carrying a txid
/// "is already compared like any other record by `transactions_agree`". But
/// `transactions_agree` compares IDENTITY -- which transaction -- and this
/// contradiction is about OUTCOME -- whether it executed. A `Failed` answer
/// naming T, beside a journal naming T and a binding naming T, passes every
/// pairwise equality precisely BECAUSE they all agree on T. The disagreement
/// was never comparable, so a matching txid hid it rather than resolving it.
///
/// AND IT IS DEFENSIVE, WHICH IS STATED RATHER THAN IMPLIED. There is exactly
/// one site in this module that writes a `Submitted` answer
/// ([`submitted_result`]) and it always writes `txid: Some(..)`; there is
/// exactly one that writes `Failed` and it always writes `txid: None`. So
/// this build does not produce either invalid row. What produces them is a
/// `.result` imported from another build, restored from a backup, truncated,
/// or edited -- which the directive names: "imported, restored, corrupted, or
/// malformed records can contain it".
///
/// THE ANSWER IS UNRESOLVED, NOT FAILED, and that is requirement 3 verbatim:
/// "treat unsupported or contradictory combinations as unresolved rather than
/// terminal". Nothing is deleted, nothing is re-admitted, no second signature
/// is taken, and both records stay on disk for an operator to reconcile.
/// ===== CYCLE 27, PRIORITY 2 requirement 1: THE ONE AUTHORITATIVE RULE =====
///
/// THE CYCLE 26 FINDING, which is a WIRING defect and not a missing rule. The
/// table above is right, and until now it had exactly ONE caller --
/// `record_agreement`, the RECOVERY path. Three other places decide whether an
/// answer may be presented or acted on, and none of them asked:
///
///   * `read_result`, the PUBLIC reader the CLI polls, returned
///     `SendReply::Answer` for either invalid row. The CLI then took
///     `r.txid.clone().unwrap_or_default()`, printed `sent <amount> VLTR to
///     <to>` above an EMPTY txid line, and skipped the `check` line because
///     the txid was empty. The operator was told the payment was sent and
///     given nothing to verify it with.
///   * `handle_request`'s already-answered arm matched
///     `ExistingResult::Terminal(..)` -- discarding BOTH the status and the
///     txid, on the very type Cycle 23 gave a txid field to "so a second
///     reader is unnecessary" -- and removed the request file on the strength
///     of it.
///   * terminal classification took the same `Terminal(..)` shape.
///
/// SO THE RULE MOVES DOWN to a primitive over `(status, txid)` and every
/// consumer calls THIS. Nothing re-implements the table; `status_txid_incoherent`
/// below is now a thin adapter for the `ExistingResult` shape, so the recovery
/// path and the public path cannot drift apart again.
pub(super) fn status_txid_coherence(status: SendStatus, txid: Option<&str>) -> Option<String> {
    if mutations::status_txid_incoherence_accepted() {
        // THE CYCLE 25 BEHAVIOUR, and now also the Cycle 26 behaviour for
        // every consumer below: coherence of the single record is never
        // asked. `sq891` arms this.
        return None;
    }
    match (status, txid) {
        (SendStatus::Failed, Some(txid)) => Some(format!(
            "the terminal answer says the request FAILED, which states that nothing was \
             spent, and the SAME answer names the signed transaction {txid}. That is a \
             contradiction inside one record: no comparison with another record can \
             resolve it, and it is not a statement this node may act on"
        )),
        (SendStatus::Submitted, None) => Some(
            "the terminal answer says the request was SUBMITTED but names no \
             transaction, so there is nothing for any other record to be reconciled \
             against and nothing that could be shown to have been spent"
                .to_string(),
        ),
        // `Indeterminate` WITH OR WITHOUT A TXID IS VALID, which is Priority 2
        // requirement 4: "Preserve valid indeterminate states, including the
        // txid evidence they carry." It makes no categorical claim, so there
        // is no claim for a txid to contradict -- and the txid it does carry
        // is the evidence recovery needs, which is why it is never dropped.
        _ => None,
    }
}

/// The same judgement, asked of the recovery path's own shape.
fn status_txid_incoherent(answer: &ExistingResult) -> Option<String> {
    match answer {
        ExistingResult::Terminal(status, txid) => status_txid_coherence(*status, txid.as_deref()),
        _ => None,
    }
}
/// Compute [`RecordAgreement`] for one operation.
///
/// CYCLE 23, PRIORITY 1 requirement 6: "validate that terminal result,
/// journal, operation record, and tombstone describe the same operation and
/// transaction." THE SUPPLIED CYCLE 22 DISPOSITION names the gap it was
/// written for: "the settled-journal branch at send.rs:6370 accepts a
/// terminal result without checking that the result, journal, and operation
/// binding agree on the transaction."
///
/// IT NEVER INCLUDED THE TOMBSTONE, DESPITE THE REQUIREMENT NAMING IT. Cycle
/// 23 compared the answer, the journal and the binding; the fourth record in
/// its own requirement was not read. Cycle 24 adds it, and adds the second
/// question -- whether the operation is retired -- which is the half the
/// Codex Priority 3 finding is about.
fn record_agreement(
    answer: &ExistingResult,
    journal_txid: Option<&str>,
    op: &OperationState,
    tomb: &TombstoneState,
) -> RecordAgreement {
    if mutations::record_agreement_removed() {
        // THE FROZEN BEHAVIOUR: the journal's fate is decided without
        // asking whether the records describe the same operation or the
        // same transaction. `sq788` arms this.
        return RecordAgreement {
            transactions_agree: true,
            not_established: None,
            retired: false,
            contradicted: None,
        };
    }
    let mut not_established = None;
    let op_txid = match op {
        OperationState::Present(r) => r.txid.as_deref(),
        OperationState::None => None,
        OperationState::Unreadable(w) | OperationState::Unestablished(w) => {
            not_established = Some(format!("the operation record ({w})"));
            None
        }
    };
    // CYCLE 25, PRIORITY 2 requirement 2: AN INDETERMINATE ANSWER'S TXID
    // TAKES PART. It used to be discarded here together with `None`, which
    // put the two in one arm as though they carried the same information.
    // They never did: `None` means no answer was written, while an
    // indeterminate answer is written exactly when a transaction HAS been
    // signed and may or may not have been published.
    let answer_txid = match answer {
        ExistingResult::Terminal(_, t) => t.as_deref(),
        ExistingResult::Indeterminate(t) => t.as_deref(),
        ExistingResult::None => None,
        ExistingResult::Unreadable => {
            not_established = Some("the terminal answer (unreadable)".to_string());
            None
        }
        ExistingResult::Unestablished(e) => {
            not_established = Some(format!("the terminal answer ({e})"));
            None
        }
    };
    // THE TOMBSTONE, WHICH CYCLE 23's VERSION OF THIS DECISION NEVER READ.
    let (tomb_txid, retired) = match tomb {
        TombstoneState::None => (None, false),
        TombstoneState::Present(t) => (t.txid.as_deref(), true),
        TombstoneState::Unreadable(w) | TombstoneState::Unestablished(w) => {
            not_established = Some(format!("the tombstone ({w})"));
            // AND IT IS TREATED AS RETIRED, because a tombstone this node
            // cannot read is not a tombstone that is absent. That is the
            // same reading the acceptance path has taken since Cycle 22.
            (None, true)
        }
    };
    let transactions_agree = [
        (answer_txid, journal_txid),
        (answer_txid, op_txid),
        (op_txid, journal_txid),
        (tomb_txid, journal_txid),
        (tomb_txid, op_txid),
        (tomb_txid, answer_txid),
    ]
    .iter()
    .all(|pair| match pair {
        (Some(a), Some(b)) => a == b,
        _ => true,
    });
    // ===== CYCLE 25, PRIORITY 2 requirements 3 and 6 =====
    //
    // A TERMINAL `Failed` IS A CATEGORICAL CLAIM, AND IT USED TO BE
    // UNFALSIFIABLE HERE. `SendStatus::Failed` is documented "Refused;
    // nothing was spent" -- a statement to a person that no transaction
    // exists. Such an answer carries no txid, so `answer_txid` was `None`,
    // and the pairwise comparison below skips every pair containing a
    // `None`. The result: a `Failed` answer agreed with EVERYTHING,
    // including a journal, an operation binding or a tombstone naming a real
    // signed transaction. The one record that contradicted it could not
    // reach the comparison that would have noticed.
    //
    // THAT IS NOT A MISSING COMPARISON, IT IS THE WRONG SHAPE OF ONE.
    // Equality of two txids cannot express "this record says nothing was
    // signed and that one names what was signed". So it is asked separately,
    // and asked only of `Failed`: `Submitted` names a transaction and is
    // compared by txid like any other record, and `Indeterminate` makes no
    // categorical claim at all -- it is the status that exists BECAUSE this
    // node cannot make one.
    //
    // THE DIRECTIVE: "do not treat a terminal `Failed` status as
    // authoritative if another durable record contradicts it."
    // ===== CYCLE 26, PRIORITY 2 requirements 2, 3 and 4: THE RECORD MUST
    // FIRST BE COHERENT WITH ITSELF =====
    //
    // Asked BEFORE any cross-record comparison, and decisive when it fires,
    // because an incoherent answer cannot be reconciled by consulting
    // records that agree with the half of it that is comparable. See
    // `status_txid_incoherent` for the table of valid combinations and for
    // why `transactions_agree` structurally cannot see this.
    let incoherent = status_txid_incoherent(answer);
    let contradicted = if incoherent.is_some() {
        incoherent
    } else if mutations::failed_bypasses_agreement() {
        // THE FROZEN BEHAVIOUR: a terminal `Failed` is accepted whatever
        // else is on disk. `sq861` arms this and asserts the bypass returns.
        None
    // ONLY A `Failed` THAT NAMES NO TRANSACTION MAKES THE CATEGORICAL CLAIM,
    // and that `None` is the whole of it. `Failed` means "Refused; nothing was
    // spent"; an answer making that claim HAS no transaction to name, which is
    // why the absence was the bypass in the first place -- `None` skips every
    // pairwise comparison. A `Failed` answer that DOES carry a txid is not
    // claiming nothing was spent, it is naming what was signed, and it is
    // already compared like any other record by `transactions_agree` above.
    // Treating that one as a contradiction too would refuse a record set that
    // agrees with itself, which is the opposite error and just as bad.
    //
    // AND IT IS DEFENSIVE, NOT REACHABLE FROM THIS BUILD'S OWN WRITES. There
    // is exactly ONE site in this module that constructs a `Failed` answer
    // and it writes `txid: None`, so this node does not produce the state the
    // `None` above excludes. What can produce it is a `.result` written by
    // another build, restored from a backup, or edited by hand -- and this
    // whole priority is about records that disagree with each other, so a
    // record set that AGREES must not be refused merely because nothing here
    // writes it. No test reaches this branch and none is claimed to.
    } else if matches!(answer, ExistingResult::Terminal(SendStatus::Failed, None)) {
        // Which other durable record names a transaction? Named, not merely
        // counted, because an operator reconciling this needs to know where
        // to look.
        let mut names: Vec<&str> = Vec::new();
        if journal_txid.is_some() {
            names.push("the journal");
        }
        if op_txid.is_some() {
            names.push("this node's own operation binding");
        }
        if tomb_txid.is_some() {
            names.push("the tombstone");
        }
        if names.is_empty() {
            None
        } else {
            Some(format!(
                "the terminal answer says the request FAILED, which states that nothing \
                 was spent, while {} name{} a signed transaction",
                names.join(" and "),
                if names.len() == 1 { "s" } else { "" }
            ))
        }
    } else {
        None
    };

    RecordAgreement {
        transactions_agree,
        not_established,
        retired,
        contradicted,
    }
}

/// The agreement decision, reachable from a test WITHOUT a node, a peer or a
/// socket.
///
/// CYCLE 26, PRIORITY 2: "Use deterministic state-machine tests alongside
/// real integration fixtures so loopback restrictions cannot hide the
/// correctness of the agreement decision." The independent Cycle 25 review
/// reached NONE of these assertions -- `sq860`, `sq862`, `sq871`, `sq872`,
/// `sq881` and `sq882` all stopped at `ready_with`'s
/// `sync_once().unwrap()` when the host refused a loopback connect, 0 passed
/// and 6 failed at one line (`c25-recovery.log`).
///
/// THE COHERENCE RULE, ASKED DIRECTLY. The consumer tests prove the WIRING;
/// this proves the TABLE, so a later cycle cannot narrow the rule while the
/// wiring tests still pass. It forwards, and holds no policy of its own.
#[cfg(test)]
pub(super) fn status_txid_coherence_for_tests(
    status: SendStatus,
    txid: Option<&str>,
) -> Option<String> {
    status_txid_coherence(status, txid)
}

/// AN AGREEMENT DECISION IS A PURE FUNCTION of four records. It does not need
/// a peer, a chain or a mempool, and this accessor says so by taking exactly
/// those four values. It is `#[cfg(test)]` and holds no policy of its own:
/// it forwards to [`record_agreement`], so a test using it exercises the same
/// code a recovery round does.
#[cfg(test)]
pub(super) fn record_agreement_for_tests(
    answer: &ExistingResult,
    journal_txid: Option<&str>,
    op: &OperationState,
    tomb: &TombstoneState,
) -> RecordAgreement {
    record_agreement(answer, journal_txid, op, tomb)
}

/// Make the operation's binding name the transaction the journal holds,
/// BEFORE the journal is allowed to be deleted. Answer whether the identity
/// is now preserved.
///
/// CYCLE 23, PRIORITY 1 requirements 2 and 3: "require verified durable
/// binding of the operation ID, request terms, and exact signed transaction
/// before any retirement that depends on that binding", and "never prune the
/// last reliable journal or transaction record unless an independently
/// verified replacement preserves the necessary identity and outcome."
///
/// WHY HERE AND NOT AT THE BINDING WRITE. The write in `journal_and_submit`
/// happens once and may fail; this pass runs every round, and while the
/// journal is on disk the txid is still recoverable from it. So the
/// correction is not "make one write infallible" -- no write is -- but "do
/// not destroy the last copy until a replacement is MEASURED to exist". The
/// journal is that last copy: it carries the exact signed bytes AND the txid.
///
/// `Ok` BY RETURNING `true` IN THE NO-JOURNAL-TXID CASE is deliberate. If the
/// journal did not parse there is no txid to preserve, and the caller's own
/// conditions (`failed`, or `settled`) already decided the journal's fate on
/// other grounds; this function has nothing to add.
fn binding_preserves_the_transaction(
    queue: &Queue,
    id: &str,
    journal_txid: Option<&str>,
    op: &OperationState,
) -> bool {
    if mutations::binding_repair_removed() {
        // THE FROZEN BEHAVIOUR, restored: the journal is collected whatever
        // the binding does or does not say. `sq780` arms this.
        return true;
    }
    let Some(journal_txid) = journal_txid else {
        return true;
    };
    match op {
        // No binding to preserve. The operation's record has already retired
        // or never existed, and the answer is the only statement there is --
        // which is the same reading the `failed` decision above takes.
        OperationState::None => true,
        OperationState::Unreadable(_) | OperationState::Unestablished(_) => false,
        OperationState::Present(record) => match record.txid.as_deref() {
            // Already bound. Agreement was checked by
            // `transaction_evidence_agrees`; this is the ordinary path.
            Some(bound) => bound == journal_txid,
            // THE REPAIR. The binding write after the journal was published
            // did not land -- or this record predates Cycle 23 -- and the
            // journal about to be deleted is the only thing that still knows
            // which transaction this operation signed.
            None => {
                let repaired = OperationRecord {
                    version: SEND_VERSION,
                    id: record.id.clone(),
                    terms: record.terms.clone(),
                    accepted_unix: record.accepted_unix,
                    txid: Some(journal_txid.to_string()),
                    // A JOURNAL NAMING A TRANSACTION IS PROOF ONE WAS SIGNED,
                    // whatever the record said before. This is the one place
                    // that may raise the evidence without having signed
                    // anything itself, and it may because the journal IS the
                    // signed transaction.
                    signing: SigningEvidence::Signed,
                };
                let Ok(bytes) = serde_json::to_vec(&repaired) else {
                    return false;
                };
                matches!(
                    queue.write_replacing_reporting(&leaf_for(id, "op"), &bytes),
                    Published::Committed
                )
            }
        },
    }
}

/// Remove `leaf`, and answer whether it is ESTABLISHED to be gone.
///
/// CYCLE 22, PRIORITY 3 requirement 1: "confirm successful result deletion or
/// established absence before retiring the operation binding". The supplied
/// finding is that the retirement was done on `let _ = queue.remove(..)`,
/// whose outcome was discarded by the very next line that depended on it;
/// `sq753` measured `{id}.op` retiring while its answer was still on disk.
///
/// THREE OUTCOMES COLLAPSE TO TWO HERE, deliberately, and the collapse is the
/// safe one: a removal that succeeded and a removal that failed because there
/// was nothing there both leave the name empty, which is what the caller is
/// asking about. Anything else is re-checked with an ESTABLISHED existence
/// query, and a query that cannot be made answers `false`.
fn removed_and_established_gone(queue: &Queue, leaf: &std::ffi::OsStr) -> bool {
    match queue.remove(leaf) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(_) => matches!(queue.holds_established(leaf), Ok(false)),
    }
}

/// The durable claim on a request: the exact signed transaction. Carries only
/// what the transaction itself will publish.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedJournal {
    /// [`SEND_VERSION`].
    pub version: u32,
    /// The request id.
    pub id: String,
    /// The transaction id, hex.
    pub txid: String,
    /// The signed transaction, hex.
    pub tx_hex: String,
    /// The destination address.
    pub to: String,
    /// The amount paid, in Stardust.
    pub amount_stardust: u64,
    /// The fee, in Stardust.
    pub fee_stardust: u64,
    /// The change, in Stardust.
    pub change_stardust: u64,
    /// When it was signed (Unix seconds).
    pub signed_unix: u64,
}

/// Every reason a request can be refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SendErrorClass {
    /// The destination does not decode.
    InvalidAddress,
    /// The destination belongs to another network.
    WrongNetwork,
    /// Zero, too precise, or out of range.
    InvalidAmount,
    /// Below the consensus dust floor.
    Dust,
    /// An explicit fee below the minimum relay fee.
    FeeTooLow,
    /// An explicit fee above [`MAX_EXPLICIT_FEE_STARDUST`].
    FeeTooHigh,
    /// Spendable funds do not cover amount plus fee.
    InsufficientFunds,
    /// Only coinbase coins still inside the maturity window would cover it.
    ImmatureFunds,
    /// Covering it would need more inputs than the policy allows.
    TooManyInputs,
    /// No peer is configured, so nothing would carry the transaction.
    NoPeers,
    /// No peer answered recently, or the node is still downloading blocks.
    NotSynchronized,
    /// The wallet cannot sign.
    WalletLocked,
    /// Not a well-formed request.
    MalformedRequest,
    /// A schema version this build does not read.
    UnsupportedVersion,
    /// Larger than [`MAX_REQUEST_BYTES`].
    OversizedRequest,
    /// Written for another network.
    NetworkMismatch,
    /// An id that is already in use.
    DuplicateId,
    /// Older than [`REQUEST_TTL_SECS`] when reached.
    Expired,
    /// Not a regular file, or a directory that is not a real directory.
    UnsafePath,
    /// The request was not written by this account, so it is not this account's
    /// instruction to spend. Nothing was planned and nothing was signed.
    ///
    /// ADDED 2026-12-03 cycle 15.
    Unauthorized,
    /// The mempool refused the transaction.
    MempoolRejected,
    /// This node has ALREADY accepted this operation id and retired its
    /// records; the id is inside its protected period and is not admissible
    /// as a new payment. CYCLE 22, PRIORITY 1.
    ///
    /// The accompanying status says which of the two retired states it is:
    /// [`SendStatus::Indeterminate`] when a transaction was signed under the
    /// id (so this node may NOT say nothing was spent), and
    /// [`SendStatus::Failed`] when the durable record establishes that
    /// nothing ever was.
    OperationRetired,
    /// THIS NODE CANNOT ESTABLISH WHETHER IT ALREADY SIGNED UNDER THIS ID.
    /// CYCLE 24, PRIORITY 2.
    ///
    /// The operation has a durable record, its terms match, and that record
    /// says [`SigningEvidence::Unknown`] -- written on the last line before
    /// the key was used and never upgraded. Nothing was planned and nothing
    /// was signed on this round.
    ///
    /// IT IS NOT [`SendErrorClass::Expired`] and it is not
    /// [`SendErrorClass::Internal`], because both of those are answered
    /// terminally `Failed` on the ordinary path, and `Failed` means "nothing
    /// was spent" -- the one thing this node is refusing to claim. The call
    /// site routes this class through `refuse_not_claiming_nothing_was_sent`
    /// instead, so the caller is told `Indeterminate`.
    ExecutionUnknown,
    /// This node's own trouble (storage, a poisoned lock).
    Internal,
}

impl SendErrorClass {
    /// The stable name written into result files and printed by the CLI.
    pub fn name(self) -> &'static str {
        match self {
            SendErrorClass::InvalidAddress => "invalid-address",
            SendErrorClass::WrongNetwork => "wrong-network",
            SendErrorClass::InvalidAmount => "invalid-amount",
            SendErrorClass::Dust => "dust",
            SendErrorClass::FeeTooLow => "fee-too-low",
            SendErrorClass::FeeTooHigh => "fee-too-high",
            SendErrorClass::InsufficientFunds => "insufficient-funds",
            SendErrorClass::ImmatureFunds => "immature-funds",
            SendErrorClass::TooManyInputs => "too-many-inputs",
            SendErrorClass::NoPeers => "no-peers",
            SendErrorClass::NotSynchronized => "not-synchronized",
            SendErrorClass::WalletLocked => "wallet-locked",
            SendErrorClass::MalformedRequest => "malformed-request",
            SendErrorClass::UnsupportedVersion => "unsupported-version",
            SendErrorClass::OversizedRequest => "oversized-request",
            SendErrorClass::NetworkMismatch => "network-mismatch",
            SendErrorClass::DuplicateId => "duplicate-id",
            SendErrorClass::Expired => "expired",
            SendErrorClass::UnsafePath => "unsafe-path",
            SendErrorClass::Unauthorized => "unauthorized",
            SendErrorClass::MempoolRejected => "mempool-rejected",
            SendErrorClass::OperationRetired => "operation-retired",
            SendErrorClass::ExecutionUnknown => "execution-unknown",
            SendErrorClass::Internal => "internal",
        }
    }
}

/// A refusal: its class and a sentence.
pub type Refusal = (SendErrorClass, String);

/// How many times THIS THREAD has reached [`crate::econ_wallet::Wallet::
/// create_transaction`] through the send queue.
///
/// WHY A COUNTER AND NOT AN ASSERTION ON THE OUTCOME (cycle 15). The question
/// Priority 0A asks is not "was a transaction produced" -- an unauthorized
/// request can fail for a dozen innocent reasons on the way (no peers, no
/// funds, a locked wallet) and a test that only checks "no transaction" passes
/// for the wrong reason and keeps passing after the check is removed. The
/// question is whether the SIGNING FUNCTION WAS REACHED AT ALL, and only the
/// call site can answer that.
///
/// THREAD-LOCAL, DELIBERATELY. `libtest` runs the suite as parallel threads of
/// ONE process; a global counter would be a shared mutable fact that every
/// concurrent test contributes to, and cycle 14 measured what process-global
/// test state costs when it recorded a panic hook that blinded every test
/// running beside it. Each test counts its own thread and nothing else.
#[cfg(test)]
pub(super) mod signing_reached {
    use std::cell::Cell;
    thread_local! {
        static COUNT: Cell<usize> = const { Cell::new(0) };
    }
    /// Count one arrival at the signing call.
    pub fn record() {
        COUNT.with(|c| c.set(c.get() + 1));
    }
    /// Start counting from zero on this thread.
    pub fn reset() {
        COUNT.with(|c| c.set(0));
    }
    /// How many arrivals this thread has seen since [`reset`].
    pub fn count() -> usize {
        COUNT.with(|c| c.get())
    }
}

/// TEST-ONLY: stop at a named boundary so that a SEPARATE PROCESS can be
/// interrupted exactly there.
///
/// ============ WHY THIS EXISTS. CYCLE 21, PRIORITY 4. ============
///
/// The directive: *"Cycle 20 relied on in-process `Node::open_dir` restarts.
/// Add disposable child-process tests around journal publication, transaction
/// admission, terminal reply publication, durable operation-binding
/// persistence, cleanup and pruning; terminate the child process at each
/// boundary, restart with the same disposable state, and verify transaction
/// identity and recovery disposition."*
///
/// [`commit_faults`] and [`lookup_faults`] make an operation FAIL. They leave
/// the process alive and its own code still in charge of what happens next,
/// which is why neither can stand in for an interruption: an interruption is
/// control being TAKEN AWAY between two lines, with nothing downstream of that
/// point running at all. No in-process fixture can produce that, because every
/// in-process fixture needs the process to survive in order to assert anything.
///
/// HOW THIS IS NOT A SIMULATION OF ONE. Nothing here terminates anything. At
/// the armed boundary this writes a marker file and then blocks for ever; the
/// PARENT test process polls for that marker and kills this process through
/// the operating system's own `TerminateProcess`. So:
///
///   * the kill is EXTERNAL -- no destructor, no `atexit` handler, no buffered
///     writer, no panic hook and no `Drop` of any queue or node runs;
///   * the boundary is EXACT -- the marker names the boundary it was written
///     at, so a parent that armed one boundary cannot mistake another for it;
///   * what survives into the restart is only what had already reached the
///     file system.
///
/// THE SAME SHAPE AS `fs_atomic::win_tests::w140_child_stops_at_the_commit_boundary`
/// (Cycle 18), which does this for the wallet's commit boundary. What was
/// missing was never the technique; it was that nothing had pointed it at the
/// SEND PIPELINE, where transaction identity and outcome recovery live.
///
/// WHAT IT STILL DOES NOT ESTABLISH, recorded here so that no test built on it
/// can quietly claim more. `TerminateProcess` does not discard the operating
/// system's file cache or a disk's write cache, so these tests measure
/// durability against the loss of a PROCESS and not against the loss of POWER.
///
/// AND IT CLOSES THIS PROCESS'S HANDLES, which is `w140`'s own sharper point.
/// Publications here are staged on delete-on-close temporaries, so the kill
/// MAKES THOSE FIRE: a staged temporary cannot be found surviving one of these
/// boundaries, whereas a power cut -- which runs no code at all -- could leave
/// one on the disk. So "a staged temporary outlived the interruption" is NOT a
/// state these boundaries reach, and no test here asserts anything about it.
///
/// Cycle 21's abrupt-power-loss gate stays NOT VERIFIED and nothing in this
/// module is offered towards it.
///
/// INJECTED-CRASH-POINT is this module's needle; `sd623` MEASURES its absence
/// from every shipped binary rather than trusting the `#[cfg(test)]` above.
#[cfg(test)]
pub(super) mod crash_points {
    use std::sync::OnceLock;

    /// `VLTR_SEND_CRASH_AT`, read once per process. A test process that does
    /// not set it never blocks at any boundary, which is every test but the
    /// children the Priority 4 parents spawn.
    fn armed() -> Option<&'static str> {
        static AT: OnceLock<Option<String>> = OnceLock::new();
        AT.get_or_init(|| std::env::var("VLTR_SEND_CRASH_AT").ok())
            .as_deref()
    }

    /// Block at `point` if that is the armed boundary, after telling the parent
    /// this process has reached it.
    pub fn maybe_block(point: &str) {
        if armed() != Some(point) {
            return;
        }
        // INJECTED-CRASH-POINT
        let mark = std::env::var_os("VLTR_SEND_CRASH_MARK").map(std::path::PathBuf::from);
        let Some(mark) = mark else {
            // Blocking with no way to be noticed would hang the parent until
            // its deadline and report nothing about why.
            panic!(
                "INJECTED-CRASH-POINT {point} was armed with no VLTR_SEND_CRASH_MARK to \
                 announce it at, so no parent could ever learn this process had arrived"
            );
        };
        // Written with the boundary's own name, and written BEFORE the wait, so
        // the parent kills a process that is provably past this line and
        // provably not past the next one.
        let _ = std::fs::write(&mark, point.as_bytes());
        loop {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// ===== CYCLE 22: THE MUTATION CONTROLS =====
///
/// EACH FLAG BELOW DELIBERATELY REVERSES ONE OF THIS CYCLE'S CORRECTIONS, so
/// that a test can prove its own instrument works: with the flag armed the
/// frozen defect comes back and the test that is supposed to catch it MUST
/// fail, and a test that passes either way is not measuring anything.
///
/// The directive asks for this in terms -- "add adversarial tests and mutation
/// controls that fail when the correction is deliberately reversed" -- and
/// this project has its own reason for wanting them, recorded in
/// `evidence/184`: earlier in this cycle a Priority 3 reproduction PASSED on
/// the frozen source for the wrong reason, and only a precondition that
/// measured the fixture caught it. A correction with no mutation control is
/// in exactly that position: nobody has shown that removing it changes an
/// outcome.
///
/// WHAT THESE ARE IN A SHIPPING BUILD: nothing. The `cfg(not(test))` module
/// below gives every one of them a body that is the literal `false`, inlined
/// away, so there is no flag, no storage and no branch in the binary. The
/// same shape as [`crash_point`], for the same reason.
#[cfg(test)]
pub(super) mod mutations {
    use std::cell::Cell;

    thread_local! {
        static TOMBSTONE_GATE: Cell<bool> = const { Cell::new(false) };
        static SPENT_DEPTH: Cell<bool> = const { Cell::new(false) };
        static VALIDATED_RESULT_READ: Cell<bool> = const { Cell::new(false) };
        static ESTABLISHED_DELETION: Cell<bool> = const { Cell::new(false) };
        static BLOCK_IDENTITY: Cell<bool> = const { Cell::new(false) };
        static INDEX_FAILURE: Cell<bool> = const { Cell::new(false) };
        static BINDING_REPAIR: Cell<bool> = const { Cell::new(false) };
        static TOMBSTONE_VALIDATION: Cell<bool> = const { Cell::new(false) };
        static TOMBSTONE_PRECEDENCE: Cell<bool> = const { Cell::new(false) };
        static OP_DELETION_CHECK: Cell<bool> = const { Cell::new(false) };
        static RECORD_AGREEMENT: Cell<bool> = const { Cell::new(false) };
        static RETIREMENT_ORDERING: Cell<bool> = const { Cell::new(false) };
        static SIGNING_EVIDENCE_GATE: Cell<bool> = const { Cell::new(false) };
        static RESULT_STATUS_EVIDENCE: Cell<bool> = const { Cell::new(false) };
        static EXPIRY_WORDING: Cell<bool> = const { Cell::new(false) };
        static READMISSION_AGREEMENT: Cell<bool> = const { Cell::new(false) };
        static TOMBSTONE_SEQ_CACHE: Cell<bool> = const { Cell::new(false) };
        static FAILED_BYPASSES_AGREEMENT: Cell<bool> = const { Cell::new(false) };
        static INDETERMINATE_TXID_DROPPED: Cell<bool> = const { Cell::new(false) };
        static TOMBSTONE_PRESENCE_ONLY: Cell<bool> = const { Cell::new(false) };
        static SEQ_FLOOR_UNCHECKED: Cell<bool> = const { Cell::new(false) };
        static SEQ_COUNT_EQUALITY: Cell<bool> = const { Cell::new(false) };
        static STATUS_TXID_INCOHERENT: Cell<bool> = const { Cell::new(false) };
        static CLI_READER_COHERENCE_SKIPPED: Cell<bool> = const { Cell::new(false) };
        static CLEANUP_COHERENCE_SKIPPED: Cell<bool> = const { Cell::new(false) };
        static SWEEP_COHERENCE_SKIPPED: Cell<bool> = const { Cell::new(false) };
        static SEQ_NAME_INDEX_DISABLED: Cell<bool> = const { Cell::new(false) };
        static SEQ_MARKER_WRITE_SKIPPED: Cell<bool> = const { Cell::new(false) };
    }

    /// Which correction a test is reversing. One value, so a test cannot arm
    /// two at once and then not know which one its failure is about.
    #[derive(Clone, Copy, Debug)]
    pub(crate) enum Reverse {
        /// Priority 1: the acceptance path stops asking whether the id was
        /// retired, which is the frozen cycle-21 behaviour `sq750` measured.
        TombstoneGate,
        /// Priority 2 requirement 6: `ConfirmedSpent` settles a journal at
        /// any depth, as it did on the frozen source.
        SpentDepth,
        /// Priority 3: the `failed` decision in `prune_send_dir` goes back to
        /// the unvalidated read that `sq754` measured.
        ValidatedResultRead,
        /// Priority 3 requirement 1: the answer's deletion outcome is
        /// discarded again, as `sq753` measured.
        EstablishedDeletion,
        /// Priority 2 requirements 2 and 7: index evidence is accepted
        /// without checking block identity, and coverage is decided on
        /// heights alone.
        BlockIdentity,
        /// Priority 2 requirement 1: the index refresh failure is discarded
        /// again.
        IndexFailure,
        /// CYCLE 23, PRIORITY 1 requirements 1, 2 and 3: the transaction
        /// binding goes back to best-effort and the journal is pruned without
        /// a verified replacement for it. `sq780` arms this.
        BindingRepair,
        /// CYCLE 23, PRIORITY 2 requirements 1, 2 and 3: an existing
        /// tombstone at the name is accepted as success without being opened,
        /// as the frozen source accepted it. `sq781` arms this.
        TombstoneValidation,
        /// CYCLE 23, PRIORITY 2 requirement 4: the tombstone is consulted
        /// only when the operation record is ABSENT, so an unsigned binding
        /// outranks completed-operation evidence. `sq783` arms this.
        TombstonePrecedence,
        /// CYCLE 23, PRIORITY 2 requirement 6: the outcome of removing
        /// `{id}.op` is discarded again AND the sweep that comes back for a
        /// refused deletion is removed with it, so a refusal is
        /// indistinguishable from a completed retirement and the record
        /// leaks for the life of the node. `sq784` arms this.
        ///
        /// BOTH HALVES, AND THAT IS NOT PADDING: the checked deletion is the
        /// LAST statement of its block, so reversing it alone changes nothing
        /// an outside observer can see. The correction that has an effect is
        /// the retry, and a mutation control that reverses only the
        /// unobservable half would pass either way -- which is the exact
        /// failure mode this whole module exists to prevent.
        OpDeletionCheck,
        /// CYCLE 23, PRIORITY 1 requirements 6 and 7: the journal is
        /// collected without checking that the terminal result, the
        /// journal and the operation binding describe the same operation
        /// and the same transaction. `sq788` arms this, and `sq758` has to
        /// arm it as well -- see the note there.
        RecordAgreement,
        /// CYCLE 24, PRIORITY 1 requirement 8: the replacement tombstone is
        /// committed AFTER the last reliable result has been deleted and
        /// after the interruption boundary -- which is the Cycle 23 order,
        /// restored verbatim. `sq803` arms it, and it must fail with this
        /// armed. `sq803` reproduces `sq800`'s scenario in its own body with
        /// the order put back; `sq800`, `sq801` and `sq802` do NOT arm this
        /// flag, and an earlier version of this comment said they did -- see
        /// CYCLE-24-MUTATION-CONTROLS.md section 1.
        ///
        /// CYCLE 25 CORRECTS THE CORRECTION. Cycle 24's own note here said
        /// `sq802` "does not exist". IT DOES: `tests.rs`, inside
        /// `mod interruption_tests`, as
        /// `sq802_an_interruption_while_retiring_a_legacy_answer_must_not_erase_it`.
        /// A line-anchored search for `^fn sq802` missed it because the
        /// function is INDENTED inside that module, and the absence was then
        /// written down as a fact. WHAT DOES NOT CHANGE is the statement that
        /// matters: no test in `interruption_tests` arms any mutation, and
        /// none can -- the flags are thread-locals and those tests measure a
        /// CHILD PROCESS, which inherits none of them. So `sq802` is not an
        /// arming site, and the measured arming site is still `sq803` alone.
        ///
        /// IT REVERSES THE ORDER AND NOTHING ELSE. The orphan branch, the
        /// occupant validation, the established deletion and the `op` sweep
        /// are all untouched, so a test that passes with this armed is
        /// measuring something other than the ordering.
        RetirementOrdering,
        /// CYCLE 24, PRIORITY 2 requirement 8. REMOVES THE SIGNING-EVIDENCE
        /// GATE, so `validate_and_sign` plans on a record that says the node
        /// cannot establish whether it already signed -- the frozen
        /// behaviour, restored verbatim.
        ///
        /// IT REMOVES ONE `if` AND NOTHING ELSE. The evidence is still read,
        /// still passed in, and still decides the expiry wording, so a test
        /// that passes with this armed is measuring the wording and not the
        /// gate. `sq816` arms it and must fail. An earlier version of this
        /// comment also named `sq810`, which arms nothing -- see
        /// CYCLE-24-MUTATION-CONTROLS.md section 1.
        ///
        /// CYCLE 25 CORRECTS THE CORRECTION. Cycle 24's note here said
        /// `sq810` "does not exist in this crate". IT DOES:
        /// `sq810_an_unknown_signing_record_must_not_license_a_second_signature`,
        /// indented inside `mod interruption_tests`, and this same file cites
        /// it three times as a live test of the signing window. Two
        /// statements in one source file contradicted each other and the
        /// wrong one was the newer. The reason it is nonetheless not the
        /// arming site is the one given on `RetirementOrdering` above: an
        /// interruption test measures a child process and a thread-local
        /// flag does not cross into it.
        SigningEvidenceGate,
        /// CYCLE 24, PRIORITY 2 requirement 8. RESTORES THE INFERENCE FROM A
        /// RESULT STATUS, so a terminal `Failed` answer with no binding
        /// beside it becomes `SigningEvidence::NeverSigned` in the tombstone
        /// -- a measurement manufactured from an answer that establishes
        /// only that nothing was ADMITTED.
        ///
        /// A TXID IS STILL POSITIVE EVIDENCE with this armed, because that
        /// part of the derivation was never wrong. `sq817` arms it and must
        /// fail. `sq811` asserts the CORRECT behaviour and arms nothing; an
        /// earlier version of this comment named it as the control, which
        /// would have had a reviewer verify this flag by running a test that
        /// never reverses it -- see CYCLE-24-MUTATION-CONTROLS.md section 1.
        ResultStatusEvidence,
        /// CYCLE 24, PRIORITY 2 requirement 8, for requirement 6's
        /// correction. RESTORES THE UNCONDITIONAL SENTENCE in the expiry
        /// refusal -- "...and its record carries no transaction, so nothing
        /// was ever signed under this id" -- which Cycle 21 wrapped in an
        /// `Indeterminate` status while leaving the words claiming the
        /// opposite.
        ///
        /// IT CHANGES ONE STRING. The status routing, the gate and the
        /// evidence are all untouched, so a test that passes with this
        /// armed is measuring something other than what the caller is told.
        /// `sq820` arms it and must fail. `sq812` asserts the CORRECT
        /// behaviour and arms nothing; an earlier version of this comment
        /// named it as the control -- see CYCLE-24-MUTATION-CONTROLS.md
        /// section 1.
        ExpiryWording,
        /// CYCLE 24, PRIORITY 3: a journal found at an operation's name is
        /// re-admitted to the mempool, and a terminal reply published for
        /// it, without asking whether this node's own binding or tombstone
        /// agrees that the operation is outstanding and names that
        /// transaction. `sq832` and `sq833` arm this, and each must OBSERVE the
        /// unsafe behaviour return -- the states `sq830` and `sq831` refuse.
        ///
        /// DISTINCT FROM `RecordAgreement`, deliberately. That flag restores
        /// the Cycle 22 pruning behaviour; this one restores the Cycle 23
        /// RE-ADMISSION behaviour. They are different corrections at
        /// different sites, and a failing control has to say which.
        ReadmissionAgreement,
        /// CYCLE 25, PRIORITY 2 requirement 3: a terminal `Failed` answer is
        /// accepted as authoritative however loudly the other durable
        /// records contradict it -- the frozen behaviour, in which a
        /// `Failed` carries no txid, every pairwise comparison containing it
        /// is skipped, and it therefore agrees with a journal, a binding and
        /// a tombstone all naming a real signed transaction.
        ///
        /// `sq861` arms this and asserts the bypass returns.
        FailedBypassesAgreement,
        /// CYCLE 25, PRIORITY 2 requirement 2: the txid an INDETERMINATE
        /// answer carries is discarded as it is read, as the frozen source
        /// discarded it, so the record that knows which transaction is at
        /// stake contributes nothing to the agreement check.
        ///
        /// `sq860` arms this and asserts the damage returns.
        IndeterminateTxidDropped,
        /// CYCLE 25, PRIORITY 3: the retirement readback is reduced to
        /// `TombstoneState::Present` -- the frozen check -- so that a
        /// tombstone whose content is nothing like the one just published
        /// still satisfies it, and the answer and the binding are deleted on
        /// the strength of it.
        ///
        /// THE DIRECTIVE ASKS FOR EXACTLY THIS CONTROL: "Add a mutation
        /// control that replaces exact-content verification with mere
        /// `Present` and demonstrate that the tests detect it."
        ///
        /// `sq870` arms this and asserts the damage returns.
        TombstonePresenceOnly,
        /// CYCLE 25, PRIORITY 4 requirement 2: THE RETAINED SEQUENCE FLOOR IS
        /// NOT CHECKED, so a well-formed pointer is trusted however far
        /// behind the tombstones on disk it has fallen -- the Cycle 24
        /// behaviour, restored verbatim.
        ///
        /// THE SUPPLIED FINDING IS ABOUT A POINTER THAT PARSES: "a valid
        /// rolled-back pointer can fall behind the retained sequence floor".
        /// Every refusal Cycle 24 had was for a pointer that could not be
        /// read, parsed or versioned, and none of them fires on a file that
        /// is simply old.
        ///
        /// IT REMOVES THE FLOOR AND NOTHING ELSE. The checked arithmetic, the
        /// three fail-closed refusals and the reserve-before-commit order are
        /// all untouched, so a test that passes with this armed is measuring
        /// one of those and not the floor. `sq880` arms it and must fail.
        SeqFloorUnchecked,
        /// CYCLE 26, PRIORITY 3 requirement 1: RESTORES THE EQUALITY
        /// SHORTCUT, `if record.seq == retained_tombstone_count { trust the
        /// pointer }`, which Cycle 25 shipped on the stated reasoning that
        /// "a dense numbering cannot hide a number above its own count".
        ///
        /// THE NUMBERING IS NOT DENSE, AND THIS MODULE ALREADY SAID SO. The
        /// same doc comment that argued the shortcut was conclusive also
        /// says, of a pointer above the floor, "a reservation whose
        /// tombstone never committed burns its number on purpose".
        /// Reservations leave GAPS. A directory holding tombstones 3 and 4
        /// has a count of 2 and a maximum of 4, so a pointer that has rolled
        /// back to 2 equals the count, is trusted without the floor, and
        /// hands out 3 -- a number a retained tombstone already holds. The
        /// independently supplied finding is exactly this counterexample.
        ///
        /// IT REMOVES THE FLOOR CHECK ON ONE PATH ONLY -- the cheap equality
        /// path. The checked arithmetic, the version refusal, the three
        /// fail-closed refusals and the reserve-before-commit order are all
        /// untouched, so a test that passes with this armed is measuring one
        /// of those and not the gap. `sq890` arms it and must observe a
        /// reissued number.
        SeqCountEqualityShortcut,
        /// CYCLE 26, PRIORITY 2 requirements 2, 3 and 4: ACCEPTS AN
        /// INCOHERENT STATUS/TXID COMBINATION as Cycle 25 accepted it.
        ///
        /// Cycle 25 asked the contradiction question only of
        /// `Terminal(Failed, None)`, and argued that a `Failed` answer
        /// CARRYING a txid "is not claiming nothing was spent, it is naming
        /// what was signed, and it is already compared like any other record
        /// by `transactions_agree`". THAT CONFLATES IDENTITY WITH OUTCOME. If
        /// every record names transaction T and the status says nothing was
        /// spent, the records agree about WHICH transaction and disagree
        /// about WHETHER IT EXECUTED. `transactions_agree` can only ever see
        /// the first of those, so a matching txid made the disagreement
        /// invisible rather than absent.
        ///
        /// THE CONTRADICTION IS INSIDE THE SINGLE RECORD, which is why no
        /// comparison against other records can find it: `Failed` is
        /// documented "Refused; nothing was spent", and a record making that
        /// claim while naming a signed transaction is incoherent on its own
        /// terms. `sq891` arms this and asserts the acceptance returns.
        StatusTxidIncoherenceAccepted,
        /// CYCLE 27, PRIORITY 2: the PUBLIC reader stops consulting the
        /// coherence rule, exactly as the frozen Cycle 26 reader did, so an
        /// answer that contradicts itself is handed to the CLI as definitive.
        /// `sq910` arms this and asserts the damage returns.
        CliReaderCoherenceSkipped,
        /// CYCLE 27, PRIORITY 2: the request-cleanup arm stops consulting it,
        /// so an incoherent terminal answer again causes the request file to
        /// be REMOVED and the round to report it dropped. `sq911` arms this.
        CleanupCoherenceSkipped,
        /// CYCLE 27, PRIORITY 2: the RECOVERY SWEEP stops consulting the rule.
        /// Needed to ISOLATE the two sites above: the sweep refuses the whole
        /// round first, so without this flag the cleanup arm never runs and its
        /// own mutation shows no damage. `sq918` arms both; `sq919` arms this
        /// one alone to show what the sweep by itself contributes.
        SweepCoherenceSkipped,
        /// CYCLE 27, PRIORITY 3: the floor is derived by opening and parsing
        /// every tombstone again, as Cycle 26 left it. `sq931` arms this to
        /// show what the marker index is worth, and `sq934` arms it to show
        /// the scan still reaches the same number.
        SeqNameIndexDisabled,
        /// CYCLE 27, PRIORITY 3: the retirement writes its tombstone WITHOUT
        /// a sequence marker, which is the state every pre-Cycle-27 directory
        /// is in. `sq933` arms this so the completeness check is shown to
        /// fire on a directory this build produced, not only on a fixture.
        SeqMarkerWriteSkipped,
        /// CYCLE 24, PRIORITY 5: every retirement re-derives the tombstone
        /// sequence number by opening and parsing EVERY `.tomb` file on
        /// disk, which is the Cycle 23 behaviour and is quadratic in the
        /// number of payments a node has ever retired.
        ///
        /// NOT A SAFETY CONTROL, AND SAID SO PLAINLY. What this restores is
        /// SLOWER, not more dangerous; `seq` governs nothing since Cycle 23
        /// removed eviction. `sq841` arms it to prove that the cache is
        /// what made the measured difference, which a timing claim cannot
        /// establish any other way; `sq840` measures the cost and arms
        /// nothing. The correctness of the cached numbering is asserted
        /// separately, by `sq842`. An earlier version of this comment had
        /// the arming test and the correctness test the wrong way round --
        /// see CYCLE-24-MUTATION-CONTROLS.md section 1.
        TombstoneSeqCache,
    }

    /// Arm `which` for the rest of this thread, and disarm it when the
    /// returned guard drops. A guard rather than a pair of calls so that a
    /// panicking assertion cannot leave a mutation armed for whatever test
    /// this thread runs next.
    pub(crate) fn armed(which: Reverse) -> Armed {
        cell(which).with(|c| c.set(true));
        Armed(which)
    }

    pub(crate) struct Armed(Reverse);

    impl Drop for Armed {
        fn drop(&mut self) {
            cell(self.0).with(|c| c.set(false));
        }
    }

    fn cell(which: Reverse) -> &'static std::thread::LocalKey<Cell<bool>> {
        match which {
            Reverse::TombstoneGate => &TOMBSTONE_GATE,
            Reverse::SpentDepth => &SPENT_DEPTH,
            Reverse::ValidatedResultRead => &VALIDATED_RESULT_READ,
            Reverse::EstablishedDeletion => &ESTABLISHED_DELETION,
            Reverse::BlockIdentity => &BLOCK_IDENTITY,
            Reverse::IndexFailure => &INDEX_FAILURE,
            Reverse::BindingRepair => &BINDING_REPAIR,
            Reverse::TombstoneValidation => &TOMBSTONE_VALIDATION,
            Reverse::TombstonePrecedence => &TOMBSTONE_PRECEDENCE,
            Reverse::OpDeletionCheck => &OP_DELETION_CHECK,
            Reverse::RecordAgreement => &RECORD_AGREEMENT,
            Reverse::RetirementOrdering => &RETIREMENT_ORDERING,
            Reverse::SigningEvidenceGate => &SIGNING_EVIDENCE_GATE,
            Reverse::ResultStatusEvidence => &RESULT_STATUS_EVIDENCE,
            Reverse::ExpiryWording => &EXPIRY_WORDING,
            Reverse::ReadmissionAgreement => &READMISSION_AGREEMENT,
            Reverse::TombstoneSeqCache => &TOMBSTONE_SEQ_CACHE,
            Reverse::FailedBypassesAgreement => &FAILED_BYPASSES_AGREEMENT,
            Reverse::IndeterminateTxidDropped => &INDETERMINATE_TXID_DROPPED,
            Reverse::TombstonePresenceOnly => &TOMBSTONE_PRESENCE_ONLY,
            Reverse::SeqFloorUnchecked => &SEQ_FLOOR_UNCHECKED,
            Reverse::SeqCountEqualityShortcut => &SEQ_COUNT_EQUALITY,
            Reverse::StatusTxidIncoherenceAccepted => &STATUS_TXID_INCOHERENT,
            Reverse::CliReaderCoherenceSkipped => &CLI_READER_COHERENCE_SKIPPED,
            Reverse::CleanupCoherenceSkipped => &CLEANUP_COHERENCE_SKIPPED,
            Reverse::SweepCoherenceSkipped => &SWEEP_COHERENCE_SKIPPED,
            Reverse::SeqNameIndexDisabled => &SEQ_NAME_INDEX_DISABLED,
            Reverse::SeqMarkerWriteSkipped => &SEQ_MARKER_WRITE_SKIPPED,
        }
    }

    pub(super) fn tombstone_gate_removed() -> bool {
        TOMBSTONE_GATE.with(|c| c.get())
    }
    pub(super) fn spent_depth_removed() -> bool {
        SPENT_DEPTH.with(|c| c.get())
    }
    pub(super) fn validated_result_read_removed() -> bool {
        VALIDATED_RESULT_READ.with(|c| c.get())
    }
    pub(super) fn established_deletion_removed() -> bool {
        ESTABLISHED_DELETION.with(|c| c.get())
    }
    pub(super) fn block_identity_removed() -> bool {
        BLOCK_IDENTITY.with(|c| c.get())
    }
    pub(super) fn index_failure_discarded() -> bool {
        INDEX_FAILURE.with(|c| c.get())
    }
    pub(super) fn binding_repair_removed() -> bool {
        BINDING_REPAIR.with(|c| c.get())
    }
    pub(super) fn tombstone_validation_removed() -> bool {
        TOMBSTONE_VALIDATION.with(|c| c.get())
    }
    pub(super) fn tombstone_precedence_removed() -> bool {
        TOMBSTONE_PRECEDENCE.with(|c| c.get())
    }
    pub(super) fn op_deletion_check_removed() -> bool {
        OP_DELETION_CHECK.with(|c| c.get())
    }
    pub(super) fn record_agreement_removed() -> bool {
        RECORD_AGREEMENT.with(|c| c.get())
    }
    pub(super) fn retirement_ordering_reversed() -> bool {
        RETIREMENT_ORDERING.with(|c| c.get())
    }
    pub(super) fn signing_evidence_gate_removed() -> bool {
        SIGNING_EVIDENCE_GATE.with(|c| c.get())
    }
    pub(super) fn result_status_evidence_restored() -> bool {
        RESULT_STATUS_EVIDENCE.with(|c| c.get())
    }
    pub(super) fn expiry_wording_unconditional() -> bool {
        EXPIRY_WORDING.with(|c| c.get())
    }
    pub(super) fn readmission_agreement_removed() -> bool {
        READMISSION_AGREEMENT.with(|c| c.get())
    }
    pub(super) fn tombstone_seq_cache_disabled() -> bool {
        TOMBSTONE_SEQ_CACHE.with(|c| c.get())
    }
    pub(super) fn failed_bypasses_agreement() -> bool {
        FAILED_BYPASSES_AGREEMENT.with(|c| c.get())
    }
    pub(super) fn indeterminate_txid_dropped() -> bool {
        INDETERMINATE_TXID_DROPPED.with(|c| c.get())
    }
    pub(super) fn tombstone_presence_only() -> bool {
        TOMBSTONE_PRESENCE_ONLY.with(|c| c.get())
    }
    pub(super) fn seq_floor_unchecked() -> bool {
        SEQ_FLOOR_UNCHECKED.with(|c| c.get())
    }
    pub(super) fn seq_count_equality_shortcut() -> bool {
        SEQ_COUNT_EQUALITY.with(|c| c.get())
    }
    pub(super) fn status_txid_incoherence_accepted() -> bool {
        STATUS_TXID_INCOHERENT.with(|c| c.get())
    }
    pub(super) fn cli_reader_coherence_skipped() -> bool {
        CLI_READER_COHERENCE_SKIPPED.with(|c| c.get())
    }
    pub(super) fn cleanup_coherence_skipped() -> bool {
        CLEANUP_COHERENCE_SKIPPED.with(|c| c.get())
    }
    pub(super) fn sweep_coherence_skipped() -> bool {
        SWEEP_COHERENCE_SKIPPED.with(|c| c.get())
    }
    pub(super) fn seq_name_index_disabled() -> bool {
        SEQ_NAME_INDEX_DISABLED.with(|c| c.get())
    }
    pub(super) fn seq_marker_write_skipped() -> bool {
        SEQ_MARKER_WRITE_SKIPPED.with(|c| c.get())
    }
}

/// Outside a test build there are no mutations: every one of these is the
/// constant `false` and the branch it guards is removed.
#[cfg(not(test))]
mod mutations {
    #[inline(always)]
    pub(super) fn tombstone_gate_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn spent_depth_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn validated_result_read_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn established_deletion_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn block_identity_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn index_failure_discarded() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn binding_repair_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn tombstone_validation_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn tombstone_precedence_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn op_deletion_check_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn record_agreement_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn retirement_ordering_reversed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn signing_evidence_gate_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn result_status_evidence_restored() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn expiry_wording_unconditional() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn readmission_agreement_removed() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn tombstone_seq_cache_disabled() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn failed_bypasses_agreement() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn indeterminate_txid_dropped() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn tombstone_presence_only() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn seq_floor_unchecked() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn seq_count_equality_shortcut() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn status_txid_incoherence_accepted() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn cli_reader_coherence_skipped() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn cleanup_coherence_skipped() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn sweep_coherence_skipped() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn seq_name_index_disabled() -> bool {
        false
    }
    #[inline(always)]
    pub(super) fn seq_marker_write_skipped() -> bool {
        false
    }
}

/// AN INJECTED TRANSACTION-INDEX REFRESH FAILURE. CYCLE 22, PRIORITY 2
/// requirement 1, and the required test "transaction index refresh failure".
///
/// `Node::index_once` fails in production on a poisoned chain lock or an
/// explorer error from `sync_to_chain`. Neither is reachable from a test
/// without damaging the node under test in ways that would make everything
/// else it reports worthless, so the failure is injected at the one function
/// whose error the corrected code now acts on.
///
/// Thread-local and guard-scoped, like [`mutations`], so a panicking
/// assertion cannot leave it armed for the next test on this thread.
#[cfg(test)]
pub(crate) mod index_faults {
    use std::cell::Cell;

    thread_local! {
        static ARMED: Cell<bool> = const { Cell::new(false) };
    }

    pub(crate) fn arm() -> Armed {
        ARMED.with(|c| c.set(true));
        Armed
    }

    pub(crate) struct Armed;

    impl Drop for Armed {
        fn drop(&mut self) {
            ARMED.with(|c| c.set(false));
        }
    }

    pub(crate) fn armed() -> bool {
        ARMED.with(|c| c.get())
    }
}

/// TEST-ONLY WINDOWS ONTO THE TWO CLASSIFIERS PRIORITY 2 CORRECTS.
///
/// The fixtures that build a funded node, mine, and reorganize live in
/// `econ_node::tests`, which is a SIBLING of this module and therefore cannot
/// see its private methods. Rather than move the fixtures or widen the
/// methods themselves, these two wrappers exist for the duration of a test
/// build and name exactly what they expose.
#[cfg(test)]
impl Node {
    pub(crate) fn on_chain_for_tests(&self, tx: &Transaction) -> Result<OnChain, NodeError> {
        self.on_chain(tx)
    }

    pub(crate) fn was_ever_confirmed_for_tests(&self, txid: &[u8; 32]) -> OnChain {
        self.was_ever_confirmed(txid)
    }

    /// Whether `state` would let `prune_send_dir` drop a journal at `tip`.
    /// The predicate is on [`OnChain`], which is private to this module.
    pub(crate) fn settles_the_journal_for_tests(state: &OnChain, tip: u64) -> bool {
        state.settles_the_journal(tip)
    }
}

/// The armed interruption boundary, and nothing at all outside a test build.
#[cfg(test)]
fn crash_point(point: &str) {
    crash_points::maybe_block(point)
}

/// Outside a test build there are no boundaries: [`crash_points`] is not
/// compiled, and this is what the six call sites become.
#[cfg(not(test))]
fn crash_point(_point: &str) {}

/// TEST-ONLY: make an EXISTENCE CHECK fail, so "is it there?" answers
/// "that could not be established".
///
/// ============ WHY THIS EXISTS. CYCLE 21, PRIORITY 3. ============
///
/// [`commit_faults`] makes a *publication* fail. Nothing made a *lookup*
/// fail, and that is precisely the gap the Cycle 20 independent review
/// found: [`Queue::holds`] folds "it is absent" and "I could not tell"
/// into one `false`, and the call site that decides whether a signed
/// transaction may be planned a second time used it. The directive
/// requires "fault-injection tests for lookup failures", and that is
/// unreachable from a test without a seam, which is the same reason the
/// discarded publication outcome survived cycle 19.
///
/// ARMED BY LEAF SUFFIX, not globally. One round performs several
/// existence checks on different kinds; failing all of them would test a
/// node whose send directory has vanished, which is a different and much
/// less interesting fault than a single unreadable name. A test arms
/// `".signed"` and leaves the rest of the round working.
///
/// PERSISTENT UNTIL CLEARED, unlike a commit fault, which is consumed.
/// The condition under test is a name this node cannot interrogate, not
/// one interrogation that went wrong, and a one-shot arm would be
/// absorbed by whichever lookup happened to run first.
///
/// THREAD-LOCAL for the reason given on [`signing_reached`], and
/// `#[cfg(test)]` so it is in no shipped binary -- which `sd623`
/// MEASURES rather than trusts.
#[cfg(test)]
pub(super) mod lookup_faults {
    use std::cell::RefCell;

    thread_local! {
        static ARMED: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    /// Make every existence check for a leaf ending in `suffix` report
    /// failure on this thread, until [`clear`].
    pub(crate) fn arm(suffix: &str) {
        ARMED.with(|c| *c.borrow_mut() = Some(suffix.to_string()));
    }

    /// Disarm. Belt and braces, as for a commit fault.
    pub(crate) fn clear() {
        ARMED.with(|c| *c.borrow_mut() = None);
    }

    /// Is a lookup of `leaf` armed to fail on this thread?
    pub(crate) fn armed_for(leaf: &std::ffi::OsStr) -> bool {
        let Some(name) = leaf.to_str() else {
            return false;
        };
        ARMED.with(|c| {
            c.borrow()
                .as_deref()
                .is_some_and(|suffix| name.ends_with(suffix))
        })
    }

    /// The error an armed lookup reports. Deliberately recognisable, and a
    /// needle `sd623` looks for.
    pub(crate) fn error() -> std::io::Error {
        std::io::Error::other("INJECTED-LOOKUP-FAULT: existence could not be established")
    }
}

/// TEST-ONLY: REPLACE `{id}.tomb` ON DISK IN THE WINDOW BETWEEN THE
/// PUBLICATION AND THE READBACK.
///
/// ============ WHY THIS EXISTS. CYCLE 25, PRIORITY 3. ============
///
/// The directive requires that "substituted, corrupted, unreadable and
/// conflicting" tombstones all come out UNRESOLVED, and that a mutation
/// control replacing exact-content verification with mere `Present` be shown
/// to be detected. Three of those four states a test can set up by hand
/// before the round starts, because the publication path opens the occupant
/// and refuses. SUBSTITUTED IS THE ONE IT CANNOT: it means a record that was
/// correct when `tombstone_operation` committed it and is wrong when the
/// caller reads it, and those two moments are consecutive statements inside
/// one function. No fixture that only arranges files beforehand can reach
/// between them -- the same reason `lookup_faults` and `commit_faults` exist.
///
/// WHAT IT ACTUALLY DOES, STATED PLAINLY SO NO TEST CAN CLAIM MORE. It writes
/// the test's bytes to the test's path with `std::fs::write`. That is a real
/// substitution landing on the real file at a controlled instant, and the
/// read that follows is the SHIPPING read: `read_tombstone`, the shipping
/// comparison, the shipping message. Nothing here changes which code path
/// exists or what it concludes.
///
/// WHAT IT IS NOT. It is not another process racing this one. A real
/// adversary could substitute at any instant, including after the readback;
/// Priority 1's requirement for a recheck immediately before use is the
/// answer to that, and it lives in the build-provenance consumer, not here.
/// This seam measures one thing: that the readback COMPARES rather than
/// counts.
///
/// ARMED BY ID AND CONSUMED, so a substitution meant for the operation under
/// test cannot fire on a filler id or on a second round, and a test that
/// forgets to clear one cannot reach into another. PER THREAD, for the reason
/// given on `commit_faults`. `INJECTED-TOMB-SUBSTITUTION` is its needle and
/// `sd623` measures its absence from every shipped binary.
#[cfg(test)]
pub(super) mod tomb_faults {
    use std::cell::RefCell;
    use std::path::PathBuf;

    thread_local! {
        static SUBSTITUTE: RefCell<Option<(String, PathBuf, Vec<u8>)>> =
            const { RefCell::new(None) };
    }

    /// When the readback for `id` next runs on this thread, write `bytes`
    /// over `path` first. One shot.
    pub(crate) fn arm(id: &str, path: PathBuf, bytes: Vec<u8>) {
        SUBSTITUTE.with(|c| *c.borrow_mut() = Some((id.to_string(), path, bytes)));
    }

    /// Disarm.
    pub(crate) fn clear() {
        SUBSTITUTE.with(|c| *c.borrow_mut() = None);
    }

    /// Fire if one is armed FOR THIS ID, and report whether it did. The
    /// needle below is the string `sd623` searches for.
    pub(super) fn maybe_substitute(id: &str) -> bool {
        let taken = SUBSTITUTE.with(|c| {
            let hit = c.borrow().as_ref().is_some_and(|(armed, _, _)| armed == id);
            if hit { c.borrow_mut().take() } else { None }
        });
        match taken {
            None => false,
            Some((_, path, bytes)) => {
                // INJECTED-TOMB-SUBSTITUTION
                std::fs::write(&path, &bytes).expect(
                    "INJECTED-TOMB-SUBSTITUTION could not be written, so the test that \
                     armed it would measure an un-substituted readback and pass for the \
                     wrong reason",
                );
                true
            }
        }
    }
}

/// TEST-ONLY: make the COMMIT POINT of a publication fail in a chosen way.
///
/// ============ WHY THIS EXISTS. CYCLE 19, PRIORITY 1. ============
///
/// The directive asks for "adversarial tests for uncertain publication,
/// failed cleanup, process interruption, and restart reconciliation", and the
/// cycle-18 review says of the test that was there: "SD617 does not exercise
/// an indeterminate outcome or cleanup failure."
///
/// It could not. `Published::Indeterminate` is produced when a rename reports
/// failure AND the object's whereabouts cannot be established -- two kernel
/// operations failing in one order, which no fixture can arrange by owning
/// files and directories. Cycle 18 therefore shipped a three-outcome type
/// whose third outcome no test had ever seen taken, and the cycle-18 review
/// found a defect on exactly that path: the probe compared only a leaf name,
/// so an object moved to another directory under the destination's name read
/// as `Committed`. A refusal no test can reach is a refusal nobody has
/// checked.
///
/// WHAT IT DOES NOT DO. It never changes which code path exists. Each arm
/// replaces the RESULT of one of three operations -- the rename, the path
/// probe, the sweep -- and everything downstream of them is the shipping
/// code, reached in the shipping order: the same comparison against the same
/// two measured paths, the same sweep, the same message.
///
/// ONE PUBLICATION, ONCE. [`take`] consumes the fault, so a fault armed for a
/// journal cannot leak into the answer written after it, and a test that
/// forgets to clear one cannot reach into another.
///
/// PER THREAD. A `thread_local`, not a global: the suite runs one thread per
/// logical CPU, and a global would make these tests perturb unrelated ones.
///
/// AND IT IS NOT IN ANY SHIPPED BINARY. `#[cfg(all(windows, test))]`, like
/// [`signing_reached`] -- and `sd623` MEASURES its absence from the release
/// executable rather than trusting the attribute, because cycle 9 found a
/// guard that only checked root files and cycle 17 measured `hard_link` out
/// of the release binary for the same reason.
#[cfg(all(windows, test))]
pub(super) mod commit_faults {
    use std::cell::{Cell, RefCell};

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(crate) enum Fault {
        /// Publish normally.
        None,
        /// The rename REALLY HAPPENS and then reports failure.
        ///
        /// The case the three-outcome type was built for and the one no
        /// fixture could produce: the destination name is taken by this
        /// call, and the call said it was not. The probe then finds the
        /// object at the destination, and the publication must be reported
        /// `Committed`.
        RenameSucceedsButReportsFailure,
        /// The rename fails and the object really is still at its staging
        /// name, so the probe finds it there: `NotCommitted`.
        RenameFails,
        /// The rename fails AND the object's own path cannot be read, so
        /// nothing is known about the destination: `Indeterminate`.
        RenameFailsProbeBlind,
        /// The rename fails AND the object is reported at a THIRD location --
        /// neither the destination nor where it was staged.
        ///
        /// `Indeterminate`, and this is the arm that fails against cycle 18:
        /// it reported `NotCommitted` and DELETED the object.
        RenameFailsObjectElsewhere,
        /// The rename fails, the object is at its staging name, and the sweep
        /// that would remove it FAILS: `NotCommitted`, and the message must
        /// say the staged object is still there rather than claim cleanup.
        RenameFailsSweepFails,
        /// The rename runs for real -- a collision, say -- and only the sweep
        /// fails. The failed-cleanup case on a genuine kernel refusal.
        SweepFails,
    }

    thread_local! {
        static FAULT: Cell<Fault> = const { Cell::new(Fault::None) };
        /// Publications to let through BEFORE the armed fault applies.
        ///
        /// CYCLE 20. Needed because the thing cycle 20 must test is the
        /// SECOND publication of an operation: `journal_and_submit` publishes
        /// the journal and then the reply, and a fault that is consumed by
        /// the next publication can only ever reach the journal. Without
        /// this, the reply-publication failure on the submit path is not
        /// reachable from a test at all -- and that unreachability is part of
        /// why cycle 19 shipped the discarded outcome.
        static SKIP: Cell<usize> = const { Cell::new(0) };
        /// The leaf kind a kind-armed fault is waiting for, as ".signed",
        /// ".result" and so on. `None` means the arm is positional.
        static KIND: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    /// Arm the next publication ON THIS THREAD.
    pub(crate) fn set(f: Fault) {
        set_after(0, f);
    }

    /// Arm the publication `skip` publications from now, on this thread.
    ///
    /// `set_after(0, f)` is exactly `set(f)`, so every existing caller keeps
    /// its behaviour.
    pub(crate) fn set_after(skip: usize, f: Fault) {
        SKIP.with(|c| c.set(skip));
        FAULT.with(|c| c.set(f));
    }

    /// Arm the next publication OF A NAMED KIND, whatever is published before
    /// it. `kind` is a leaf kind as [`leaf_for`] spells it -- "signed",
    /// "result", "request", "op".
    ///
    /// CYCLE 21, AND IT WAS ADDED BECAUSE THE POSITIONAL ARMS SILENTLY
    /// MISFIRED FIVE TIMES IN ONE CYCLE.
    ///
    /// `set` arms the NEXT publication and `set_after(n, ..)` the one n
    /// publications later, so every such arm encodes a COUNT of the
    /// publications `handle_request` performs before the one under test.
    /// Cycle 21 inserted one -- the `{id}.op` operation record, which must be
    /// durable before anything is planned -- and five tests that had been
    /// passing for two cycles went on arming faults for a publication that
    /// was no longer the one they named in their own comments. sq708 aimed at
    /// the journal and hit the operation record; sq712, sq713, sq715 and
    /// sq721 aimed at the reply and hit the journal. Each then measured a
    /// state it was not written to measure.
    ///
    /// THE FAILURE MODE THAT MATTERS IS NOT THE ONE THAT HAPPENED. Those five
    /// failed loudly, which is lucky. A count that drifts onto a DIFFERENT
    /// publication whose fault produces the expected-looking outcome would
    /// have passed while testing nothing -- and a test that passes for the
    /// wrong reason is this project's most expensive recurring defect.
    ///
    /// A kind-armed fault cannot hit the wrong publication. It can only fail
    /// to fire at all, and that is the safe direction here: every caller
    /// asserts an outcome that CANNOT arise without the fault, so a
    /// non-firing arm fails its test rather than passing it. `sd626` proves
    /// both halves -- that it fires on the named kind and that it does not
    /// fire on any other.
    pub(crate) fn set_for(kind: &str, f: Fault) {
        KIND.with(|c| *c.borrow_mut() = Some(format!(".{kind}")));
        SKIP.with(|c| c.set(0));
        FAULT.with(|c| c.set(f));
    }

    /// Arm the publication `skip` publications OF THIS KIND from now.
    ///
    /// CYCLE 23, PRIORITY 1, AND IT EXISTS BECAUSE THE DEFECT UNDER TEST IS
    /// REACHABLE ONLY AT THE SECOND `.op` PUBLICATION OF ONE ROUND.
    /// `handle_request` publishes `{id}.op` twice: the acceptance record
    /// before anything is planned, and the transaction binding after the
    /// journal is durable. `set_for` fires on the first, which is not the
    /// write the supplied Cycle 22 finding is about.
    ///
    /// WHY NOT `set_after`, WHICH ALREADY COUNTS. Because it counts
    /// publications of EVERY kind, and the count between those two `.op`
    /// writes includes the journal and depends on the path taken -- exactly
    /// the brittleness that made five positional arms misfire in Cycle 21 and
    /// that `set_for` was added to end. This arm cannot hit a publication of
    /// another kind at all; it can only fail to fire, and every caller
    /// asserts an outcome that cannot arise without the fault.
    pub(crate) fn set_for_after(skip: usize, kind: &str, f: Fault) {
        KIND.with(|c| *c.borrow_mut() = Some(format!(".{kind}")));
        SKIP.with(|c| c.set(skip));
        FAULT.with(|c| c.set(f));
    }

    /// Disarm everything. Belt and braces for a test that arms a fault its
    /// operation never reaches: thread-locals are per test thread, but a
    /// leftover arm is the kind of thing that turns into a mystery later.
    pub(crate) fn clear() {
        SKIP.with(|c| c.set(0));
        FAULT.with(|c| c.set(Fault::None));
        KIND.with(|c| *c.borrow_mut() = None);
    }

    /// Consume the armed fault, leaving nothing armed.
    ///
    /// `leaf` is the DESTINATION name of the publication about to be staged,
    /// which is what a kind-armed fault matches on. An unmatched publication
    /// is left completely alone: the arm is not consumed and its skip count
    /// is not decremented, so it is still waiting when its own kind arrives.
    pub(crate) fn take_for(leaf: &std::ffi::OsStr) -> Fault {
        let armed_kind = KIND.with(|c| c.borrow().clone());
        if let Some(suffix) = armed_kind {
            match leaf.to_str() {
                Some(name) if name.ends_with(&suffix) => {}
                // NOT THIS PUBLICATION. Returning `None` without touching the
                // arm is the whole point: the fault waits for its kind.
                _ => return Fault::None,
            }
            // THE RIGHT KIND, BUT PERHAPS NOT YET THE RIGHT ONE OF THEM.
            // CYCLE 23: a kind-armed fault may carry a skip count, for the
            // case where one round publishes the same kind more than once.
            // The arm is NOT consumed while it is skipping, so it is still
            // waiting when its own occurrence arrives.
            let skipping = SKIP.with(|c| c.get());
            if skipping > 0 {
                SKIP.with(|c| c.set(skipping - 1));
                return Fault::None;
            }
            KIND.with(|c| *c.borrow_mut() = None);
            return FAULT.with(|c| c.replace(Fault::None));
        }
        let skipping = SKIP.with(|c| c.get());
        if skipping > 0 {
            SKIP.with(|c| c.set(skipping - 1));
            return Fault::None;
        }
        FAULT.with(|c| c.replace(Fault::None))
    }

    /// The error a faulted operation reports. Deliberately recognisable, and
    /// the needle `sd623` looks for.
    pub(crate) fn error(what: &str) -> std::io::Error {
        std::io::Error::other(format!("INJECTED-COMMIT-FAULT: {what}"))
    }
}

/// The fault armed for the next publication; `()` in every non-test build.
#[cfg(all(windows, test))]
type CommitFault = commit_faults::Fault;
/// The fault armed for the next publication; `()` in every non-test build.
#[cfg(all(windows, not(test)))]
type CommitFault = ();

#[cfg(all(windows, test))]
fn armed_commit_fault(leaf: &std::ffi::OsStr) -> CommitFault {
    commit_faults::take_for(leaf)
}
#[cfg(all(windows, not(test)))]
fn armed_commit_fault(_leaf: &std::ffi::OsStr) -> CommitFault {}

/// The rename at the commit point.
#[cfg(all(windows, not(test)))]
fn commit_rename(
    staged: &std::fs::File,
    leaf: &std::ffi::OsStr,
    replace: bool,
    _fault: CommitFault,
) -> io::Result<()> {
    crate::win_nt::rename_in_own_dir(staged, leaf, replace)
}

#[cfg(all(windows, test))]
fn commit_rename(
    staged: &std::fs::File,
    leaf: &std::ffi::OsStr,
    replace: bool,
    fault: CommitFault,
) -> io::Result<()> {
    use commit_faults::Fault as F;
    match fault {
        // The rename is performed and then reported as having failed.
        F::RenameSucceedsButReportsFailure => {
            crate::win_nt::rename_in_own_dir(staged, leaf, replace)?;
            Err(commit_faults::error(
                "the rename took effect and then reported failure",
            ))
        }
        F::RenameFails
        | F::RenameFailsProbeBlind
        | F::RenameFailsObjectElsewhere
        | F::RenameFailsSweepFails => Err(commit_faults::error("the rename was made to fail")),
        F::None | F::SweepFails => crate::win_nt::rename_in_own_dir(staged, leaf, replace),
    }
}

/// Read an open object's own path.
#[cfg(all(windows, not(test)))]
fn probe_final_path(
    staged: &std::fs::File,
    _fault: CommitFault,
    _staged_at: &Path,
) -> io::Result<std::path::PathBuf> {
    crate::win_private::final_path_of(staged)
}

#[cfg(all(windows, test))]
fn probe_final_path(
    staged: &std::fs::File,
    fault: CommitFault,
    staged_at: &Path,
) -> io::Result<std::path::PathBuf> {
    use commit_faults::Fault as F;
    match fault {
        F::RenameFailsProbeBlind => Err(commit_faults::error(
            "the object's current name could not be read",
        )),
        // A third place: same volume, a name this function never asked for.
        F::RenameFailsObjectElsewhere => {
            Ok(staged_at.with_file_name("a-name-this-call-never-asked-for.tmp"))
        }
        _ => crate::win_private::final_path_of(staged),
    }
}

/// Remove a staged object through its own handle.
#[cfg(all(windows, not(test)))]
fn sweep_delete(staged: &std::fs::File, _fault: CommitFault) -> io::Result<()> {
    crate::win_nt::delete_by_handle(staged)
}

#[cfg(all(windows, test))]
fn sweep_delete(staged: &std::fs::File, fault: CommitFault) -> io::Result<()> {
    use commit_faults::Fault as F;
    match fault {
        F::SweepFails | F::RenameFailsSweepFails => {
            Err(commit_faults::error("the sweep was made to fail"))
        }
        _ => crate::win_nt::delete_by_handle(staged),
    }
}

// ---------------------------------------------------------------------------
// Parsing and validation shared by the CLI and the node
// ---------------------------------------------------------------------------

/// Whether `s` is a request id: exactly 32 lowercase hex digits.
pub fn is_request_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A fresh request id: 128 bits from the operating system's generator.
pub fn new_request_id() -> String {
    use rand_core::{OsRng, RngCore};
    let mut bytes = [0u8; 16];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Parse a decimal VLTR amount exactly into Stardust, refusing zero.
pub fn parse_amount(text: &str) -> Result<u64, Refusal> {
    match parse_vltr(text) {
        Some(0) => Err((
            SendErrorClass::InvalidAmount,
            "the amount must be greater than zero".to_string(),
        )),
        Some(v) => Ok(v),
        None => Err((
            SendErrorClass::InvalidAmount,
            "not a VLTR amount: digits with at most 8 decimal places, no sign, in range"
                .to_string(),
        )),
    }
}

/// Parse an explicit fee in VLTR, refusing anything above the safety cap.
pub fn parse_fee(text: &str) -> Result<u64, Refusal> {
    let fee = parse_vltr(text).ok_or((
        SendErrorClass::InvalidAmount,
        "not a VLTR fee: digits with at most 8 decimal places, no sign, in range".to_string(),
    ))?;
    check_fee_cap(fee)?;
    Ok(fee)
}

fn check_fee_cap(fee: u64) -> Result<(), Refusal> {
    if fee > MAX_EXPLICIT_FEE_STARDUST {
        return Err((
            SendErrorClass::FeeTooHigh,
            format!(
                "an explicit fee of {} VLTR is above the {} VLTR safety cap",
                format_vltr(fee),
                format_vltr(MAX_EXPLICIT_FEE_STARDUST)
            ),
        ));
    }
    Ok(())
}

/// Parse a request file's bytes: the version first, so a future schema is
/// refused as a version and not as an unknown field; then strictly.
pub fn parse_request(bytes: &[u8]) -> Result<SendRequestFile, Refusal> {
    if bytes.len() as u64 > MAX_REQUEST_BYTES {
        return Err((
            SendErrorClass::OversizedRequest,
            format!("the request is larger than {MAX_REQUEST_BYTES} bytes"),
        ));
    }
    let malformed = |why: String| (SendErrorClass::MalformedRequest, why);
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| malformed(format!("not JSON: {e}")))?;
    match value.get("version").and_then(|v| v.as_u64()) {
        Some(v) if v == SEND_VERSION as u64 => {}
        Some(v) => {
            return Err((
                SendErrorClass::UnsupportedVersion,
                format!("request version {v}; this build reads version {SEND_VERSION}"),
            ));
        }
        None => return Err(malformed("no numeric `version`".to_string())),
    }
    let request: SendRequestFile =
        serde_json::from_value(value).map_err(|e| malformed(format!("{e}")))?;
    if !is_request_id(&request.id) {
        return Err(malformed(
            "the id is not 32 lowercase hex digits".to_string(),
        ));
    }
    Ok(request)
}

/// What a wallet refusal means for the operator. Details carry amounts and
/// reasons, never key material.
pub fn classify_wallet_error(e: &WalletError) -> Refusal {
    use SendErrorClass as C;
    match e {
        WalletError::InvalidAddress(AddressError::WrongNetwork { .. })
        | WalletError::WrongNetwork { .. } => (C::WrongNetwork, display(e)),
        WalletError::InvalidAddress(a) => (C::InvalidAddress, a.to_string()),
        WalletError::ChecksumMismatch => (C::InvalidAddress, "address checksum mismatch".into()),
        WalletError::InsufficientFunds {
            required,
            available,
        } => (
            C::InsufficientFunds,
            format!(
                "needed {} VLTR including the fee, spendable {} VLTR",
                format_vltr(*required),
                format_vltr(*available)
            ),
        ),
        WalletError::ImmatureFunds {
            required,
            available,
            immature,
        } => (
            C::ImmatureFunds,
            format!(
                "needed {} VLTR including the fee, spendable {} VLTR; {} VLTR is coinbase \
                 still inside the maturity window",
                format_vltr(*required),
                format_vltr(*available),
                format_vltr(*immature)
            ),
        ),
        WalletError::FeeTooLow { fee, min } => (
            C::FeeTooLow,
            format!(
                "a fee of {} VLTR is below the minimum {} VLTR for this transaction's size",
                format_vltr(*fee),
                format_vltr(*min)
            ),
        ),
        WalletError::AmountOverflow => (C::InvalidAmount, "amount arithmetic overflowed".into()),
        WalletError::DustOutput { amount, min, .. } => (
            C::Dust,
            format!(
                "{} VLTR is below the smallest output the network accepts ({} VLTR)",
                format_vltr(*amount),
                format_vltr(*min)
            ),
        ),
        WalletError::NoOutputs => (C::InvalidAmount, "nothing to pay".into()),
        WalletError::TooManyInputs { needed, max } => (
            C::TooManyInputs,
            format!("the payment would need {needed} inputs; at most {max} are allowed"),
        ),
        WalletError::Locked => (C::WalletLocked, "the wallet is locked".into()),
        WalletError::MempoolRejected(m) => (C::MempoolRejected, format!("{m}")),
        // Storage, key, or self-check trouble: this node's problem, and the
        // variants can name key hashes, which are not the operator's concern here.
        _ => (
            C::Internal,
            "the wallet could not build this transaction; see the node's log".into(),
        ),
    }
}

fn display(e: &WalletError) -> String {
    match e {
        WalletError::WrongNetwork { expected, got } => {
            format!("address is for {got}, expected {expected}")
        }
        WalletError::InvalidAddress(a) => a.to_string(),
        other => format!("{other}"),
    }
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

/// The guidance a person gets for a [`SendStatus::Indeterminate`] answer,
/// chosen by the cause the answer itself records.
///
/// ===== WHY THIS IS IN THE LIBRARY AND NOT IN THE CLI. CYCLE 23 =====
///
/// It was in the CLI, as one unconditional paragraph written in cycle 19 for
/// the only cause that existed then: a signed transaction whose journal
/// write neither committed nor provably failed. That paragraph says, in
/// words, "The transaction was signed", "This node did NOT put it in its
/// mempool", and "the node ... will replace this answer with a final one".
///
/// CYCLE 23 ADDED A SECOND CAUSE, AND ALL THREE SENTENCES ARE FALSE OF IT.
/// `answer_retired` now returns `Indeterminate` with class
/// `operation-retired` when a tombstone holds no transaction id AND no proof
/// that none was signed. For that answer nothing is known to have been
/// signed, nothing is known about the mempool, and -- the actively dangerous
/// one -- NOTHING WILL RECONCILE IT, because the records that would have
/// been reconciled are the ones that were retired. Telling someone to wait
/// for a final answer that cannot arrive is worse than telling them nothing.
///
/// `econ_node_cli.rs` is a `[[bin]]`, so the mandatory `--lib` gate has never
/// covered one word of it. That is how a paragraph could become false and
/// stay false. The text lives here now, and `sq794` is the test.
///
/// The caller supplies `result_file` and `dir` as already-rendered strings so
/// that this function is pure and testable with no filesystem at all.
pub fn indeterminate_guidance(answer: &SendResultFile, result_file: &str, dir: &str) -> String {
    let txid = answer.txid.clone().unwrap_or_default();
    let detail = answer
        .error
        .as_ref()
        .map(|e| e.detail.clone())
        .unwrap_or_else(|| "no detail was recorded".to_string());
    let retired = answer
        .error
        .as_ref()
        .is_some_and(|e| e.class == SendErrorClass::OperationRetired.name());
    let how_to_check = if txid.is_empty() {
        String::new()
    } else {
        format!(
            " Whether that transaction reached the chain can be asked separately with \
             `veltris-node tx --dir {dir} --txid {txid}`."
        )
    };
    if retired {
        // THE RETIRED CAUSE. No claim about signing, no claim about the
        // mempool, and no instruction to wait for something that is not
        // coming.
        return format!(
            "THE OUTCOME OF THIS OPERATION ID IS NOT ESTABLISHED, AND THIS NODE CANNOT \
             ESTABLISH IT.\n\
             \n\
             This node accepted that operation id earlier and has since retired its \
             records. It holds no transaction id for it and has NOT measured that none \
             was signed, so it will not tell you nothing was spent -- and it will not \
             tell you something was, either. NOTHING WAS SIGNED NOW: this request was \
             refused, not executed.\n\
             \n\
             DO NOT EXPECT THIS TO RESOLVE ITSELF. The records that a later round would \
             have reconciled are the ones that were retired, so no amount of waiting \
             will replace this answer. The id stays barred.\n\
             \n\
             RECONCILE BEFORE YOU RESEND, AND RESENDING UNDER A NEW ID MAY PAY TWICE. \
             Check this node's own wallet history for a payment of this amount to this \
             destination around the time the operation was accepted, and check the chain \
             for it. Only once you have established that no such payment exists should a \
             new payment be made.{how_to_check}\n\
             \n\
             {detail}"
        );
    }
    // THE CYCLE-19 CAUSE, WORD FOR WORD AS IT WAS.
    format!(
        "The transaction was signed. This node did NOT put it in its mempool and did not \
         offer it to any peer, so nothing is known to have been spent -- but the record \
         of it may have been written, so \"nothing was sent\" is NOT what happened \
         either.\n\
         \n\
         DO NOT SEND THIS PAYMENT AGAIN UNDER A NEW ID YET. The node reconciles its \
         queue before it signs anything new, and it will replace this answer with a \
         final one. Let the node run, then read:\n\
         \n\
         \x20   {result_file}\n\
         \n\
         That file is the node's own answer for this request; a `status` of `submitted` \
         or `failed` there is final, and `indeterminate` means it has not reconciled \
         yet.{how_to_check}\n\
         \n\
         {detail}"
    )
}

/// The send directory of a data directory.
pub fn send_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(SEND_DIR)
}

///
/// TESTS ONLY, AS OF CYCLE 17. No shipped path builds a queue entry's name as
/// a PATH any more: the producer, the consumer, the readers and the sweeps
/// all address a leaf against a verified directory handle. What is left is
/// the tests' own need to PUT things in a queue -- a symlink, a directory, a
/// file another account owns, a legacy entry -- which is a hostile producer's
/// job and has to be done by name.
#[cfg(test)]
pub(super) fn file_for(dir: &Path, id: &str, kind: &str) -> PathBuf {
    dir.join(format!("{id}.{kind}"))
}

/// The same name as [`file_for`] produces, as the single component a
/// handle-relative open takes.
pub(super) fn leaf_for(id: &str, kind: &str) -> std::ffi::OsString {
    std::ffi::OsString::from(format!("{id}.{kind}"))
}

/// The suffix a quarantined entry is renamed to.
///
/// Chosen so that [`ids_of_kind`] cannot see it: it strips `.request`,
/// `.signed` or `.result` from the END of a name, and these names no longer
/// end in any of them. Nothing in this module looks for this suffix -- a
/// quarantined entry is for the operator to read and delete, and there is no
/// path by which the node consumes one again.
pub const QUARANTINE_SUFFIX: &str = ".unauthorized";

/// The kinds of entry that are an INSTRUCTION or an ANSWER.
///
/// In the retired queue these are what make a refusal necessary rather than
/// optional: an instruction a participant believes is pending, or a journal of
/// a transaction that may already be committed. Nothing is renamed or removed
/// on their account -- the name says what they ARE, not what is done to them.
const PENDING_KINDS: [&str; 3] = [".request", ".signed", ".result"];

/// Establish the trusted send queue, or refuse.
///
/// TWO STEPS, NEITHER OF WHICH REPAIRS ANYTHING. The retired queue is checked
/// and left exactly as it is; the trusted queue is CREATED private, or else
/// verified and refused. There is no ACL change anywhere on this path, which
/// is what closes the interval Codex named in cycle 15. See
/// [`refuse_if_legacy_queue_holds_entries`] and [`ensure_trusted_queue_object`].
pub fn ensure_send_dir(dir: &Path) -> io::Result<()> {
    // THE RETIRED QUEUE IS CHECKED FIRST, AND NOTHING IN IT IS TOUCHED.
    refuse_if_legacy_queue_holds_entries(dir, LEGACY_SEND_DIR, SEND_DIR)?;
    ensure_trusted_queue_object(dir)
}

/// Establish the trusted QUERY namespace, or refuse.
///
/// A SEPARATE ENTRY POINT, AND THE ASYMMETRY IS THE POINT.
///
/// Cycle 16 first called [`ensure_send_dir`] for this directory too, as cycle
/// 15 did -- and that was a defect of this cycle's own making, caught by five
/// failures in the authoritative library run. [`ensure_send_dir`] names its
/// retired generation with a constant, so applied to the query directory it
/// looked for pending work in `<data-dir>/send`: the WRONG NAMESPACE. A
/// `.request` waiting in the retired SEND queue would have refused an
/// unrelated `status` or `address` query, and named the send queue while
/// doing it. A namespace must name its own predecessor, so it is a parameter
/// now rather than a constant.
///
/// AND THE REFUSAL IS NOT COPIED ACROSS, DELIBERATELY. The send queue refuses
/// while its retired generation holds anything because a `.signed` entry is a
/// JOURNAL: discard one and a later request can spend the same coins twice.
/// THE QUERY NAMESPACE HAS NO JOURNAL. Its entries are a question and an
/// answer, both ephemeral, and nothing in it can be committed twice. A query
/// left in the retired directory is simply never answered: the asker's poll
/// times out, which is the honest outcome, and the next question is asked in
/// the new namespace with a new random id. Refusing to run the node over a
/// stale `status` request would be a cost with no safety bought by it.
///
/// What IS carried across is everything that matters: the directory is created
/// already protected or else verified from a handle and REFUSED, never
/// narrowed, never repaired, never emptied.
pub fn ensure_query_dir(dir: &Path) -> io::Result<()> {
    ensure_trusted_queue_object(dir)
}

/// Refuse while the cycle-15 queue still holds anything.
///
/// WHY REFUSE RATHER THAN IGNORE. The retired directory cannot be read -- that
/// is the whole point of retiring it -- but it cannot simply be left behind
/// either. A `.signed` entry is a JOURNAL: it records that a transaction was
/// built and may already be committed. Silently moving to a new queue while
/// one sits unread would drop that record, and a later request could then
/// spend the same coins a second time. A `.request` is an instruction a
/// participant believes is pending.
///
/// So the node stops and says exactly what is there. It does not rename,
/// delete, narrow or enumerate-for-use any of it. The operator reads the
/// directory and decides, which is the "explicit migration procedure" the
/// directive asks for in place of compatibility with unsafe legacy files.
///
/// AN ENUMERATION FAILURE IS A REFUSAL, NOT AN EMPTY DIRECTORY. Cycle 15's
/// quarantine ignored exactly this and Codex named it. "I could not look" and
/// "there is nothing there" are different answers and only one of them is
/// safe to act on.
fn refuse_if_legacy_queue_holds_entries(
    trusted: &Path,
    retired_name: &str,
    trusted_name: &str,
) -> io::Result<()> {
    let legacy = trusted.with_file_name(retired_name);
    if legacy == trusted || !is_real_dir(&legacy) {
        return Ok(());
    }
    let entries = fs::read_dir(&legacy).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "{} is present and could not be listed ({e}), so it cannot be shown to be \
                 empty of pending requests or journals. Refusing rather than assuming it is.",
                legacy.display()
            ),
        )
    })?;
    let mut found: Vec<String> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "{} could not be listed to the end ({e}), so what is still waiting in \
                     it cannot be established. Refusing rather than assuming.",
                    legacy.display()
                ),
            )
        })?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if PENDING_KINDS.iter().any(|k| name.ends_with(k)) {
            found.push(name.into_owned());
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    found.sort();
    let shown: Vec<&str> = found.iter().take(8).map(String::as_str).collect();
    Err(io::Error::other(format!(
        "the previous send queue at {} still holds {} entr{} that this build will not read: \
         {}{}. Nothing in it has been changed. A `.signed` entry is a journal of a \
         transaction that may already be committed, so it must not be discarded blindly. \
         Move the directory aside after checking it -- `{}` is where this build queues \
         requests now -- and start the node again.",
        legacy.display(),
        found.len(),
        if found.len() == 1 { "y" } else { "ies" },
        shown.join(", "),
        if found.len() > shown.len() {
            ", ..."
        } else {
            ""
        },
        trusted_name,
    )))
}

/// Get the trusted queue object: created ALREADY PROTECTED if it is absent,
/// and VERIFIED FROM A HANDLE either way. Never narrowed, never repaired.
fn ensure_trusted_queue_object(dir: &Path) -> io::Result<()> {
    match fs::symlink_metadata(dir) {
        // AN EXISTING DIRECTORY IS NOW CHECKED TOO, AND THAT IS THE BIGGER OF
        // THE TWO CORRECTIONS HERE.
        //
        // This arm used to return `Ok(())` outright, so the permissions were
        // only ever touched on the ONE call that created the directory. A
        // participant whose data directory predates this build, or whose first
        // narrowing failed, had an IPC directory that was never narrowed and
        // never would be -- which made the Cycle 13 hardening of this channel
        // protect a fresh installation and nothing else. Codex's finding was
        // that "that reply is only as trustworthy as the writable IPC
        // namespace", and an installation that already exists is exactly the
        // case that matters.
        Ok(m) if m.file_type().is_dir() => verify_queue_object(dir),
        Ok(_) => Err(io::Error::other(format!(
            "{} is not a directory (a symlink or a file); refusing to use it",
            dir.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => match create_dir_private_now(dir) {
            // A directory this call created is protected from the instant it
            // exists -- but "I just created it protected" is an assumption and
            // the readback is a fact, which is cycle 10's lesson and has been
            // needed in this file twice.
            Ok(()) => verify_queue_object(dir),
            // Another producer created it first. It is verified, NOT adopted:
            // if what is there does not meet the bar it is refused, and in
            // particular it is never narrowed into meeting it.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && is_real_dir(dir) => {
                verify_queue_object(dir)
            }
            // ATTRIBUTABLE. Until 2026-12-02 this returned the bare error, so
            // a failure here and a failure in the permission work below
            // arrived as the same `Access is denied. (os error 5)` and nothing
            // could tell them apart. That ambiguity cost a whole regression
            // run to diagnose.
            Err(e) => Err(io::Error::new(
                e.kind(),
                format!("{} could not be created: {e}", dir.display()),
            )),
        },
        Err(e) => Err(e),
    }
}

/// Create `dir` ALREADY PRIVATE, in one step, so there is no window in which
/// it exists and admits anyone else.
///
/// THIS CLOSES A RACE CYCLE 15 CREATED, found by
/// `many_senders_racing_to_create_the_send_directory_all_succeed` -- 16
/// threads queueing a request each into one fresh data directory, which
/// reported **1** request present out of 16.
///
/// The sequence that loses 15 requests: this function was `fs::create_dir`,
/// which creates a directory that INHERITS its parent's entries and is
/// therefore not protected. The thread that created it then narrowed it. Every
/// other thread found it already there, checked it, and -- while it was still
/// unprotected -- narrowed it too, and cycle 15's quarantine renamed
/// everything already inside a directory it had to narrow to
/// `*.unauthorized`. The requests the first threads had legitimately written
/// were "everything already inside".
///
/// THE QUARANTINE IS RIGHT AND THE WINDOW WAS WRONG. A request that was in a
/// directory which admitted other accounts genuinely cannot be attributed, and
/// `sq702` measures why. The defect was that this program OPENED that window
/// itself, by creating a directory in a state it would then refuse, and then
/// reasoned about requests written during the gap as though a stranger had
/// left them there.
///
/// So the directory is created protected in a single `CreateDirectoryW` with
/// an owner-only, `SE_DACL_PROTECTED` descriptor. There is no instant at which
/// it exists and is not private, so no legitimate writer can be caught by the
/// narrowing, and `narrow_and_quarantine` finds `AlreadyPrivate` and
/// quarantines nothing. It still RUNS, because "I just created it protected"
/// is an assumption and the readback is a fact -- cycle 10's lesson, which
/// this cycle has now needed twice.
#[cfg(windows)]
fn create_dir_private_now(dir: &Path) -> io::Result<()> {
    crate::win_private::create_private_dir(dir)
}

/// 0700 at creation, for the same reason: `create_dir` then `set_permissions`
/// leaves the directory group- and world-readable in between.
#[cfg(unix)]
fn create_dir_private_now(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(dir)
}

#[cfg(not(any(unix, windows)))]
fn create_dir_private_now(dir: &Path) -> io::Result<()> {
    fs::create_dir(dir)
}

/// Is this directory one a queue may live in -- AS IT STANDS, with nothing
/// repaired?
///
/// THE PRODUCER AND THE CONSUMER NOW ASK THE SAME QUESTION OF THE SAME
/// OBJECT. [`queue_boundary`] was written in cycle 15 as the consumer's check
/// precisely because `ensure_send_dir` could not be trusted to be one: it
/// REPAIRED. This is that same check, and the repair is gone, so the two sides
/// can no longer disagree about whether a queue is acceptable.
///
/// A directory that fails is REFUSED AND LEFT EXACTLY AS IT IS. Narrowing it
/// here is what cycle 15 did and what Codex found: it destroys the evidence
/// that it was ever wrong, and it does not take back the handles already
/// granted through it.
fn verify_queue_object(dir: &Path) -> io::Result<()> {
    queue_boundary(dir).map(|_| ()).map_err(|why| {
        io::Error::other(format!(
            "{} is not a queue this node can trust: {why}. It has NOT been repaired, \
             narrowed or emptied -- a directory does not become trustworthy because its \
             permissions were changed after the fact, and changing them would erase the \
             evidence of what it admitted. Nothing was read from it and nothing was \
             written to it.",
            dir.display()
        ))
    })
}

/// Is this directory one a reply may be TRUSTED from?
///
/// FIVE FACTS, AND CYCLE 13 CHECKED THREE OF THEM (Codex Cycle 13: "The fast
/// path does not establish owner or DACL protection"). The two that were
/// missing are not refinements:
///
///   * OWNER. An object's owner may rewrite its access-control list at any
///     time, whatever that list currently says. So "the DACL grants only me"
///     is not a property that HOLDS on a directory someone else owns -- it is
///     a snapshot, and the owner can change it between this check and the next
///     read. Every check in between would pass.
///   * PROTECTED. Without `SE_DACL_PROTECTED` the parent's inheritable entries
///     are re-applied the next time inheritance is propagated, so a directory
///     that is private now becomes whatever its parent says later, with
///     nothing in this program involved. `ObservedDir` has carried this bit
///     since cycle 13 for the backup directory's readback; the IPC path simply
///     did not read it.
///
/// Returns the reason on refusal, because every caller wants to say WHICH of
/// the five failed -- an operator told only "not private" has nowhere to go.
#[cfg(windows)]
fn ipc_dir_is_trustworthy(o: &crate::win_private::ObservedDir) -> Result<(), String> {
    if o.reparse {
        return Err(
            "it is a junction or symbolic link, so what it names can be changed \
                    by whoever controls the link"
                .to_string(),
        );
    }
    if !o.owner_is_caller {
        return Err(
            "it is owned by another account, which may rewrite its permissions at \
                    any time no matter what they say now"
                .to_string(),
        );
    }
    if !o.protected {
        return Err(
            "its permissions are not protected from its parent's, so they will be \
                    replaced by whatever the parent grants the next time inheritance is \
                    applied"
                .to_string(),
        );
    }
    if !o.foreign_grants.is_empty() {
        return Err(format!(
            "it grants access to {}",
            o.foreign_grants.join(", ")
        ));
    }
    if o.unclassified_aces != 0 {
        return Err(format!(
            "it carries {} access-control entries this build cannot classify, so what it \
             admits cannot be established",
            o.unclassified_aces
        ));
    }
    Ok(())
}

/// Is `dir` a place only this account may write to, AS THE OBJECT SAYS NOW --
/// with nothing repaired, nothing created and nothing written?
///
/// THE CONSUMER'S OWN CHECK, and it is deliberately not [`ensure_send_dir`]
/// (cycle 15, Codex Cycle 14 Priority 0A). Three differences, each on purpose:
///
///   * IT IS CALLED BY THE CONSUMER. `ensure_send_dir` is called by the
///     PRODUCERS -- `queue_request` and `query` -- and by nothing on the path
///     that signs. `process_send_requests` checked `is_real_dir` and read
///     every `*.request` it found. So the hardening of this channel protected
///     the side that writes requests and not the side that executes them.
///   * IT DOES NOT REPAIR. Requirement 4 of the directive: a directory does not
///     become trustworthy because its permissions were narrowed afterwards.
///     Narrowing is the producer's job and it is still done there; here a queue
///     that cannot be established is REFUSED, because repairing it and then
///     consuming what is already inside it is exactly the thing that must not
///     happen. The refusal names what to do.
///   * IT RETURNS THE HANDLE. `win_nt::open_dir` omits `FILE_SHARE_DELETE`, so
///     holding it for the round is a lease: the directory cannot be renamed or
///     removed while requests are being read out of it. That is the half of
///     requirement 7 that is about changing paths.
///
/// `Ok(None)` on a platform with no handle-relative mechanism means "there is
/// nothing to lease", never "nothing was checked": the Unix arm below checks
/// owner and mode, and no other platform is a participant platform.
#[cfg(windows)]
fn queue_boundary(dir: &Path) -> Result<Option<File>, String> {
    let user = crate::win_private::current_user()
        .map_err(|e| format!("this process's own account could not be read ({e})"))?;
    let handle = crate::win_nt::open_dir(dir)
        .map_err(|e| format!("it could not be opened as a directory ({e})"))?;
    let observed = crate::win_private::observe_dir_from_handle(&handle, &user)
        .map_err(|e| format!("its permissions could not be read from that handle ({e})"))?;
    ipc_dir_is_trustworthy(&observed)?;
    Ok(Some(handle))
}

#[cfg(unix)]
fn queue_boundary(dir: &Path) -> Result<Option<File>, String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let m = fs::symlink_metadata(dir).map_err(|e| format!("it could not be read ({e})"))?;
    if !m.file_type().is_dir() {
        return Err("it is not a directory".to_string());
    }
    // SAFETY: `geteuid` reads this process's own effective user and cannot fail.
    if m.uid() != unsafe { libc::geteuid() } {
        return Err("it is owned by another account, which may change its mode at any time                     no matter what it says now"
            .to_string());
    }
    let mode = m.permissions().mode() & 0o777;
    if mode & 0o022 != 0 {
        return Err(format!(
            "its mode is {mode:o}, which lets an account other than yours write into it"
        ));
    }
    Ok(None)
}

#[cfg(not(any(unix, windows)))]
fn queue_boundary(_dir: &Path) -> Result<Option<File>, String> {
    Err("this platform has no mechanism for establishing who may write to a directory, so          a queue in it cannot be shown to carry only your own requests"
        .to_string())
}

pub(super) fn is_real_dir(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_dir())
}

// `exists(path)` STOOD HERE AND IS GONE (cycle 17).
//
// It answered "is there something at this name", which is the question
// [`Queue::holds`] now answers about the OBJECT instead. Every caller it had
// -- the producer's duplicate check, the consumer's "already answered" and
// "already claimed" tests, the result pruner -- asked it about a name that
// had just been verified under a different resolution. It is deleted rather
// than left unused for the reason cycle 15 recorded about `win_nt::remove_in`:
// an unreachable, plausibly named function is the obvious thing for the next
// person to reach for, and the compiler's "never used" note is not a
// safeguard, it is a line that can be read past.

#[cfg(unix)]
fn restrict_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

#[cfg(unix)]
fn restrict_file(f: &File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    f.set_permissions(fs::Permissions::from_mode(0o600))
}

// THE WINDOWS `restrict_dir` IS GONE, and so is the fallback.
//
// Until 2026-12-02 the Windows one was a documented no-op: "Windows has no mode
// bits; the files inherit the profile ACL, as the wallet file does. Documented
// as a limitation rather than claimed." Codex's Cycle 12 review found the
// consequence -- a query directory inside a permissive data directory is
// writable by the accounts that directory admits, and the client trusted what
// it read there.
//
// The first fix was a one-line call to `win_private::set_dir_owner_only` from
// here. It was wrong twice over and the authoritative run caught it: it asked
// whether the CALL succeeded rather than what the OBJECT says, and it rewrote
// a DACL that in an ordinary profile is already correct.
//
// CYCLE 16 REMOVED THE JOB RATHER THAN RELOCATING IT. `set_dir_owner_only` is
// gone from the crate, and with it every way this code had of changing a
// directory's DACL. A queue is created private by `create_private_dir` or it
// is refused by `verify_queue_object`; nothing is narrowed after the fact,
// because narrowing re-propagates inheritance and erases the foreign ACEs that
// were the evidence it was meant to act on.

#[cfg(all(not(unix), any(not(windows), test)))]
fn restrict_file(_f: &File) -> io::Result<()> {
    Ok(())
}

/// Write `bytes` to `path` the way the wallet store writes a wallet: temporary
/// file, restrictive permissions, fsync, then into place, then the directory
/// fsynced. With `exclusive`, the final step is a hard link, which fails if
/// `path` already exists — an atomic "create new".
///
/// NOT COMPILED INTO A WINDOWS RELEASE AT ALL (cycle 17, Priority 1: "Do not
/// silently fall back to hard_link or unsafe pathname operations").
///
/// The directive asks for no fallback. A function that is still in the binary
/// is a fallback somebody can reach, and this module has now twice found code
/// that was believed unreachable and was not -- cycle 12's experimental
/// admission ingress, reachable in the shipped client through a feature the
/// release was built with, and cycle 15's `win_nt::remove_in`. So the gate is
/// not a comment and not a `cfg` the release turns on: on Windows this
/// function exists only in a TEST build, and `cargo check` on the release
/// feature set is what proves the participant binary contains no `hard_link`
/// and no pathname placement in the send or query namespaces.
///
/// Elsewhere it is still the placement: `Queue`'s non-Windows arms call it,
/// because there is no `openat`-style primitive in `std` to bind them to.
#[cfg(any(not(windows), test))]
pub(super) fn write_atomic(path: &Path, bytes: &[u8], exclusive: bool) -> io::Result<()> {
    // SD610, CORRECTED 2026-12-25: THE STAGING NAME WAS SHARED, AND THE FIRST
    // THING THIS FUNCTION DID WAS DELETE WHATEVER WAS AT IT.
    //
    // It staged at `<destination>.tmp` and opened with `let _ =
    // fs::remove_file(&tmp)`. Two producers of ONE request id therefore met at
    // the temporary as well as at the destination, and the later arrival's
    // unconditional remove took the earlier one's staged file out from under
    // it. `sd610` plants twelve of them: on Linux it measured ZERO
    // publications where exactly one is required -- eleven `hard_link`
    // failures reporting `source: absent` about a file this function had just
    // created, plus one bare `AlreadyExists` from `create_new` losing the race
    // on the TEMPORARY rather than on the destination.
    //
    // THE DESIGN WAS ALREADY WRITTEN DOWN AND ONLY HALF-APPLIED. [`staging_leaf`]
    // exists for exactly this, its doc comment names this exact defect, and
    // [`Queue::is_our_temporary`] already recognises the names it produces --
    // but the only caller was the Windows `place_reporting`. The non-Windows
    // publication, which is the one the bootstrap node runs, kept the shared
    // name. So the fix is to use the mechanism that was already here, not to
    // invent a second one.
    //
    // WHAT CHANGED IS THE NAME AND THE REMOVE, AND NOTHING ELSE. The placement
    // is the same `hard_link` or `rename` it has always been, the destination
    // is still what is unique and exclusive, the error reporting is untouched,
    // and the cleanup below still runs on exactly the same conditions -- it
    // now simply cannot reach a file this call did not create. A staging name
    // left by a process that died between the create and the placement is
    // collected by [`Node::prune_send_dir`] once it is older than
    // [`STALE_TMP_SECS`], as it was before, because `is_our_temporary` matches
    // both this shape and the `<id>.<kind>.tmp` shape an older build wrote.
    //
    // THE PRIVATE-BEFORE-ANY-CONTENT ORDER IS PRESERVED: the file is created,
    // restricted, and only then written, so the window in which its mode is
    // the process umask's is a window on an EMPTY file. That ordering is load
    // bearing and is asserted by `sd632`.
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    #[cfg(not(test))]
    let tmp = dir.join(staging_leaf());
    #[cfg(test)]
    let tmp = dir.join(staging_defect::staging_leaf_for(dir, path));
    {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        restrict_file(&f)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    // THE WINDOW BETWEEN STAGING AND PLACEMENT, NAMED SO A TEST CAN WRITE INTO
    // IT. `()` in every build that is not a test build. Nothing can schedule a
    // competing producer into this window from outside, which is why SD610
    // could only ever be reproduced as a race until this existed.
    #[cfg(test)]
    staging_defect::pause_if_armed(dir, &tmp);
    let (op, placed) = if exclusive {
        ("hard_link", fs::hard_link(&tmp, path))
    } else {
        ("rename", fs::rename(&tmp, path))
    };
    // CAPTURED BEFORE ANY CLEANUP, AND THAT ORDERING IS THE CYCLE-15
    // CORRECTION.
    //
    // THE DIAGNOSTIC WAS MEASURING ITS OWN CLEANUP. Cycle 14 added
    // `placement_facts` to record "what was at both names when it happened",
    // and then called it AFTER `if placed.is_err() { remove_file(&tmp) }`. So
    // the first thing the failure path did was delete the source, and the
    // facts then reported
    //
    //     source: absent
    //
    // about a file this function had just created and had just removed. The
    // one fact the instrument existed to capture was the one it destroyed
    // first. It fired for real in cycle 15's authoritative library run --
    // `evidence\87-cycle15-rust-library-AUTHORITATIVE.txt`, preserved -- and
    // that transcript is what says so.
    //
    // TWO MORE IN THE SAME MESSAGE, both corrected here:
    //
    //   * `last OS error` was read with `io::Error::last_os_error()` inside
    //     the facts, which is AFTER the cleanup's `remove_file` has made its
    //     own syscall. It reported that call's errno, not the placement's.
    //     The placement's own `raw_os_error` is passed in now, so the number
    //     belongs to the operation named beside it.
    //   * the probe's comment said "can the destination be opened for DELETE
    //     right now", its variable was called `delete_openable`, and the code
    //     opened it for READ -- which cannot answer the delete-sharing
    //     question at all. A comment asserting a mechanism the code does not
    //     implement is the defect class this cycle has now found three times
    //     (`SendRequestFile`'s signature, `judge_plaintext_destination`'s
    //     `D612`, and this). The read probe is kept and LABELLED as a read
    //     probe, and a real delete-access probe is added beside it.
    let failure = match placed {
        Ok(()) => None,
        Err(ref e) => Some((
            e.kind(),
            format!(
                "{op} of {} onto {} failed: {e}{}",
                tmp.display(),
                path.display(),
                placement_facts(&tmp, path, e.raw_os_error().unwrap_or(0))
            ),
        )),
    };
    // NOW the temporary goes. The exclusive path never keeps it -- a hard link
    // leaves the object under two names and only one of them is the file --
    // and a failed placement must not leave one behind either.
    //
    // SD610: THIS IS THE REMOVE THAT USED TO BE ABLE TO HIT SOMEBODY ELSE, and
    // the condition is unchanged because the condition was never the problem.
    // `tmp` is this call's own staging name, so the only object it can reach
    // is the one the block above created. It is also why removing it after a
    // FAILED exclusive placement is safe even in the case where the link
    // actually took effect and reported failure: the destination holds the
    // same object, and dropping this name leaves it with one link instead of
    // two rather than destroying it.
    if exclusive || failure.is_some() {
        let _ = fs::remove_file(&tmp);
    }
    if let Some((kind, why)) = failure {
        return Err(io::Error::new(kind, why));
    }
    // ATTRIBUTED, WITH THE STATE OF BOTH OBJECTS AT THE MOMENT IT FAILED.
    //
    // WHY (Codex Cycle 13, "Rust test reliability -- HOLD"): the intermittent
    // `ERROR_ACCESS_DENIED` in
    // `an_exclusive_write_never_replaces_an_existing_file` has survived two
    // cycles of investigation, and every report of it has been the same five
    // words -- "Access is denied. (os error 5)" -- with no indication of WHICH
    // operation denied it or what the filesystem looked like. Cycle 12's
    // 12,000-operation discriminator through `MoveFileExW` produced zero
    // failures, so the one thing that is established is that the obvious
    // explanation is not supported.
    //
    // Codex asked to "preserve exact operation and error logging". This is
    // that, and it is deliberately NOT a retry, NOT a widened assertion and
    // NOT a change to the operation: the call below is the same `rename` or
    // `hard_link` it always was. The next occurrence will say which one, with
    // what code, and what was at both names when it happened.
    if let Some(dir) = path.parent() {
        let _ = File::open(dir).and_then(|f| f.sync_all());
    }
    Ok(())
}

/// What was at both names when a placement failed, for the intermittent
/// `ERROR_ACCESS_DENIED` nobody has explained yet.
///
/// Facts only, and cheap ones: this runs on a failure path, so it must not
/// itself fail or block. Every lookup is best effort and reported as unknown
/// rather than guessed.
#[cfg(any(not(windows), test))]
fn placement_facts(tmp: &Path, dest: &Path, raw: i32) -> String {
    let describe = |p: &Path| -> String {
        match fs::symlink_metadata(p) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => "absent".to_string(),
            Err(e) => format!("unreadable ({e})"),
            Ok(m) => {
                let kind = if m.file_type().is_dir() {
                    "directory"
                } else if m.file_type().is_symlink() {
                    "symlink"
                } else {
                    "file"
                };
                let ro = if m.permissions().readonly() {
                    ", read-only"
                } else {
                    ""
                };
                format!("{kind} of {} bytes{ro}", m.len())
            }
        }
    };
    // A READ probe, labelled as one. It says whether the destination can be
    // opened at all, which separates "something is wrong with this object or
    // its permissions" from "the object is fine and the placement still failed".
    // It does NOT answer the delete-sharing question -- see the delete probe
    // below, which does.
    let read_openable = match OpenOptions::new().read(true).open(dest) {
        Ok(_) => "yes",
        Err(ref e) if e.kind() == io::ErrorKind::PermissionDenied => "no (permission denied)",
        Err(ref e) if e.kind() == io::ErrorKind::NotFound => "n/a (absent)",
        Err(_) => "no",
    };
    format!(
        " [source: {}; destination: {}; destination openable for read: {}; {}placement's own \
         OS error: {}{}]",
        describe(tmp),
        describe(dest),
        read_openable,
        delete_probe(dest),
        raw,
        nt_status_probe(tmp, dest, raw)
    )
}

/// The NT status behind an `ERROR_ACCESS_DENIED`, for BOTH names.
///
/// WHY (cycle 17, `evidence/114` section "what would settle it"). Win32 error
/// 5 is produced by at least two unrelated NT statuses and the Win32 layer
/// cannot tell them apart:
///
///   0xC0000022  STATUS_ACCESS_DENIED    -- a permissions refusal
///   0xC0000056  STATUS_DELETE_PENDING   -- the name belongs to an object that
///                                          is marked for deletion and whose
///                                          last handle has not closed yet
///
/// MEASURED, 2026-12-04: a deliberately broken `Staged::settle` produced
/// `NT status 0xc0000056 (Win32 error 5)` from `win_nt::open_in` -- the same
/// Win32 code Codex reproduced at `hard_link`, which resolves BOTH of its
/// arguments as names. That makes a delete-pending source a candidate
/// explanation for the long-open intermittent in
/// `an_exclusive_write_never_replaces_an_existing_file`, and for the
/// reviewer's failure. It is a CANDIDATE: it does not account for the
/// reviewer's plain-file control, which used a fresh source.
///
/// So the next occurrence is made to say which. `win_nt::open_in` already
/// prints the NT status in its error, and this asks it of each name at the
/// moment of the failure. It runs ONLY when the placement's own error was 5,
/// so it costs nothing on every other path, and every step is best effort:
/// a diagnostic that can fail the operation it is diagnosing is worse than no
/// diagnostic.
#[cfg(all(windows, test))]
fn nt_status_probe(tmp: &Path, dest: &Path, raw: i32) -> String {
    if raw != 5 {
        return String::new();
    }
    let ask = |p: &Path| -> String {
        let Some(parent) = p.parent() else {
            return "no parent".into();
        };
        let Some(leaf) = p.file_name() else {
            return "no leaf".into();
        };
        let Ok(dir) = crate::win_nt::open_dir(parent) else {
            return "the parent directory could not be opened".into();
        };
        match crate::win_nt::open_in(&dir, leaf, crate::win_nt::Open::ExistingRead) {
            Ok(_) => "opens cleanly".into(),
            Err(e) => format!("{e}"),
        }
    };
    format!(
        "; NT status of the source name: {}; NT status of the destination name: {} \
         (0xC0000022 is a permissions refusal, 0xC0000056 is delete-pending -- both \
         arrive as Win32 error 5)",
        ask(tmp),
        ask(dest)
    )
}

/// Not Windows: there is no NT status to report, and `placement_facts` -- the
/// only caller -- does not exist in a Windows release build either. Gated the
/// same way `delete_probe` is, for the same reason.
#[cfg(not(windows))]
fn nt_status_probe(_tmp: &Path, _dest: &Path, _raw: i32) -> String {
    String::new()
}

/// Can the destination be opened for DELETE, sharing delete, right now?
///
/// THIS IS THE QUESTION THE OLD PROBE'S COMMENT CLAIMED TO ASK. Replacing a
/// file by rename needs `DELETE` on the destination, and it is refused while
/// anything holds that object with a share mode that omits
/// `FILE_SHARE_DELETE` -- which is a completely different cause from a
/// permission problem and arrives as the same `ERROR_ACCESS_DENIED`. Asking
/// for `DELETE` access and nothing else, while sharing everything, separates
/// them: a refusal here means somebody is holding it, a success means they are
/// not and the denial came from somewhere else.
///
/// It opens for DELETE access; it does NOT delete, and `OpenOptions` without
/// `FILE_FLAG_DELETE_ON_CLOSE` and without a disposition request never marks
/// an object for deletion.
#[cfg(all(windows, test))]
fn delete_probe(dest: &Path) -> String {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    const SHARE_ALL: u32 = 0x0000_0007; // READ | WRITE | DELETE
    let r = OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(SHARE_ALL)
        .open(dest);
    let verdict = match r {
        Ok(_) => "yes -- nothing is holding it without delete-sharing".to_string(),
        Err(ref e) if e.kind() == io::ErrorKind::NotFound => "n/a (absent)".to_string(),
        Err(e) => format!(
            "NO ({e}) -- something holds this object with a share mode that omits \
             FILE_SHARE_DELETE, or delete access is denied outright"
        ),
    };
    format!("destination openable for DELETE: {verdict}; ")
}

/// Elsewhere a rename does not need delete access on the destination, so there
/// is no equivalent question to ask.
#[cfg(not(windows))]
fn delete_probe(_dest: &Path) -> String {
    String::new()
}

/// Why a file could not be read.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ReadError {
    /// Not a regular file (a symlink, a directory, a device).
    Unsafe,
    /// Larger than the bound.
    TooLarge,
    /// Gone, or unreadable.
    Io,
    /// The object is there and readable, and this account did not write it.
    ///
    /// ADDED 2026-12-02 cycle 14. A reply file left in the directory before it
    /// was narrowed was writable by whoever the directory admitted then, and
    /// narrowing the directory says nothing about it. This is NOT `Io`
    /// deliberately: `Io` is the ordinary "no answer yet" that the caller polls
    /// through, and a reply written by another account must be loud.
    Untrusted,
}

impl ReadError {
    /// A phrase for a message to an operator. CYCLE 19.
    ///
    /// `Io` SAYS BOTH THINGS IT MEANS. The variant covers "gone" and
    /// "unreadable" and the code cannot tell them apart, so the text does not
    /// pretend to: a message that guessed one of them would be the kind of
    /// confident wrong sentence these cycles keep finding.
    pub(super) fn reason(&self) -> &'static str {
        match self {
            ReadError::Unsafe => "it is not a regular file",
            ReadError::TooLarge => "it is larger than this build will read",
            ReadError::Io => "it is gone, or it could not be read",
            ReadError::Untrusted => "this account did not write it",
        }
    }
}

/// Read a regular file of at most `max` bytes, never following a symlink.
/// Read `leaf` from inside a directory this process has established is
/// trustworthy, and establish that the OBJECT read was written by this
/// account.
///
/// WHAT THIS ANSWERS (Codex Cycle 13, "IPC writer trust -- HOLD"):
///
///   * *"the check does not pin the directory for subsequent I/O"* -- the
///     directory is opened once, checked through that handle, and the reply is
///     opened RELATIVE to it. No path is resolved, so nothing between the
///     check and the read can redirect it.
///   * *"Narrowing the directory also does not establish the trustworthiness
///     of existing reply objects"* -- a reply file that was already sitting in
///     the directory before it was narrowed was writable by whoever the
///     directory admitted then. Narrowing says nothing about it. So the
///     object's OWNER is read from the handle that read its bytes, and a reply
///     this account did not write is refused.
///   * *"A matching reply in that namespace therefore cannot establish that
///     the lock holder is the responding node"* -- it still cannot, and
///     nothing here claims otherwise. What it can now establish is that the
///     reply was written by this account rather than by another local process,
///     which is the part a filesystem can carry. The handoff says plainly what
///     is still not authenticated.
/// ON WINDOWS THERE IS NO `read_bounded_verified` ANY MORE. Every reader goes
/// through a [`Queue`] -- `Queue::open` for one that is already operating on
/// a verified namespace, `Queue::bind_for_reading` for a one-shot reply read
/// whose judgement is this function's to make. The by-name wrapper that stood
/// here is gone rather than left unused, for the reason cycle 15 recorded
/// about `win_nt::remove_in`.
#[cfg(windows)]
pub(super) fn read_from_verified_dir(
    handle: &File,
    leaf: &std::ffi::OsStr,
    max: u64,
) -> Result<Vec<u8>, ReadError> {
    let user = crate::win_private::current_user().map_err(|_| ReadError::Io)?;
    // IS THERE ANYTHING HERE AT ALL -- ASKED FIRST, AND THE ORDER IS A
    // CORRECTION (cycle 15).
    //
    // The permission questions used to come first, and they turned the
    // ORDINARY case into an error. A caller polling for a reply that has not
    // been written yet got `Untrusted` -- "the answer was written by another
    // account" -- about a file that did not exist, because the directory
    // happened to need narrowing on that call. `qr604` and `qr606` are the two
    // tests that said so.
    //
    // Absence is not a permission question and neither is "a directory is
    // sitting at this name". Both are facts about the OBJECT, they are settled
    // here, and only once a real file is open does whose it is become worth
    // asking. The reply is opened INSIDE the directory handle, so a directory
    // or a reparse point at the name is refused by the kernel rather than by a
    // preceding `symlink_metadata` the open could disagree with.
    let f = match crate::win_nt::open_in(handle, leaf, crate::win_nt::Open::ExistingRead) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ReadError::Io),
        // A directory, a junction, or anything else that is not a regular
        // file: something was PUT there.
        Err(_) => return Err(ReadError::Unsafe),
    };
    // THE READER NO LONGER REPAIRS (cycle 16, Codex cycle 15 section 1: "the
    // reader can itself narrow a directory, refuse the current read, and
    // leave the old contents available to a later read").
    //
    // It used to narrow the directory and then refuse the current call. That
    // left the WORST of both: the old contents were still there for the next
    // call, which now saw an already-private directory and read them as
    // ordinary -- and the narrowing had erased the inherited entries that were
    // the evidence they could not be attributed. A reader that modifies the
    // thing it is deciding about cannot decide about it.
    //
    // So the directory is VERIFIED and never changed. A participant whose
    // namespace predates this build gets a refusal naming the directory, which
    // is the explicit migration the directive asks for, instead of a silent
    // repair that makes untrustworthy bytes look fine one call later.
    let observed =
        crate::win_private::observe_dir_from_handle(handle, &user).map_err(|_| ReadError::Io)?;
    if ipc_dir_is_trustworthy(&observed).is_err() {
        return Err(ReadError::Unsafe);
    }
    // WHO WROTE IT, AND WHAT ITS DESCRIPTOR ACTUALLY SAYS. Read from this
    // handle, so every fact is about the object whose bytes are returned below
    // and not about a name.
    //
    // THE LAST TWO CHECKS ARE NEW (cycle 16, Codex cycle 15 section 1: "the
    // Windows file predicate checks owner and foreign grants but omits DACL
    // presence and unclassified ACEs"). `Observed` has carried both fields
    // since cycle 14 and this predicate ignored them:
    //
    //   * NO DACL AT ALL grants everyone everything. `foreign_grants` is
    //     empty in that case -- there are no entries to be foreign -- so the
    //     old check read a wide-open file as clean.
    //   * AN ACE THIS BUILD CANNOT CLASSIFY is not an ACE that grants nobody.
    //     It is one whose effect is unknown, and "unknown" must not be counted
    //     as "harmless" on the file a signature is about to be made from.
    let o = crate::win_private::observe(&f, &user).map_err(|_| ReadError::Io)?;
    if !o.owner_is_caller
        || !o.foreign_grants.is_empty()
        || !o.dacl_present
        || o.unclassified_aces != 0
    {
        return Err(ReadError::Untrusted);
    }
    let len = f.metadata().map_err(|_| ReadError::Io)?.len();
    if len > max {
        return Err(ReadError::TooLarge);
    }
    let mut bytes = Vec::new();
    f.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Io)?;
    if bytes.len() as u64 > max {
        return Err(ReadError::TooLarge);
    }
    Ok(bytes)
}

/// Elsewhere there is no handle-relative open. Windows is the participant
/// platform, and Unix still answers the question this function exists for.
///
/// CYCLE 15: THE UNIX ARM NO LONGER DISCARDS THE OWNER. It was a bare
/// `read_bounded`, so on Unix `ReadError::Untrusted` could not occur and the
/// caller's refusal was unreachable -- the same shape of defect as the
/// consumer's missing check itself. There is no `openat` in `std`, so the
/// object is not pinned the way it is on Windows and this says so rather than
/// claiming otherwise: the owner is read from the OPEN FILE, not from a second
/// `stat` of the name, which is the part that can be done without `libc`
/// path APIs.
#[cfg(unix)]
pub(super) fn read_bounded_verified(
    dir: &Path,
    leaf: &std::ffi::OsStr,
    max: u64,
) -> Result<Vec<u8>, ReadError> {
    use std::os::unix::fs::MetadataExt;
    let path = dir.join(leaf);
    let meta = fs::symlink_metadata(&path).map_err(|_| ReadError::Io)?;
    if !meta.file_type().is_file() {
        return Err(ReadError::Unsafe);
    }
    let f = File::open(&path).map_err(|_| ReadError::Io)?;
    let m = f.metadata().map_err(|_| ReadError::Io)?;
    if !m.file_type().is_file() {
        return Err(ReadError::Unsafe);
    }
    // SAFETY: `geteuid` reads this process's own effective user and cannot fail.
    if m.uid() != unsafe { libc::geteuid() } {
        return Err(ReadError::Untrusted);
    }
    if m.mode() & 0o022 != 0 {
        return Err(ReadError::Untrusted);
    }
    if m.len() > max {
        return Err(ReadError::TooLarge);
    }
    let mut bytes = Vec::new();
    f.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ReadError::Io)?;
    if bytes.len() as u64 > max {
        return Err(ReadError::TooLarge);
    }
    Ok(bytes)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn read_bounded_verified(
    _dir: &Path,
    _leaf: &std::ffi::OsStr,
    _max: u64,
) -> Result<Vec<u8>, ReadError> {
    Err(ReadError::Untrusted)
}

// `read_bounded(path, max)` STOOD HERE AND IS GONE (cycle 16, Priority 2).
//
// It read a file by PATHNAME, through an object nothing had checked, and
// returned the bytes. By the end of this cycle nothing in the crate called it
// except two assertions written about it: `query::check_query`,
// `send::read_result` and `Node::prune_send_dir` were the last callers and
// each now goes through `read_bounded_verified`, which opens the DIRECTORY
// once, establishes its owner and protection from that handle, and reads the
// leaf relative to it.
//
// IT IS DELETED RATHER THAN LEFT UNUSED. Cycle 15 left `win_nt::remove_in`
// behind in exactly this state -- unreachable, plausibly named, and therefore
// the obvious thing for the next person to reach for. The compiler's
// "never used" warning is not a safeguard; it is a note that can be read past.
//
// That nothing calls it is the measurable form of the directive's "eliminate
// legacy pathname-based reads through unverified objects": the function the
// legacy reads were made with no longer exists to call.

// ---------------------------------------------------------------------------
// The queue as an OBJECT, not a name
// ---------------------------------------------------------------------------

/// A verified IPC namespace -- the send queue or the query directory --
/// carried as the OBJECT that was verified rather than as the name it was
/// verified at.
///
/// WHY THIS TYPE EXISTS (cycle 17, Codex Cycle 16, verbatim):
///
///   *"`process_send_requests` holds a checked directory handle, but
///    enumeration, journal operations, publication, and cleanup still use
///    paths or reopen the directory by path. Carry the verified handle
///    through the whole transaction..."*
///
/// HOLDING THE HANDLE IS NOT USING IT. `win_nt::open_dir` omits
/// `FILE_SHARE_DELETE`, so an open handle is a LEASE: that directory cannot
/// be renamed or deleted while it lives. It is not a lease on the directory's
/// NAME. An ANCESTOR can still be swapped, after which the queue's path
/// resolves somewhere else, and every subsequent `fs::read_dir`,
/// `OpenOptions::open`, `fs::rename`, `fs::hard_link` and `fs::remove_file`
/// on that path addresses a directory nobody checked. The consumer would
/// verify one object and operate on another. `W132` measures exactly that,
/// with the pathname listing as its negative twin.
///
/// So every operation here resolves its leaf against `handle`. The path is
/// kept for MESSAGES, and is deliberately not used to reach anything.
pub(super) struct Queue {
    /// The name the namespace was opened at. DIAGNOSTICS ONLY: nothing in
    /// this type reaches an object through it on the participant platform.
    dir: PathBuf,
    /// The verified directory. `None` only where the platform has no
    /// handle-relative mechanism at all, which is not a participant platform
    /// and where the free functions below still apply their own checks.
    handle: Option<File>,
}

/// WHAT A PUBLICATION ATTEMPT DID TO THE DESTINATION NAME.
///
/// Three outcomes, not two. Cycle 17 had two, and that is the defect the
/// cycle-17 review found: `place` renamed the staged object into its live
/// name and only then read it back, so a failure AFTER the rename was
/// reported as though nothing had been published -- while a consumer,
/// which watches that directory, may already have taken the entry and
/// acted on it. The producer then deleted the entry out from under the
/// consumer and told its caller nothing had happened. Every part of that
/// sentence could be false.
///
/// The rename is now the commit point and nothing after it can withdraw
/// the entry, so these three are the whole truth about the name:
#[derive(Debug)]
pub(super) enum Published {
    /// The destination name is taken by this call's bytes. A consumer may
    /// already have read it. NOTHING MAY UNDO THIS -- no cleanup path in
    /// this function deletes a committed entry.
    Committed,
    /// The destination name was NOT taken by this call. Either the commit
    /// point was never reached, or the rename failed and the object was
    /// MEASURED to be still carrying its staging name.
    NotCommitted(io::Error),
    /// The rename failed AND the object's current name could not be read,
    /// so whether the destination was taken is UNKNOWN. It is never
    /// reported as either of the other two, and the caller must treat the
    /// name as possibly taken.
    Indeterminate(io::Error),
}

impl Published {
    /// `Committed` is success. BOTH other outcomes are errors, and an
    /// `Indeterminate` error says in words that the name may be taken,
    /// because a caller that reads "failed" as "nothing happened" is the
    /// defect this type exists to prevent.
    ///
    /// ================= READ THIS BEFORE USING IT =================
    ///
    /// CYCLE 19, PRIORITY 1. This function is where the cycle-18 review found
    /// the three outcomes being thrown away: "`Published::into_result` merges
    /// `Indeterminate` and `NotCommitted` into `io::Error`. `queue_request`
    /// therefore loses the structured outcome, and `journal_and_submit`
    /// treats either error as a definite failure and writes 'nothing was
    /// sent'." Cycle 18 built a three-outcome type and then flattened it
    /// one call later, on the only two paths that decide what a caller is
    /// told about a transaction.
    ///
    /// IT STILL EXISTS, because most callers of [`Queue`] write files whose
    /// loss is survivable and genuinely want two outcomes -- `answer`, which
    /// is retried on the next round, is the clearest. What has changed is
    /// that THE TWO CALLERS THAT MATTER no longer come through here:
    /// [`queue_request`] and [`Node::journal_and_submit`] take the
    /// `_reporting` forms and handle `Indeterminate` as its own case.
    ///
    /// So a new caller choosing between them should ask: if this publication
    /// is indeterminate, would I be about to tell somebody that nothing
    /// happened? If yes, this is the wrong function.
    fn into_result(self) -> io::Result<()> {
        match self {
            Published::Committed => Ok(()),
            Published::NotCommitted(e) | Published::Indeterminate(e) => Err(e),
        }
    }

    /// Was the destination name taken by this call? Only `Committed` is a yes.
    ///
    /// `Indeterminate` ANSWERS `false` HERE, and the name says "committed
    /// outcome" rather than "committed" so that reads correctly: the question
    /// is whether this call ESTABLISHED that the name is taken. For the one
    /// caller -- deciding whether a refusal has been recorded where somebody
    /// can read it -- an unknown must behave like a no, because the
    /// consequence of a no is to try again, and the consequence of a wrong
    /// yes is a caller who is never answered.
    fn is_committed_outcome(&self) -> bool {
        matches!(self, Published::Committed)
    }
}

impl Queue {
    /// Verify the namespace and keep what was verified.
    ///
    /// The whole of [`queue_boundary`]'s check, unchanged -- this adds no
    /// permission to it and relaxes none. What it changes is what happens to
    /// the handle afterwards: it used to be dropped into `let _lease` and
    /// every later operation went back to the name.
    pub(super) fn open(dir: &Path) -> Result<Queue, String> {
        let handle = queue_boundary(dir)?;
        Ok(Queue {
            dir: dir.to_path_buf(),
            handle,
        })
    }

    // THERE IS DELIBERATELY NO `path()` ACCESSOR.
    //
    // One was written and removed before this cycle's first test run. Handing
    // out a `&Path` is handing out the thing this type exists to stop being
    // used: the next caller reaches for `fs::` with it and the binding is
    // gone, with nothing to notice. `dir` is read inside this module's own
    // messages and nowhere else. Cycle 15 left `win_nt::remove_in` behind in
    // exactly the other state -- unreachable, plausibly named, and therefore
    // the obvious thing for the next person to reach for.

    /// Bind the namespace's handle WITHOUT judging it, for a reader whose own
    /// judgement comes later and in a particular order.
    ///
    /// WHY THIS IS SEPARATE FROM [`Queue::open`], AND IT IS A CORRECTION MADE
    /// INSIDE THIS CYCLE RATHER THAN A DESIGN. `read_result` and
    /// `read_query_result` were first given `Queue::open`, which refuses an
    /// unprotected directory before anything is read. `qr604` and `qr606`
    /// failed immediately, reporting "the query directory could not be
    /// established as one only this account may write to" where an absent
    /// answer should have been `NotYet`.
    ///
    /// That is exactly the defect cycle 15 removed from
    /// `read_bounded_verified`: the permission questions came first and
    /// turned the ORDINARY case -- a caller polling for a reply that has not
    /// been written yet -- into an error. ABSENCE IS NOT A PERMISSION
    /// QUESTION. A reader binds the handle here, and
    /// [`read_from_verified_dir`] then asks, in this order: is there a
    /// regular file at this leaf at all; is this directory protected and
    /// owned by this account; did this account write the object. Nothing is
    /// returned without all three.
    ///
    /// IT IS NOT A PRODUCER'S CONSTRUCTOR. Nothing that writes, enumerates or
    /// removes may use it: those operations have no later judgement to fall
    /// back on, which is what [`Queue::open`] is for.
    #[cfg(windows)]
    pub(super) fn bind_for_reading(dir: &Path) -> io::Result<Queue> {
        Ok(Queue {
            dir: dir.to_path_buf(),
            handle: Some(crate::win_nt::open_dir(dir)?),
        })
    }

    #[cfg(not(windows))]
    pub(super) fn bind_for_reading(dir: &Path) -> io::Result<Queue> {
        Ok(Queue {
            dir: dir.to_path_buf(),
            handle: None,
        })
    }

    #[cfg(windows)]
    fn bound(&self) -> io::Result<&File> {
        self.handle.as_ref().ok_or_else(|| {
            io::Error::other(
                "this namespace carries no directory handle, so no operation on it can be \
                 confined to the directory that was verified",
            )
        })
    }

    /// Ids with a file of `kind`, oldest first.
    ///
    /// THE ORDERING KEY COMES OUT OF THE LISTING. The free `ids_of_kind`
    /// called `symlink_metadata` on every entry's PATH to sort by
    /// modification time: one more name resolution per entry, each one
    /// another moment at which the name could mean something else, and each
    /// one able to disagree with the entry it was supposed to describe.
    /// `LastWriteTime` is in the record `entries_in` already returned.
    ///
    /// A DIRECTORY IS NOT A REQUEST. `is_regular_file` reads the attributes
    /// from that same record, so a directory named `<id>.request` -- which a
    /// producer could create -- is not offered to the consumer as a request.
    #[cfg(windows)]
    pub(super) fn ids_of_kind(&self, kind: &str) -> io::Result<Vec<String>> {
        // THE ONLY WAY TO REACH THE FAILURE PATH FROM A TEST. A real listing
        // through a real handle does not fail on demand, and the cycle-17
        // defect lived entirely in what this function did WHEN IT FAILED. The
        // fault is keyed to one directory so two tests running at once cannot
        // take each other's, and it is compiled out of every non-test build.
        #[cfg(test)]
        if listing_fault::armed_for(&self.dir) {
            return Err(io::Error::other(
                "listing fault injected by a test: this stands in for a native \
                 enumeration error, which is the case the queue used to read as empty",
            ));
        }
        let suffix = format!(".{kind}");
        // A FAILED SCAN IS NOT AN EMPTY QUEUE. Both of these were `let Ok(..)
        // else { return Vec::new() }`, so a directory this node could not list
        // was indistinguishable from one with nothing in it -- and the caller
        // used that emptiness to mark journal recovery complete. The cycle-17
        // review found it; the error now reaches the caller.
        let handle = self.bound()?;
        let entries = crate::win_nt::entries_in(handle).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("listing {} failed: {e}", self.dir.display()),
            )
        })?;
        let mut found: Vec<(i64, String)> = entries
            .into_iter()
            .filter(|e| e.is_regular_file())
            .filter_map(|e| {
                let at = e.last_write;
                let name = e.name.into_string().ok()?;
                let id = name.strip_suffix(&suffix)?;
                if !is_request_id(id) {
                    return None;
                }
                Some((at, id.to_string()))
            })
            .collect();
        found.sort();
        Ok(found.into_iter().map(|(_, id)| id).collect())
    }

    #[cfg(not(windows))]
    pub(super) fn ids_of_kind(&self, kind: &str) -> io::Result<Vec<String>> {
        ids_of_kind(&self.dir, kind)
    }

    /// EVERY regular file's leaf name in the verified directory, unfiltered.
    ///
    /// ===== CYCLE 27, PRIORITY 3 =====
    ///
    /// [`Queue::ids_of_kind`] answers "which ids have a file of this kind",
    /// so it discards every name that is not `<32 hex>.<kind>`. The sequence
    /// index needs names of a DIFFERENT shape -- a marker carries its number
    /// in its own name -- and it needs them from the SAME single enumeration
    /// the tombstone set comes from, because the whole point of the index is
    /// that ONE listing answers the floor. Two listings would spend the
    /// cheap part twice.
    ///
    /// NOTHING IS FILTERED BY SHAPE AND NOTHING IS SORTED. Every reading of
    /// a name is pure code above this, which is what makes the parsing
    /// testable without a directory at all.
    ///
    /// A FAILED LISTING IS NOT AN EMPTY DIRECTORY -- the Cycle 17 correction
    /// [`Queue::ids_of_kind`] carries its own note about. The error travels,
    /// and the caller treats it as "the floor is unknown", never as "there
    /// is nothing here".
    #[cfg(windows)]
    pub(super) fn leaf_names(&self) -> io::Result<Vec<String>> {
        let handle = self.bound()?;
        let entries = crate::win_nt::entries_in(handle).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("listing {} failed: {e}", self.dir.display()),
            )
        })?;
        Ok(entries
            .into_iter()
            .filter(|e| e.is_regular_file())
            .filter_map(|e| e.name.into_string().ok())
            .collect())
    }

    #[cfg(not(windows))]
    pub(super) fn leaf_names(&self) -> io::Result<Vec<String>> {
        let entries = fs::read_dir(&self.dir).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("listing {} failed: {e}", self.dir.display()),
            )
        })?;
        Ok(entries
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .filter_map(|e| e.file_name().into_string().ok())
            .collect())
    }

    /// Read `leaf` out of the verified directory.
    #[cfg(windows)]
    pub(super) fn read(&self, leaf: &std::ffi::OsStr, max: u64) -> Result<Vec<u8>, ReadError> {
        let handle = self.bound().map_err(|_| ReadError::Io)?;
        read_from_verified_dir(handle, leaf, max)
    }

    #[cfg(not(windows))]
    pub(super) fn read(&self, leaf: &std::ffi::OsStr, max: u64) -> Result<Vec<u8>, ReadError> {
        read_bounded_verified(&self.dir, leaf, max)
    }

    /// Is there a regular file at `leaf`?
    ///
    /// Through the handle, so this answers about the directory that was
    /// verified. A directory or a reparse point at the name is NOT a file and
    /// reads as absent, which is what every caller means by the question.
    #[cfg(windows)]
    pub(super) fn holds(&self, leaf: &std::ffi::OsStr) -> bool {
        // An armed lookup reports `false` HERE ON PURPOSE: that is this
        // function's real behaviour when the check cannot be made, and a
        // reproduction that injected anything else would be measuring the
        // fixture rather than the defect.
        #[cfg(test)]
        if lookup_faults::armed_for(leaf) {
            return false;
        }
        let Ok(handle) = self.bound() else {
            return false;
        };
        crate::win_nt::open_in(handle, leaf, crate::win_nt::Open::ExistingRead).is_ok()
    }

    #[cfg(not(windows))]
    pub(super) fn holds(&self, leaf: &std::ffi::OsStr) -> bool {
        #[cfg(test)]
        if lookup_faults::armed_for(leaf) {
            return false;
        }
        fs::symlink_metadata(self.dir.join(leaf)).is_ok_and(|m| m.file_type().is_file())
    }

    /// Whether `leaf` is in the queue, SEPARATING "it is not" from "that
    /// could not be established".
    ///
    /// CYCLE 19, PRIORITY 1. [`Queue::holds`] answers `false` to both, which
    /// is the shape of defect this project has now corrected three times --
    /// `ReadError::Io` covering "gone" and "unreadable" alike was the last
    /// one. `false` is a fine answer where it only decides whether to do
    /// optional work; it is not a fine answer where it decides whether a
    /// signed transaction may be planned a second time.
    #[cfg(windows)]
    pub(super) fn holds_established(&self, leaf: &std::ffi::OsStr) -> io::Result<bool> {
        #[cfg(test)]
        if lookup_faults::armed_for(leaf) {
            return Err(lookup_faults::error());
        }
        let handle = self.bound()?;
        match crate::win_nt::open_in(handle, leaf, crate::win_nt::Open::ExistingRead) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// See the Windows arm: this one separates the same two answers.
    #[cfg(not(windows))]
    pub(super) fn holds_established(&self, leaf: &std::ffi::OsStr) -> io::Result<bool> {
        #[cfg(test)]
        if lookup_faults::armed_for(leaf) {
            return Err(lookup_faults::error());
        }
        match fs::symlink_metadata(self.dir.join(leaf)) {
            Ok(m) => Ok(m.file_type().is_file()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Publish `bytes` at `leaf`, REFUSING an existing name.
    ///
    /// WHAT THIS REPLACES, AND WHY (cycle 17, Priority 1). `write_atomic(..,
    /// exclusive = true)` ended in `fs::hard_link`. Codex independently
    /// reproduced Win32 error 5 from that operation, and a plain-file
    /// hard-link control failed in the same environment -- so the
    /// *environment* is not established to be at fault in a way this project
    /// can act on, but the operation is established not to work there. The
    /// hard link was never the natural expression of "create this name or
    /// fail" either: it leaves the object under two names and needs the
    /// temporary removed afterwards, so the window between the two steps is
    /// part of the design rather than an accident of it.
    ///
    /// The replacement is the operation Windows documents for this: a rename
    /// with `ReplaceIfExists = FALSE`, issued through the STAGED FILE'S OWN
    /// HANDLE with a null `RootDirectory`, which the kernel resolves in that
    /// file's own directory. `win_nt::rename_in_own_dir` refuses anything
    /// that is not a single path component, so the destination cannot leave
    /// the namespace, cannot name an alternate data stream (a colon is
    /// refused), cannot be absolute and cannot be `.` or `..`.
    ///
    /// A COLLISION IS `STATUS_OBJECT_NAME_COLLISION`, which reaches the
    /// caller as `ErrorKind::AlreadyExists` with the object untouched. That
    /// is the replay refusal: a request id that has already been published
    /// cannot be published again, and what is already there is never
    /// replaced. `W127` measures that the existing bytes survive.
    ///
    /// A FAILED PUBLICATION CANNOT REPORT SUCCESS. Every failure path below
    /// removes the staged object THROUGH ITS OWN HANDLE -- never by name --
    /// and returns the error with its kind and its OS number preserved.
    ///
    /// AND THE BYTES ARE READ BACK THROUGH THE HANDLE THAT PUBLISHED THEM.
    /// After the rename, `staged` still refers to the object now visible at
    /// `leaf`: a handle follows its object through a rename. So the readback
    /// needs no second open and cannot be answered by a different file. A
    /// readback that disagrees removes the object and fails, because a
    /// request with bytes nobody wrote must not sit in a queue waiting to be
    /// signed.
    #[cfg(windows)]
    pub(super) fn publish(&self, leaf: &std::ffi::OsStr, bytes: &[u8]) -> io::Result<()> {
        self.place(leaf, bytes, false)
    }

    #[cfg(windows)]
    fn place(&self, leaf: &std::ffi::OsStr, bytes: &[u8], replace: bool) -> io::Result<()> {
        self.place_reporting(leaf, bytes, replace).into_result()
    }

    /// [`publish`] with the outcome kept. CYCLE 19, PRIORITY 1.
    ///
    /// The production form for any caller that reports to a person what
    /// happened to their transaction. See [`Published::into_result`] for why
    /// there are two.
    #[cfg(windows)]
    pub(super) fn publish_reporting(&self, leaf: &std::ffi::OsStr, bytes: &[u8]) -> Published {
        self.place_reporting(leaf, bytes, false)
    }

    /// Write `bytes` at `leaf`, replacing what is there, and report which of
    /// the three things happened.
    ///
    /// For the answers and journals this node writes about its OWN work, where
    /// the name is the node's to own and a later write supersedes an earlier
    /// one. It is deliberately a different method from [`publish_reporting`]
    /// rather than a boolean argument: `write_atomic(.., exclusive)` put the
    /// two a single mistyped flag apart, on the operation that decides whether
    /// one participant can overwrite another's pending request.
    ///
    /// CYCLE 19 REPLACED THE TWO-OUTCOME FORM ENTIRELY rather than keeping
    /// both. Its one production caller is [`Node::answer`], which writes what
    /// a person is told about their transaction; there is no remaining caller
    /// of this name for which "it failed, or possibly it didn't" is good
    /// enough, so there is no version of it to pick by mistake.
    #[cfg(windows)]
    pub(super) fn write_replacing_reporting(
        &self,
        leaf: &std::ffi::OsStr,
        bytes: &[u8],
    ) -> Published {
        self.place_reporting(leaf, bytes, true)
    }

    /// [`place`] with the outcome kept, for the tests that have to tell a
    /// pre-commit failure from a committed one.
    ///
    /// THE ORDER HERE IS THE CORRECTION. Stage, write, sync, VERIFY, and only
    /// then rename. Verification happens through the staging handle, before
    /// the object has a name any consumer looks at, so a consumer cannot
    /// observe an entry this call has not yet proven. A handle follows its
    /// object through a rename, so reading back through it before the rename
    /// checks exactly the bytes the rename is about to commit.
    #[cfg(windows)]
    fn place_reporting(&self, leaf: &std::ffi::OsStr, bytes: &[u8], replace: bool) -> Published {
        let handle = match self.bound() {
            Ok(h) => h,
            Err(e) => return Published::NotCommitted(e),
        };
        // ONE PUBLICATION, ONE FAULT, TAKEN BEFORE ANYTHING IS STAGED.
        // `()` in every build that is not a test build. Taken here rather
        // than read at each operation so that a single call cannot trip two
        // arms, and so a fault armed for a journal cannot leak into the
        // answer written after it.
        let fault = armed_commit_fault(leaf);
        let staging = staging_leaf();
        // CREATED INSIDE THE VERIFIED DIRECTORY, owner-only and protected,
        // with the descriptor read back from the handle that created it.
        // `FILE_CREATE` refuses an existing name, so a staging name that
        // somehow collided would fail here rather than overwrite.
        let mut staged = match crate::win_private::create_private_in(handle, &staging) {
            Ok(f) => f,
            Err(e) => {
                return Published::NotCommitted(io::Error::new(
                    e.kind(),
                    format!(
                        "{leaf:?} could not be staged in {}: {e}",
                        self.dir.display()
                    ),
                ));
            }
        };

        // EVERY PRE-COMMIT FAILURE LEAVES BY THIS DOOR, and the door tells the
        // truth about the sweep. Cycle 17 wrote `let _ = delete_by_handle(..)`
        // and then said "the staged object was removed" in the same breath --
        // a sentence the code had not checked. The directive's words are
        // "Never report cleanup as successful when deletion failed".
        let swept = |staged: &std::fs::File, what: String, kind: io::ErrorKind| -> Published {
            let tail = match sweep_delete(staged, fault) {
                Ok(()) => "the staged object was removed through its own handle, and the \
                           destination name was never taken by this call"
                    .to_string(),
                Err(d) => format!(
                    "the destination name was never taken by this call, but the staged \
                     object could NOT be removed ({d}); it remains as {staging:?} in {} \
                     until a sweep collects it",
                    self.dir.display()
                ),
            };
            Published::NotCommitted(io::Error::new(kind, format!("{what}; {tail}")))
        };

        if let Err(e) = staged.write_all(bytes).and_then(|()| staged.sync_all()) {
            let kind = e.kind();
            return swept(
                &staged,
                format!(
                    "{leaf:?} was staged in {} but could not be written ({e})",
                    self.dir.display()
                ),
                kind,
            );
        }

        // THE VERIFICATION, BEFORE THE COMMIT POINT, through the handle that
        // wrote the bytes.
        let mut back = Vec::with_capacity(bytes.len());
        if let Err(e) = (|| -> io::Result<()> {
            use std::io::Seek;
            staged.seek(std::io::SeekFrom::Start(0))?;
            staged.read_to_end(&mut back)?;
            Ok(())
        })() {
            let kind = e.kind();
            return swept(
                &staged,
                format!(
                    "{leaf:?} was staged in {} and could not be read back through the \
                     handle that wrote it ({e}), so it was never published",
                    self.dir.display()
                ),
                kind,
            );
        }
        if back != bytes {
            let n = back.len();
            return swept(
                &staged,
                format!(
                    "{leaf:?} was staged in {} and read back through the handle that wrote \
                     it as {n} bytes rather than the {} written, so it was never published",
                    self.dir.display(),
                    bytes.len()
                ),
                io::ErrorKind::InvalidData,
            );
        }

        // WHERE THIS OBJECT IS, MEASURED BEFORE THE COMMIT POINT.
        //
        // CYCLE 19, PRIORITY 1, REQUIREMENT 5: "After a rename error, verify
        // whether the entry is at the expected destination or original staged
        // location. Treat unexpected locations as indeterminate."
        //
        // Cycle 18's probe compared only `file_name()`, which cannot do that.
        // Two holes, and the first is the worse one:
        //
        //   * A LEAF NAME IS NOT A LOCATION. If the object had been moved to
        //     a DIFFERENT DIRECTORY under the destination's name, cycle 18
        //     read `file_name() == leaf` and reported `Committed` -- a
        //     transaction reported as queued at a name that is still empty.
        //   * ANYTHING THAT WAS NEITHER NAME was reported as `NotCommitted`
        //     AND DELETED, on the reasoning that it was "still named"
        //     something else. A third name is not evidence that the
        //     destination is free; it is evidence that something happened
        //     that this function does not model.
        //
        // Both are closed by knowing the two acceptable answers EXACTLY, and
        // the only way to know them exactly is to ask the kernel for this
        // object's path before anything moves it. A failure here is still
        // before the commit point, so it is swept and reported as the
        // pre-commit failure it is -- nothing has been published.
        let staged_at = match crate::win_private::final_path_of(&staged) {
            Ok(p) => p,
            Err(e) => {
                let kind = e.kind();
                return swept(
                    &staged,
                    format!(
                        "{leaf:?} was staged in {} and verified, but its own path could \
                         not be read back ({e}), so the publication was not attempted: \
                         without it a rename failure could not afterwards be told from a \
                         rename that took effect",
                        self.dir.display()
                    ),
                    kind,
                );
            }
        };
        // The destination, in the same spelling the kernel just used for the
        // directory. Derived from the measured path rather than joined onto
        // `self.dir`, so the comparison below is like with like.
        let destination = staged_at.with_file_name(leaf);

        // ================= THE COMMIT POINT =================
        // Past this line the entry is in the queue and a consumer may act on
        // it at any moment. Nothing below deletes it.
        match commit_rename(&staged, leaf, replace, fault) {
            Ok(()) => {
                // Best effort, and through the handle: a directory handle
                // opened for reading cannot always be flushed, and a failure
                // here means the publication is not yet durable, never that
                // it did not happen.
                let _ = handle.sync_all();
                Published::Committed
            }
            Err(e) => {
                // EXACT ERROR INFORMATION, PRESERVED. The OS number is taken
                // from the failing operation and from nothing else: cycle 15
                // found this module reading `last_os_error()` AFTER its own
                // cleanup had made a syscall, so the number reported belonged
                // to the cleanup.
                let kind = e.kind();
                let raw = e
                    .raw_os_error()
                    .map(|n| format!(" (os error {n})"))
                    .unwrap_or_default();
                // WHETHER THE NAME WAS TAKEN IS MEASURED, NOT ASSUMED. A
                // handle keeps naming its object, so asking the object what
                // it is called now distinguishes a rename that failed from
                // one that reported failure after taking effect.
                match probe_final_path(&staged, fault, &staged_at) {
                    // THE DESTINATION, EXACTLY. Same directory, same leaf:
                    // the rename took effect and reported failure.
                    Ok(now) if same_object_path(&now, &destination) => Published::Committed,
                    // THE STAGING PATH, EXACTLY. Nothing was published, and
                    // the staged object is swept with the truth about
                    // whether the sweep worked.
                    Ok(now) if same_object_path(&now, &staged_at) => swept(
                        &staged,
                        format!(
                            "publishing {leaf:?} in {} failed: {e}{raw}. The staged object \
                             was measured to be exactly where it was staged ({}), so \
                             whatever was already at {leaf:?} is untouched",
                            self.dir.display(),
                            staged_at.display()
                        ),
                        kind,
                    ),
                    // NEITHER. CYCLE 19: this is no longer reported as "not
                    // committed" and the object is no longer deleted. The
                    // object is somewhere this function did not put it, which
                    // says nothing about whether the destination name was
                    // taken -- and deleting an object whose relationship to a
                    // committed entry is unknown is the cycle-17 defect again.
                    Ok(now) => Published::Indeterminate(io::Error::new(
                        kind,
                        format!(
                            "publishing {leaf:?} in {} failed: {e}{raw}, and the staged \
                             object is now at {}, which is neither the destination ({}) \
                             nor where it was staged ({}). Whether {leaf:?} was taken by \
                             this call is UNKNOWN. The object is not deleted. Treat \
                             {leaf:?} as possibly published and do not retry this id.",
                            self.dir.display(),
                            now.display(),
                            destination.display(),
                            staged_at.display()
                        ),
                    )),
                    // BOTH FACTS ARE UNKNOWN, so neither is claimed. The
                    // staged object is NOT deleted here: if the rename did
                    // take effect, deleting it would destroy a committed
                    // entry a consumer may hold, which is the cycle-17
                    // defect in a new costume.
                    Err(probe) => Published::Indeterminate(io::Error::new(
                        kind,
                        format!(
                            "publishing {leaf:?} in {} failed: {e}{raw}, and the staged \
                             object's current name could not be read ({probe}), so whether \
                             {leaf:?} was taken by this call is UNKNOWN. It is not deleted, \
                             because deleting a committed entry a consumer may already hold \
                             would be worse than leaving one. Treat {leaf:?} as possibly \
                             published and do not retry this id.",
                            self.dir.display()
                        ),
                    )),
                }
            }
        }
    }

    #[cfg(not(windows))]
    pub(super) fn publish(&self, leaf: &std::ffi::OsStr, bytes: &[u8]) -> io::Result<()> {
        write_atomic(&self.dir.join(leaf), bytes, true)
    }

    #[cfg(not(windows))]
    pub(super) fn write_replacing(&self, leaf: &std::ffi::OsStr, bytes: &[u8]) -> io::Result<()> {
        write_atomic(&self.dir.join(leaf), bytes, false)
    }

    /// CYCLE 19, PRIORITY 1: the same two outcomes this build can tell apart.
    ///
    /// `Indeterminate` IS NEVER PRODUCED HERE, and that is a statement about
    /// this build rather than about the operation. `write_atomic` is the
    /// portable path; it is not the participant platform, and nobody has
    /// measured what its rename reports after taking effect. The three-outcome
    /// type is shared so that the callers -- which are not platform-specific
    /// -- have one shape to handle, not so that this build can claim a
    /// precision it has not established.
    #[cfg(not(windows))]
    pub(super) fn publish_reporting(&self, leaf: &std::ffi::OsStr, bytes: &[u8]) -> Published {
        match self.publish(leaf, bytes) {
            Ok(()) => Published::Committed,
            Err(e) => Published::NotCommitted(e),
        }
    }

    #[cfg(not(windows))]
    pub(super) fn write_replacing_reporting(
        &self,
        leaf: &std::ffi::OsStr,
        bytes: &[u8],
    ) -> Published {
        match self.write_replacing(leaf, bytes) {
            Ok(()) => Published::Committed,
            Err(e) => Published::NotCommitted(e),
        }
    }

    /// Remove entries this build recognises once they are older than the age
    /// `age_limit` gives for their name, through the handle.
    ///
    /// WHAT IT SWEEPS. The staging names this build writes
    /// ([`STAGING_PREFIX`]), and the `<id>.<kind>.tmp` names the previous
    /// build wrote -- a participant upgrading into this one may have left
    /// some, and a sweep that stopped recognising them would leave them for
    /// ever. Nothing else is touched: a name this build does not recognise
    /// is somebody else's and is left where it is.
    ///
    /// THE AGE COMES OUT OF THE LISTING. `LastWriteTime` is 100-nanosecond
    /// ticks since 1601, so the cutoff is computed in those units rather than
    /// the entry's time being converted -- which keeps the comparison exact
    /// and needs no second look at the file.
    #[cfg(windows)]
    pub(super) fn drop_aged(&self, age_limit: impl Fn(&str) -> Option<Duration>) {
        self.drop_aged_after_listing(age_limit, || {});
    }

    /// [`Queue::drop_aged`], with a seam between the LISTING and the OPENS.
    ///
    /// CYCLE 19, PRIORITY 3. The race the cycle-18 review names -- "a
    /// different already-old object at that leaf can pass the age check" --
    /// happens between enumerating a directory and opening one of its
    /// entries. No fixture can be scheduled into that window from outside,
    /// so the window is given a name and the test writes into it.
    ///
    /// `after_listing` runs ONCE, after the entries are in hand and before
    /// any of them is opened. Every non-test caller passes `|| {}`, so the
    /// shipping path IS this function with an empty closure inlined: there is
    /// no second implementation that could drift from the one under test,
    /// which is the mistake cycle 16 found when verification code had been
    /// passing while wrong.
    #[cfg(windows)]
    pub(super) fn drop_aged_after_listing(
        &self,
        age_limit: impl Fn(&str) -> Option<Duration>,
        after_listing: impl FnOnce(),
    ) {
        /// Seconds between 1601-01-01 and the Unix epoch.
        const UNIX_EPOCH_IN_FILETIME_SECS: u64 = 11_644_473_600;
        let Ok(handle) = self.bound() else {
            return;
        };
        let Ok(entries) = crate::win_nt::entries_in(handle) else {
            return;
        };
        // THE SEAM. The listing is in hand and nothing has been opened yet,
        // so this is the earliest point at which a replacement can be put at
        // a name the listing already reported.
        after_listing();
        let Ok(now) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) else {
            return;
        };
        // THE VOLUME THE LISTING CAME FROM, read from the directory handle
        // once. A file reference is unique on a volume and not between
        // volumes, so comparing references without comparing volumes is
        // comparing two numbers and hoping. Cannot be read: sweep nothing --
        // the sweep's whole job is deletion, and deletion is the operation
        // that must not proceed on an unverified premise.
        let Ok((volume, _)) = crate::win_nt::identity_of(handle) else {
            return;
        };
        for e in entries {
            if !e.is_regular_file() {
                continue;
            }
            let Some(name) = e.name.to_str() else {
                continue;
            };
            let Some(limit) = age_limit(name) else {
                continue;
            };
            // THE ENTRY'S OWN TIME, out of the record the listing returned.
            // A negative tick count cannot be turned into a Unix second and
            // a clock that has gone backwards must not make everything look
            // ancient, so both are skipped rather than guessed at.
            let ticks = u64::try_from(e.last_write).unwrap_or(0);
            let written = (ticks / 10_000_000).saturating_sub(UNIX_EPOCH_IN_FILETIME_SECS);
            if written == 0 || now.as_secs() <= written {
                continue;
            }
            if now.as_secs() - written > limit.as_secs() {
                // THE AGE IS RE-READ FROM THE OBJECT THAT IS DELETED, cycle 18.
                //
                // The cycle-17 review asked that this verify the opened
                // object's identity and age before disposal. Until now the
                // age came out of the LISTING and the removal went by NAME:
                // two lookups, and between them a producer can publish a new
                // request. A fresh entry would then be deleted on the
                // strength of a vanished one's timestamp.
                //
                // Opening the leaf once and asking THAT HANDLE how old it is
                // makes identity and age properties of a single object, and
                // `delete_by_handle` disposes of that same object rather than
                // of whatever currently answers to the name.
                let Ok(f) =
                    crate::win_nt::open_in(handle, &e.name, crate::win_nt::Open::ExistingForDelete)
                else {
                    continue;
                };
                // IDENTITY FIRST, AND IT IS THE NEW CHECK. CYCLE 19,
                // PRIORITY 3, for the cycle-18 review's Medium finding.
                //
                // Cycle 18 re-read the AGE from the opened handle and
                // believed that closed the race. It closes half of it. A
                // FRESH replacement is caught, because a file written a
                // moment ago is not old. A DIFFERENT ALREADY-OLD object at
                // the same leaf is not caught at all -- and one is easy to
                // come by, because a copy that preserves its source's
                // modification time is old the instant it exists. That
                // object would be deleted on the strength of a decision
                // taken about an object that is already gone.
                //
                // The listing now carries `FileId`, so the question has an
                // answer that does not depend on the name: is this handle
                // open on the object the listing described? `false` for any
                // unknown -- no reference in the record, none from the
                // handle, a zero, another volume -- and an unknown leaves
                // the object alone.
                if !e.is_same_object_as(&f, volume) {
                    continue;
                }
                // AND THE AGE AGAIN, THROUGH THAT SAME PROVEN HANDLE. Kept
                // from cycle 18 and not replaced by the identity check: the
                // two answer different questions, and a sweep wants both
                // true of one object. Reading it from the handle rather than
                // from the listing is what makes it a property of the object
                // being deleted.
                let still_old = f
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .is_some_and(|d| now.as_secs().saturating_sub(d.as_secs()) > limit.as_secs());
                if still_old {
                    let _ = crate::win_nt::delete_by_handle(&f);
                }
            }
        }
    }

    #[cfg(not(windows))]
    pub(super) fn drop_aged(&self, age_limit: impl Fn(&str) -> Option<Duration>) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for e in entries.flatten() {
            let Ok(name) = e.file_name().into_string() else {
                continue;
            };
            let Some(limit) = age_limit(&name) else {
                continue;
            };
            let old = fs::symlink_metadata(e.path())
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > limit);
            if old {
                let _ = fs::remove_file(e.path());
            }
        }
    }

    /// Is `name` a temporary this build or its predecessor left behind?
    ///
    /// BOTH SHAPES. The staging names this build writes ([`STAGING_PREFIX`]),
    /// and the `<id>.<kind>.tmp` names the previous build wrote -- a
    /// participant upgrading into this one may have left some, and a sweep
    /// that stopped recognising them would leave them for ever. Nothing else
    /// is ours: a name this build does not recognise belongs to somebody else
    /// and is left where it is.
    pub(super) fn is_our_temporary(name: &str) -> bool {
        (name.starts_with(STAGING_PREFIX) && name.ends_with(".tmp"))
            || name
                .strip_suffix(".tmp")
                .and_then(|n| n.split_once('.'))
                .is_some_and(|(id, kind)| {
                    is_request_id(id) && matches!(kind, "request" | "signed" | "result")
                })
    }

    /// Remove `leaf` from the verified directory, by handle.
    ///
    /// `Open::ExistingForDelete` asks for `DELETE` and opens the LINK rather
    /// than following it, so a reparse point left at the name is removed as
    /// the link it is instead of reaching through to whatever it names.
    #[cfg(windows)]
    pub(super) fn remove(&self, leaf: &std::ffi::OsStr) -> io::Result<()> {
        let handle = self.bound()?;
        let f = crate::win_nt::open_in(handle, leaf, crate::win_nt::Open::ExistingForDelete)?;
        crate::win_nt::delete_by_handle(&f)
    }

    #[cfg(not(windows))]
    pub(super) fn remove(&self, leaf: &std::ffi::OsStr) -> io::Result<()> {
        fs::remove_file(self.dir.join(leaf))
    }
}

/// A staging name no other producer can be using.
///
/// WHY NOT `<destination>.tmp`, WHICH IS WHAT `write_atomic` USED. Two
/// producers publishing the same id -- a retry, a duplicate, a replay --
/// collided on the temporary before they ever reached the destination, and
/// the loser's `fs::remove_file(&tmp)` could remove the winner's staged file
/// out from under it. The destination is still the thing that is unique and
/// exclusive; the staging name simply must not be a second place where two
/// producers meet. Process id, nanoseconds and a per-process counter: the
/// counter is what makes two requests staged inside the same clock tick
/// distinct.
///
/// The name ends in `.tmp` and does NOT end in `.request`, `.signed` or
/// `.result`, so [`Queue::ids_of_kind`] cannot see it as pending work. It is
/// swept by [`Node::prune_send_dir`] once it is older than
/// [`STALE_TMP_SECS`].
/// Do two kernel-reported paths name the same place?
///
/// CYCLE 19, PRIORITY 1. Both operands come from `GetFinalPathNameByHandleW`
/// on handles in one directory, or are derived from such a path by replacing
/// the leaf, so in every ordinary case they are byte-identical and the first
/// comparison settles it. The case-insensitive comparison is a net under
/// that, because Windows paths are case-insensitive and a kernel that
/// returned the destination in a different case than it was asked for must
/// not read as "somewhere unexpected".
///
/// IT IS DELIBERATELY NOT CLEVER. No normalising, no canonicalising, no
/// prefix stripping: a caller that cannot match exactly or by ASCII case
/// gets `false`, and `false` in the one caller there means INDETERMINATE,
/// which is the safe direction. A looser comparison here would turn an
/// unexpected location into a confident answer, which is the defect this is
/// part of fixing.
#[cfg(windows)]
fn same_object_path(a: &Path, b: &Path) -> bool {
    if a.as_os_str() == b.as_os_str() {
        return true;
    }
    let (a, b) = (
        a.as_os_str().to_string_lossy(),
        b.as_os_str().to_string_lossy(),
    );
    a.len() == b.len() && a.eq_ignore_ascii_case(&b)
}

pub(super) fn staging_leaf() -> std::ffi::OsString {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::ffi::OsString::from(format!(
        "{STAGING_PREFIX}{}-{nanos:x}-{n:x}.tmp",
        std::process::id()
    ))
}

/// What [`staging_leaf`] names start with, so the sweep can recognise one.
pub(super) const STAGING_PREFIX: &str = "staging-";

/// Ids with a file of `kind`, oldest first (modification time, then id).
#[cfg(any(not(windows), test))]
pub(super) fn ids_of_kind(dir: &Path, kind: &str) -> io::Result<Vec<String>> {
    // THE FAULT SEAM WAS WINDOWS-ONLY, SO THE CYCLE-17 PROTECTION HAD NEVER BEEN
    // VERIFIED ON LINUX -- the platform the bootstrap node runs on.
    //
    // The handle-bound variant above has carried this check since cycle 17.
    // This one did not, so `listing_fault::arm` did nothing here: the listing
    // simply succeeded and the round carried on. `sq706` caught it on the first
    // hosted Linux run that got far enough to execute it, reporting
    // `Ok(SendRound { recovered: 1, .. })` where it demanded
    // `Err(SendQueueUnreadable)`.
    //
    // TO BE CLEAR ABOUT WHAT WAS AND WAS NOT BROKEN: the production behaviour
    // here was already right -- the `?` on `read_dir` below propagates, which is
    // the cycle-17 correction itself. What was missing was any way to PROVE it,
    // so this function could have been reverted to the old
    // `let Ok(..) else { return Vec::new() }` and no Linux test could have
    // objected. The test failed loudly rather than passing vacuously, which is
    // the one good thing about how this surfaced.
    #[cfg(test)]
    if listing_fault::armed_for(dir) {
        return Err(io::Error::other(
            "listing fault injected by a test: this stands in for a native \
             enumeration error, which is the case the queue used to read as empty",
        ));
    }
    let suffix = format!(".{kind}");
    // A FAILED SCAN IS NOT AN EMPTY QUEUE -- the same correction as the
    // handle-bound variant above. This path is the non-Windows build and the
    // tests; it had the identical `let Ok(..) else { return Vec::new() }`.
    let entries = fs::read_dir(dir)
        .map_err(|e| io::Error::new(e.kind(), format!("listing {} failed: {e}", dir.display())))?;
    let mut found: Vec<(SystemTime, String)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let id = name.strip_suffix(&suffix)?;
            if !is_request_id(id) {
                return None;
            }
            let at = fs::symlink_metadata(e.path())
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            Some((at, id.to_string()))
        })
        .collect();
    found.sort();
    Ok(found.into_iter().map(|(_, id)| id).collect())
}

// ---------------------------------------------------------------------------
// The CLI side
// ---------------------------------------------------------------------------

/// Why a request could not be queued.
#[derive(Debug, PartialEq, Eq)]
pub enum QueueError {
    /// The send directory is not a real directory.
    UnsafeDir(String),
    /// [`MAX_QUEUED`] requests are already waiting.
    QueueFull,
    /// A file for this id already exists.
    DuplicateId,
    /// The file could not be written.
    Io(String),
    /// ============== THE REQUEST MAY OR MAY NOT BE QUEUED ==============
    ///
    /// CYCLE 19, PRIORITY 1. The publication was `Published::Indeterminate`:
    /// the rename reported failure and the staged object's whereabouts could
    /// not be established, so whether this id is now in the queue is
    /// genuinely unknown.
    ///
    /// IT IS NOT `Io`. `Io` means the request was not written, and a caller
    /// that is told that will retry -- which is the one thing that must not
    /// happen here, because a retry of an id that IS queued is a second
    /// instruction to spend. The string carries the operation id so the
    /// caller can reconcile it.
    Indeterminate { id: String, detail: String },
    /// An earlier attempt on this id ended indeterminate and the node has not
    /// yet reconciled it.
    ///
    /// CYCLE 19, PRIORITY 1, REQUIREMENT 3: "Preserve the operation ID and
    /// reconcile the journal and result state before allowing a retry." This
    /// is that refusal. It was `DuplicateId` in cycle 18, which told the
    /// caller the wrong thing in the one case where the difference decides
    /// whether they try again.
    Unreconciled { id: String },
}

impl core::fmt::Display for QueueError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            QueueError::UnsafeDir(d) => write!(f, "{d}"),
            QueueError::QueueFull => write!(
                f,
                "{MAX_QUEUED} send requests are already waiting; let the node catch up"
            ),
            QueueError::DuplicateId => write!(f, "a request with this id already exists"),
            QueueError::Io(e) => write!(f, "could not write the request: {e}"),
            QueueError::Indeterminate { id, detail } => write!(
                f,
                "the request {id} MAY OR MAY NOT have been queued: {detail}. Do not send \
                 it again, under this id or a new one, until this is settled. The node \
                 reconciles its queue before it signs anything new; once it has run, read \
                 {id}.result in the node's send directory, where a `status` of \
                 `submitted` or `failed` is final"
            ),
            QueueError::Unreconciled { id } => write!(
                f,
                "an earlier attempt to queue {id} ended without a definite outcome and the \
                 node has not finished reconciling it. NOTHING WAS QUEUED BY THIS CALL. \
                 Read {id}.result in the node's send directory; while its `status` is \
                 `indeterminate` the outcome is still unsettled, and this id must not be \
                 reused"
            ),
        }
    }
}

/// Queue `request` in `data_dir`'s send directory, atomically and exclusively.
///
/// CYCLE 17, PRIORITY 1. THE PRODUCER IS WHERE CODEX'S FAILURE WAS: the
/// independent concurrent-sender test failed with Win32 error 5 at the
/// `fs::hard_link` this function used to reach through `write_atomic`. Every
/// step is now taken through one [`Queue`] -- opened once, verified once,
/// and carried -- instead of four separate resolutions of the same name.
pub fn queue_request(data_dir: &Path, request: &SendRequestFile) -> Result<(), QueueError> {
    let dir = send_dir(data_dir);
    ensure_send_dir(&dir).map_err(|e| QueueError::UnsafeDir(e.to_string()))?;
    let queue = Queue::open(&dir).map_err(QueueError::UnsafeDir)?;
    // A QUEUE THAT CANNOT BE COUNTED IS NOT AN EMPTY ONE. Refusing to queue is
    // the fail-closed direction: the alternative is accepting an unbounded
    // number of requests into a directory this process cannot read.
    if queue
        .ids_of_kind("request")
        .map_err(|e| QueueError::Io(e.to_string()))?
        .len()
        >= MAX_QUEUED
    {
        return Err(QueueError::QueueFull);
    }
    // ADVISORY, AND SAID SO. Two producers can both pass this and only one of
    // them can publish: the refusal that MATTERS is the no-replace rename
    // below, which is a single kernel operation. This check is here so the
    // ordinary duplicate -- a retried CLI invocation, a request already
    // answered -- is named accurately rather than reported as a collision on
    // a name the caller cannot see.
    // FAILS CLOSED, THOUGH IT IS ADVISORY. CYCLE 21, PRIORITY 3.
    //
    // This was `.any(|k| queue.holds(..))`. The no-replace rename below is
    // still the refusal that matters for the `.request` name, and
    // `handle_request` is still what refuses an id that already has an answer
    // -- so a lossy answer here was not the double-spend path. It was
    // something smaller and still wrong: an existence check that cannot be
    // made reported "not a duplicate", and the caller was then told whatever
    // the rename happened to say about a DIFFERENT name. An operation whose
    // `.signed` or `.result` cannot be interrogated is not established to be
    // absent, and saying so is both safer and more honest than guessing.
    let mut unestablished: Option<(String, String)> = None;
    let already_there = ["request", "signed", "result"].iter().any(|k| {
        match queue.holds_established(&leaf_for(&request.id, k)) {
            Ok(present) => present,
            Err(e) => {
                unestablished = Some(((*k).to_string(), e.to_string()));
                // Stop the scan: the answer is already not "absent".
                true
            }
        }
    });
    if let Some((kind, detail)) = unestablished {
        return Err(QueueError::Io(format!(
            "whether {}.{kind} already exists could not be established ({detail}), so \
             this node cannot tell a new operation from a repeat of one it may already \
             have signed. Nothing was queued.",
            request.id
        )));
    }
    if already_there {
        // WHICH KIND OF "ALREADY THERE" IS IT? CYCLE 19, PRIORITY 1,
        // REQUIREMENT 3. An id whose last attempt ended INDETERMINATE is not
        // a duplicate; it is an operation waiting to be reconciled, and
        // telling the caller "a request with this id already exists" invites
        // them to pick a new id and send the payment again -- while the first
        // one may still be in the queue, signed and about to be admitted.
        //
        // The result file is read and PARSED, not merely counted. A result
        // that cannot be read is not evidence of anything, so it falls
        // through to the duplicate answer below, which refuses either way:
        // nothing is queued by this call in any of these branches.
        let indeterminate = queue
            .read(&leaf_for(&request.id, "result"), MAX_RESULT_BYTES)
            .ok()
            .and_then(|b| serde_json::from_slice::<SendResultFile>(&b).ok())
            .is_some_and(|r| r.status == SendStatus::Indeterminate);
        return Err(if indeterminate {
            QueueError::Unreconciled {
                id: request.id.clone(),
            }
        } else {
            QueueError::DuplicateId
        });
    }
    let bytes = serde_json::to_vec_pretty(request).map_err(|e| QueueError::Io(e.to_string()))?;
    // THE THREE OUTCOMES REACH THE CALLER. CYCLE 19, PRIORITY 1.
    //
    // This was `queue.publish(..)`, which is `place_reporting(..).into_result()`
    // -- and the cycle-18 review's finding is that the flattening happens
    // right here, on the producer side of a payment. `Indeterminate` arrived
    // as an `io::Error` and was reported as `QueueError::Io`, whose own
    // message is "could not write the request": a caller reading that retries.
    match queue.publish_reporting(&leaf_for(&request.id, "request"), &bytes) {
        Published::Committed => Ok(()),
        // `STATUS_OBJECT_NAME_COLLISION` through `RtlNtStatusToDosError`. The
        // request that is already there is untouched, which is the whole point
        // of publishing with `ReplaceIfExists = FALSE`.
        Published::NotCommitted(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            Err(QueueError::DuplicateId)
        }
        Published::NotCommitted(e) => Err(QueueError::Io(e.to_string())),
        Published::Indeterminate(e) => Err(QueueError::Indeterminate {
            id: request.id.clone(),
            detail: e.to_string(),
        }),
    }
}

/// The node's answer to request `id`, once there is one.
/// What was found where the node's answer to a send request would be.
///
/// THREE OUTCOMES, NOT TWO -- the same correction [`super::query::QueryReply`]
/// received in cycle 14, applied here in cycle 16 because it was not.
#[derive(Debug)]
pub enum SendReply {
    /// No answer file yet. Keep waiting.
    NotYet,
    /// Something is there and it is not this request's answer. Never treated
    /// as an answer and never treated as silence.
    Unusable(String),
    /// ===== CYCLE 27, PRIORITY 2 requirement 5 =====
    ///
    /// THE ANSWER FILE IS THIS REQUEST.S AND IT CONTRADICTS ITSELF, so there
    /// is no outcome to report. Deliberately NOT `Unusable`, which means "not
    /// this request's answer" -- this one IS, by id and version, and that is
    /// why it cannot be dismissed as somebody else's. And deliberately not
    /// `Answer`, because every caller of `answer()` goes on to state what the
    /// payment did.
    Unresolved(String),
    /// An answer whose version and id are this request's.
    Answer(Box<SendResultFile>),
}

impl SendReply {
    /// The answer, if there is a usable one.
    pub fn answer(self) -> Option<SendResultFile> {
        match self {
            SendReply::Answer(r) => Some(*r),
            _ => None,
        }
    }
    /// Is this still the ordinary "the node has not answered yet"?
    pub fn is_not_yet(&self) -> bool {
        matches!(self, SendReply::NotYet)
    }
}

/// The node's answer to send request `id`, once there is one.
///
/// CYCLE 16, PRIORITY 2. THREE DEFECTS IN THE FOUR LINES THIS REPLACES:
///
/// ```text
///     let bytes = read_bounded(&file_for(&send_dir(data_dir), id, "result"),
///                              MAX_RESULT_BYTES).ok()?;
///     serde_json::from_slice(&bytes).ok()
/// ```
///
///   * IT READ BY PATH, through an object nothing had checked. The query side
///     of this rendezvous was bound to a verified directory handle in cycle 14
///     and this one was left behind -- so the channel that reports what a
///     TRANSACTION did was the less careful of the two.
///   * `.ok()?` TURNED EVERY REFUSAL INTO SILENCE. A symlink or a directory
///     where the answer belongs, a file too large, a file this account did not
///     write: all of them became `None`, which the caller polls through and
///     then reports as a timeout. That is the exact defect cycle 14 removed
///     from `read_query_result`, with the same cause and the same symptom.
///   * THE PARSED REPLY WAS NEVER CHECKED AGAINST THE REQUEST. Neither
///     `version` nor `id` was looked at, so a `.result` whose `id` names a
///     DIFFERENT request was accepted as the answer to this one -- and that
///     answer carries `status`, `txid` and `amount_stardust`, which is what
///     the operator is told their payment did.
///
/// ON REPLAY, WHICH IS WHAT THE ID CHECK ACTUALLY CLOSES. A request id is 128
/// bits from `OsRng` and is never reused ([`new_request_id`]), so a reply
/// cannot be prepared in advance for an id nobody has seen, and a leftover
/// `.result` from an earlier request can never match a later one. Replay of a
/// stale reply is therefore closed by the id -- PROVIDED the id in the file is
/// compared with the id being asked about, which is what was missing. No new
/// nonce field is introduced: it would duplicate a property the id already
/// has, at the cost of a protocol version that every older message would fail
/// to report intelligibly.
///
/// WHAT NONE OF THIS ESTABLISHES is WHICH PROCESS of this account wrote the
/// answer. A protected owner-only directory shows that no OTHER ACCOUNT could
/// have, and nothing more; that limitation is recorded as a participant-release
/// blocker rather than papered over here.
pub fn read_result(data_dir: &Path, id: &str) -> SendReply {
    if !is_request_id(id) {
        return SendReply::Unusable("the request id is not a well-formed one".to_string());
    }
    // BOUND, NOT JUDGED HERE (cycle 17). See [`Queue::bind_for_reading`] for
    // why the judgement belongs to the read and not to the binding: a reader
    // that refuses an unprotected directory before looking turns "the node
    // has not answered yet" into an error, which is the ordinary case.
    //
    // A directory that cannot even be OPENED is the same answer the old
    // reader gave for it -- `ReadError::Io`, which this caller polls through.
    let Ok(queue) = Queue::bind_for_reading(&send_dir(data_dir)) else {
        return SendReply::NotYet;
    };
    let bytes = match queue.read(&leaf_for(id, "result"), MAX_RESULT_BYTES) {
        Ok(b) => b,
        // THE ORDINARY CASE, and the caller polls. `Io` is "gone, or
        // unreadable", which the reader cannot tell apart and which is
        // overwhelmingly a node that has not answered yet.
        Err(ReadError::Io) => return SendReply::NotYet,
        Err(ReadError::Unsafe) => {
            return SendReply::Unusable(
                "the answer's path is not a regular file -- something is there that was put                  there, and it was not followed"
                    .to_string(),
            );
        }
        Err(ReadError::TooLarge) => {
            return SendReply::Unusable(
                "what is where the answer belongs is larger than any answer this build                  writes, and it was not read"
                    .to_string(),
            );
        }
        Err(ReadError::Untrusted) => {
            return SendReply::Unusable(
                "what is where the answer belongs is in a directory this account did not                  write it through, so it is not this node's answer"
                    .to_string(),
            );
        }
    };
    // THE VERSION FIRST, out of a shape that has only a version in it, so a
    // file of a protocol this build has never heard of can still be REPORTED
    // rather than becoming an unexplained parse failure. Cycle 11 learned this
    // on the query side; the same two-step parse is used here.
    #[derive(serde::Deserialize)]
    struct VersionProbe {
        version: u32,
    }
    let probe: VersionProbe = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(_) => {
            return SendReply::Unusable(
                "what is where the answer belongs is not an answer at all".to_string(),
            );
        }
    };
    if probe.version != SEND_VERSION {
        return SendReply::Unusable(format!(
            "the answer has version {}, this build reads {SEND_VERSION}",
            probe.version
        ));
    }
    let r: SendResultFile = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(e) => {
            return SendReply::Unusable(format!("the answer could not be read: {e}"));
        }
    };
    if r.id != id {
        return SendReply::Unusable(format!(
            "it answers request {:?}, not the one that was sent",
            r.id
        ));
    }
    // ===== CYCLE 27, PRIORITY 2 requirements 2, 3 and 5 =====
    //
    // THE PUBLIC READER NOW ASKS THE SAME QUESTION THE RECOVERY PATH ASKS.
    // Everything above this line checks that the file IS this request's
    // answer -- its path, its size, its provenance, its version, its id. None
    // of it asked whether the answer MEANS anything, so a record claiming
    // admission while naming no transaction was handed to the CLI, which
    // printed "sent" above an empty txid line.
    if !mutations::cli_reader_coherence_skipped() {
        if let Some(why) = status_txid_coherence(r.status, r.txid.as_deref()) {
            return SendReply::Unresolved(why);
        }
    }
    SendReply::Answer(Box::new(r))
}

// ---------------------------------------------------------------------------
// The node side
// ---------------------------------------------------------------------------

/// What one call to [`Node::process_send_requests`] did.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct SendRound {
    /// Journals re-admitted after a restart.
    pub recovered: usize,
    /// Requests that produced a transaction in the mempool.
    pub submitted: usize,
    /// Requests refused.
    pub failed: usize,
    /// Leftovers dropped because they already had an answer.
    pub dropped: usize,
    /// Requests whose journal publication ended INDETERMINATE: signed, not
    /// admitted, and answered with a non-terminal result. CYCLE 19.
    pub indeterminate: usize,
    /// Journals this round could not give a verified terminal disposition.
    /// While this is non-zero, recovery stays pending and nothing is signed.
    /// CYCLE 19.
    pub unresolved: usize,
    /// Transactions admitted this round whose terminal reply is NOT known to
    /// have been written. Counted separately from `submitted` because the
    /// difference is the whole point: the transaction is in the mempool and
    /// the caller has not been told. CYCLE 20.
    pub admitted_unreported: usize,
    /// Retirements this round could not complete because the replacement
    /// tombstone was NOT established -- its publication was refused, was
    /// INDETERMINATE, or could not be read back afterwards. CYCLE 24,
    /// PRIORITY 1 requirement 6: *"retain the legacy result and mark
    /// retirement unresolved."* This counter is the mark.
    ///
    /// NOT FOLDED INTO `unresolved`, which is about JOURNALS and gates
    /// signing while it is non-zero. A retirement that did not complete
    /// must not stop a node sending: the operation it failed to retire is
    /// still fully recorded, because the whole point of the correction is
    /// that the answer is still on disk. Collapsing the two would turn a
    /// storage retry into a payment outage.
    pub retirements_unresolved: usize,
}

/// pub(crate) and Debug because `accept_authorized_send` is `pub(crate)` and
/// returns it: a private type in a crate-visible signature cannot be matched by
/// the control that drives it, and a status that cannot be printed makes a
/// failing assertion say nothing.
#[derive(Debug)]
pub(crate) enum Handled {
    Submitted,
    Failed,
    Dropped,
    /// CYCLE 19: signed, journal publication indeterminate, nothing admitted,
    /// a non-terminal answer written, recovery left pending.
    Indeterminate,
    /// CYCLE 19: this journal has no verified terminal disposition, so
    /// recovery is NOT complete and no new request may be signed. The journal
    /// file is left exactly where it is.
    Unresolved,
    /// CYCLE 20, PRIORITY 1, REQUIREMENT 2: THE TRANSACTION IS ADMITTED AND
    /// THE TERMINAL REPLY IS NOT KNOWN TO BE ON DISK.
    ///
    /// Deliberately NOT `Submitted`. Admission and reply publication are two
    /// different events, and cycle 19 collapsed them on exactly the paths
    /// where it mattered most. `answer` was given a three-outcome return type
    /// and its own doc-comment says "the outcome reaches a caller that acts
    /// on it" -- true of `refuse`, and false of BOTH success paths, which
    /// called it for effect and returned `Submitted` regardless.
    ///
    /// What that cost, end to end: `Submitted` cleared the request-removal
    /// guards, so the instruction was deleted; `prune_send_dir` then dropped
    /// the journal as soon as the transaction settled, because it asked only
    /// whether the transaction was finished and never whether anyone had been
    /// told. The money had moved and no durable record of the instruction
    /// remained -- and `process_send_requests` treats "no answer at all" as
    /// nothing outstanding, so the operation did not even show up as a
    /// problem.
    ///
    /// In this state the request file AND the journal are both kept and
    /// recovery is left pending. `finish_from_journal` is already the repair:
    /// it re-admits (an already-admitted transaction is tolerated once it is
    /// on chain) and writes the reply again, on a later round or after a
    /// restart. Nothing new is signed until it succeeds.
    AdmittedUnreported,
}

/// Where a journaled transaction stands on the active chain. Judged from the
/// chain itself: the running node's wallet is refreshed from the UTXO set and
/// keeps no history of blocks it pulled.
///
/// `pub(crate)` SINCE CYCLE 22 so that the Priority 2 tests, which live beside
/// the node fixtures in `econ_node::tests` rather than in this module, can
/// name the classification they are asserting about. Nothing outside this
/// crate can see it and no production caller outside this module exists.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum OnChain {
    /// An output of it is unspent at this height.
    Confirmed(u64),
    /// ESTABLISHED to have been in a block at this height, with nothing of it
    /// left unspent. A payment that happened, and whose outputs have since
    /// moved on.
    ConfirmedSpent(u64),
    /// ESTABLISHED never to have been in a block on the active chain, while
    /// its inputs are spent by something else. A conflict won; THIS
    /// transaction did not pay, and re-sending these bytes never will.
    Replaced,
    /// Its inputs are spent, it is not pending, no output of it is left --
    /// and this node CANNOT establish whether it was ever in a block.
    ///
    /// Carries why, because an operator reading "unresolved" needs to know
    /// whether to turn an index on or wait for one to catch up.
    Ambiguous(String),
    /// Neither: pending, or waiting to be re-sent.
    Unconfirmed,
}

/// What the mempool did with a transaction this node asked it to admit.
///
/// CYCLE 21, PRIORITY 2. Two shapes, because `Mempool::admit` has two success
/// shapes and they mean opposite things about whether a payment can happen.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Admission {
    /// In the mempool as a candidate for a block -- newly admitted, or
    /// already held.
    Candidate,
    /// BUFFERED AS AN ORPHAN: some inputs are not available, so this is not a
    /// candidate for any block and cannot confirm unless they appear. Carries
    /// the outpoints the mempool could not find, because an operator's first
    /// question is which input went missing.
    Orphan(Vec<OutPoint>),
}

impl OnChain {
    /// Is this transaction ESTABLISHED to have been confirmed on this chain?
    ///
    /// ============ CYCLE 21, PRIORITY 2 ============
    ///
    /// THE VARIANT THIS REPLACES WAS A CONFLATION, and its own doc comment
    /// said so without noticing: `Gone` meant "confirmed and spent onward, OR
    /// replaced by a conflict. Final either way." Those two are final in
    /// opposite directions. One is a payment that happened; the other is a
    /// payment that never happened and never will, because a different
    /// transaction took its inputs.
    ///
    /// `finish_from_journal` then wrote `let confirmed = self.on_chain(&tx)?
    /// != OnChain::Unconfirmed`, so a variable named `confirmed` was true for
    /// a transaction that was never in a block; the admission refusal was
    /// swallowed on the strength of it and `Submitted` was published.
    /// `sq731` measured that answer being written for the loser of a
    /// double-spend, naming its txid, with `error: None`.
    ///
    /// THE PREDICATE IS NAMED FOR WHAT IT ESTABLISHES, not for what is left
    /// over after excluding one variant. A new variant added later is not
    /// confirmation until someone says it is, which is the opposite of the
    /// `!= Unconfirmed` shape it replaces.
    fn is_confirmed_payment(&self) -> bool {
        matches!(self, OnChain::Confirmed(_) | OnChain::ConfirmedSpent(_))
    }

    /// Is this transaction's fate settled well enough to drop the journal
    /// that is the only copy of its signed bytes?
    ///
    /// `Replaced` is FINAL and is deliberately NOT settled here: the
    /// operation behind it has no terminal answer it could have earned, and
    /// the journal is the evidence an operator needs to see what was signed.
    /// Directive Priority 2 requirement 7 -- "prevent journal pruning while
    /// transaction outcome or terminal reply publication remains unresolved".
    fn settles_the_journal(&self, tip: u64) -> bool {
        match self {
            OnChain::Confirmed(h) => tip.saturating_sub(*h).saturating_add(1) >= SETTLED_DEPTH,
            // THE SAME DEPTH, ON BOTH CONFIRMED STATES. CYCLE 22, PRIORITY 2
            // requirement 6 -- "apply the required confirmation depth
            // consistently to both `Confirmed` and `ConfirmedSpent` before
            // journal retirement".
            //
            // WHAT STOOD HERE WAS `ConfirmedSpent(_) => true`: the height was
            // carried in the variant FOR THIS COMPARISON and the arm
            // discarded it with `_`. So a journal was retired at ANY depth --
            // including one block -- as soon as the transaction's outputs had
            // been spent onward, while the identical transaction with an
            // unspent output had to reach `SETTLED_DEPTH`. `sq751` measured
            // exactly that pair on the frozen source: one block deep,
            // `Confirmed` keeps the journal and `ConfirmedSpent` drops it.
            //
            // THE DEPTH IS THE POINT OF THE RULE AND IT DOES NOT DEPEND ON
            // WHO SPENT THE OUTPUTS. A reorganization that unseats the block
            // unseats it whether or not something later spent from it; in
            // fact a spend ON TOP of a shallow block is additional work that
            // the same reorganization also discards. Discarding the height
            // here made the journal -- the only copy of the signed bytes --
            // collectable in the one window where it is most likely to be
            // needed.
            OnChain::ConfirmedSpent(h) => {
                // `mutations::spent_depth_removed()` restores the frozen
                // `ConfirmedSpent(_) => true`, which is what `sq756` arms.
                mutations::spent_depth_removed()
                    || tip.saturating_sub(*h).saturating_add(1) >= SETTLED_DEPTH
            }
            OnChain::Replaced | OnChain::Ambiguous(_) | OnChain::Unconfirmed => false,
        }
    }
}

impl Node {
    /// Handle waiting send requests: first, once per process, re-admit every
    /// journaled transaction; then at most [`REQUESTS_PER_ROUND`] requests,
    /// oldest first; then tidy up. Called by the run loop every iteration.
    pub fn process_send_requests(&mut self, now_unix: u64) -> Result<SendRound, NodeError> {
        let dir = send_dir(&self.config.data_dir);
        let mut round = SendRound::default();
        if !is_real_dir(&dir) {
            // Nothing can be journaled where there is no directory, and a
            // directory that is really a symlink is never followed. Nothing is
            // CREATED here either: the producer creates the queue, narrowed,
            // and a consumer that creates its own input would be creating the
            // very thing it is supposed to be checking.
            //
            // AND RECOVERY IS NOT MARKED COMPLETE HERE. CYCLE 19, PRIORITY 1.
            //
            // Cycle 18 wrote `self.send_recovered = true` on this line, and
            // the cycle-18 review's words for it are exact: "`process_send_requests`
            // sets `send_recovered` when its initial directory predicate
            // fails... Never mark recovery complete simply because the queue
            // is absent, replaced, unreadable or partially scanned."
            //
            // ABSENT IS NOT EMPTY. The queue is a directory this process does
            // not own the lifetime of: it can be absent because no producer
            // has ever run, and it can be absent because it was renamed away
            // -- taking outstanding journals with it -- between two rounds of
            // a running node. One round of the second case was enough to
            // record recovery as done for the life of the process.
            //
            // LEAVING IT PENDING COSTS NOTHING HERE, which is worth saying so
            // nobody "fixes" it back: no requests can be read from a
            // directory that does not exist, so there is nothing to sign and
            // nothing to block. When a producer creates the queue, the scan
            // below runs against the queue that actually exists.
            return Ok(round);
        }
        // THE AUTHORIZATION BOUNDARY, BEFORE ANY REQUEST IS READ.
        //
        // Held for the whole round, so the directory cannot be renamed or
        // removed between the check and the reads, and so every file below is
        // opened inside the object that was checked rather than at a name that
        // is resolved again. A queue that cannot be established is not
        // consumed: nothing is read, nothing is answered, nothing is signed.
        //
        // REPORTED ONCE. The run loop calls this every iteration, and a queue
        // on a permissive data directory would otherwise fill the log with one
        // identical line per iteration -- which is how a real warning gets
        // ignored. The flag is cleared the moment the boundary holds, so a
        // directory the operator fixes is picked up and a directory that breaks
        // again is reported again.
        //
        // AND IT IS NOW USED, NOT MERELY HELD (cycle 17). It was
        // `let _lease = queue_boundary(&dir)`, and everything after it went
        // back to `dir` -- `fs::read_dir`, `OpenOptions::open`, `fs::rename`,
        // `fs::hard_link`, `fs::remove_file`. The lease stops the directory
        // being renamed out from under the round; it does not stop an
        // ANCESTOR being swapped, after which every one of those addresses a
        // directory nobody checked. `Queue` is the handle with the operations
        // on it.
        let queue = match Queue::open(&dir) {
            Ok(queue) => {
                self.send_queue_refused = false;
                queue
            }
            Err(why) => {
                let first = !self.send_queue_refused;
                self.send_queue_refused = true;
                return if first {
                    Err(NodeError::SendQueueUnsafe(why))
                } else {
                    Ok(round)
                };
            }
        };
        // JOURNAL RECOVERY STAYS PENDING UNTIL A COMPLETE SCAN SUCCEEDS.
        //
        // The cycle-17 review's finding: `ids_of_kind` returned an empty
        // vector when the native listing failed, this loop then ran zero
        // times, and `send_recovered = true` recorded recovery as done. A
        // node that could not read its own queue would never replay a signed
        // journal entry again, for the life of the process.
        //
        // The scan's error now reaches here and ends the round. `send_recovered`
        // is set ONLY after a scan that succeeded and whose entries were all
        // replayed, so the next round tries again.
        if !self.send_recovered {
            let signed = queue
                .ids_of_kind("signed")
                .map_err(|e| NodeError::SendQueueUnreadable(e.to_string()))?;
            // A SCAN THAT SUCCEEDED IS NOT A RECOVERY THAT FINISHED. CYCLE
            // 19, PRIORITY 1: "A completed listing does not mean every
            // journal was resolved. Keep recovery pending until the verified
            // queue and each outstanding journal have a known disposition."
            //
            // `self.send_recovery_unresolved` is cleared first so that this
            // round's answer is this round's: a journal an operator has since
            // dealt with must not leave a stale reason behind, and one that
            // is still unresolved sets it again below.
            self.send_recovery_unresolved = None;
            let mut unresolved = 0usize;
            for id in signed {
                match self.finish_from_journal(&queue, &id, now_unix)? {
                    // NO DISPOSITION. The journal is left exactly as it is and
                    // the request file is NOT removed -- removing it would
                    // discard the instruction while its transaction's fate is
                    // unknown.
                    Handled::Unresolved => {
                        unresolved += 1;
                        round.unresolved += 1;
                    }
                    // ADMITTED, AND THE REPLY IS NOT KNOWN TO BE WRITTEN.
                    // CYCLE 20, PRIORITY 1, REQUIREMENT 3: the request is NOT
                    // removed, because an operation whose answer nobody can
                    // read is not finished. The journal is untouched here, so
                    // both halves of the durable state survive and recovery
                    // stays pending until the reply is written.
                    Handled::AdmittedUnreported => {
                        unresolved += 1;
                        round.unresolved += 1;
                        round.admitted_unreported += 1;
                    }
                    _ => {
                        let _ = queue.remove(&leaf_for(&id, "request"));
                        round.recovered += 1;
                    }
                }
            }
            // AND AN ANSWER WITH NO TERMINAL DISPOSITION IS AN OPERATION
            // THAT IS STILL OUTSTANDING. CYCLE 19, PRIORITY 1,
            // REQUIREMENTS 3 AND 4.
            //
            // FOUND BY `SQ708`, AGAINST THIS CYCLE'S OWN CODE. The
            // publication path sets recovery pending and names the operation
            // when a journal commit is indeterminate. The scan above then
            // cleared it on the very next round, because the journal it was
            // pending on does not exist AT A NAME THIS SCAN LOOKS AT -- and
            // the round went on to SIGN AND SUBMIT THE SAME REQUEST AGAIN.
            // The round reported `recovered: 1, submitted: 2`. The directive's
            // words are "Preserve the operation ID and reconcile the journal
            // and result state before allowing a retry", and a retry on the
            // next round, with nothing reconciled, is not that.
            //
            // THE STATE THAT SURVIVES A RESTART IS THE FILE, NOT A FLAG. A
            // field on `Node` would be lost by the restart this requirement
            // is about, so the answer already written is what is read back:
            // an `Indeterminate` result is an operation whose transaction may
            // or may not have been recorded, and until something establishes
            // which, this node signs nothing new.
            //
            // THE JOURNAL LOOP RAN FIRST, DELIBERATELY. A replay writes a
            // terminal answer over the indeterminate one, so an operation
            // that could be reconciled from its own journal has been by the
            // time this loop reads it.
            let answered = queue
                .ids_of_kind("result")
                .map_err(|e| NodeError::SendQueueUnreadable(e.to_string()))?;
            for id in answered {
                let why = match existing_result(&queue, &id) {
                    // AN INDETERMINATE ANSWER IS RECONCILED AGAINST THE SCAN
                    // ABOVE, WHICH IS WHY IT DOES NOT BLOCK.
                    //
                    // The uncertainty that produced this answer was about
                    // where the STAGED OBJECT went -- `final_path_of` on the
                    // staged handle could not be read. It was never
                    // uncertainty about what the queue contains, and those
                    // are different questions answered by different
                    // mechanisms.
                    //
                    // `signed` came from an `ids_of_kind` scan that
                    // SUCCEEDED; a failure would have left this function by
                    // the `?` above, and a listing that returned no records
                    // without reaching the end of the directory is an error
                    // in `win_nt::entries_in` rather than an empty answer.
                    // So the scan establishes the queue's contents, and:
                    //
                    //   * id IS in it -- the journal loop above has already
                    //     replayed it, which writes a terminal answer over
                    //     this one, or has counted it unresolved. Either way
                    //     its disposition is accounted for there, not here.
                    //   * id is NOT in it -- no journal for this operation is
                    //     in the queue, ESTABLISHED rather than assumed, so
                    //     nothing is outstanding and the request kept beside
                    //     it is planned again on this round.
                    //
                    // WHAT IS NOT CLAIMED: that no signed object exists
                    // anywhere. A rename that moved the object to a third
                    // name leaves one outside the queue, where this node
                    // will never replay it and never submitted it. The
                    // replan then signs a second transaction spending the
                    // same inputs, and consensus admits at most one. That
                    // residual is recorded in the handoff rather than
                    // papered over here.
                    ExistingResult::Indeterminate(_) => continue,
                    ExistingResult::Unreadable => format!(
                        "the answer already written for request {id} could not be read or \
                         parsed, so what the caller was told is unknown and no \
                         disposition can be attributed to it"
                    ),
                    // WHETHER AN ANSWER EXISTS COULD NOT BE ESTABLISHED, and
                    // this id reached here from a listing that SUCCEEDED --
                    // so a name was there a moment ago and now cannot be
                    // interrogated. CYCLE 21, PRIORITY 3: that is an
                    // outstanding operation, not a resolved one.
                    ExistingResult::Unestablished(e) => format!(
                        "whether an answer exists for request {id} could not be \
                         established ({e}), even though the queue listing that \
                         reached it succeeded. What the caller was told is unknown \
                         and no disposition can be attributed to it"
                    ),
                    // A terminal answer IS a disposition, and no answer at
                    // all is not an outstanding operation.
                    // CYCLE 27, PRIORITY 2 requirement 5: a COHERENT terminal
                    // answer is a disposition. One that contradicts itself is
                    // not, and the sweep must not report a clean recovery over
                    // it -- so it is counted unresolved, with its reason.
                    ExistingResult::Terminal(ref st, ref tx) => {
                        if mutations::sweep_coherence_skipped() {
                            continue;
                        }
                        match status_txid_coherence(*st, tx.as_deref()) {
                            Some(w) => w,
                            None => continue,
                        }
                    }
                    ExistingResult::None => continue,
                };
                unresolved += 1;
                round.unresolved += 1;
                self.send_recovery_unresolved = Some(format!("request {id}: {why}"));
            }
            // SET ONLY ON A CLEAN SWEEP OF THE WHOLE QUEUE.
            if unresolved == 0 {
                self.send_recovered = true;
                self.send_recovery_unresolved = None;
            }
        }
        // AND NOTHING IS SIGNED WHILE RECOVERY IS UNRESOLVED.
        //
        // CYCLE 19 makes this an actual return rather than a property of the
        // control flow above. Cycle 18 relied on the `?` on the scan to leave
        // before the request loop, and left a `debug_assert!` to say so --
        // which holds for a FAILED SCAN and cannot hold for the new case, a
        // scan that succeeded while a journal stayed unresolved.
        //
        // REPORTED ONCE, like the queue boundary above it: the run loop calls
        // this every iteration, and an operator who must act on one file
        // should not have to find that line among thousands of copies.
        if !self.send_recovered {
            let first = self.send_recovery_reported.is_none();
            let why = self
                .send_recovery_unresolved
                .clone()
                .unwrap_or_else(|| "journal recovery has not completed".to_string());
            self.send_recovery_reported = Some(why.clone());
            return if first {
                Err(NodeError::SendRecoveryUnresolved(why))
            } else {
                Ok(round)
            };
        }
        self.send_recovery_reported = None;
        debug_assert!(
            self.send_recovered,
            "no request may be handled while journal recovery is unresolved"
        );
        let pending = queue
            .ids_of_kind("request")
            .map_err(|e| NodeError::SendQueueUnreadable(e.to_string()))?;
        for id in pending.into_iter().take(REQUESTS_PER_ROUND) {
            // NOTHING AUTHENTICATED ANY OF THESE. They were enumerated from a
            // directory. See the `None` at the `validate_and_sign` call site.
            match self.handle_request(&queue, &id, now_unix, None, None)? {
                Handled::Submitted => round.submitted += 1,
                Handled::Failed => round.failed += 1,
                Handled::Dropped => round.dropped += 1,
                // A JOURNAL WHOSE PUBLICATION WAS INDETERMINATE ENDS THE
                // ROUND. CYCLE 19, PRIORITY 1.
                //
                // `journal_and_submit` has just put recovery back to pending,
                // and the next iteration of this very loop would sign the
                // next request with recovery pending -- which is the thing
                // the gate exists to prevent. The remaining requests are not
                // lost: they are still in the queue, and they are handled on
                // a round after this one has been reconciled.
                Handled::Indeterminate => {
                    round.indeterminate += 1;
                    break;
                }
                // Not produced on this path -- `Unresolved` comes from
                // journal recovery, which has already finished above -- and
                // counted rather than ignored, so that if it ever does reach
                // here it appears in the round's numbers instead of being
                // silently read as a success.
                Handled::Unresolved => {
                    round.unresolved += 1;
                    break;
                }
                // ADMITTED WITH NO READABLE ANSWER ENDS THE ROUND. CYCLE 20.
                //
                // Same reasoning as `Indeterminate` above: `settle_reported`
                // has just put recovery back to pending, and continuing this
                // loop would sign the next request with recovery pending.
                // The remaining requests are still in the queue and are
                // handled on a round after this one has been reconciled.
                Handled::AdmittedUnreported => {
                    round.unresolved += 1;
                    round.admitted_unreported += 1;
                    break;
                }
            }
        }
        self.prune_send_dir(&queue, now_unix, &mut round);
        Ok(round)
    }

    /// Whether this node may send now; the reason when not.
    pub fn send_readiness(&self) -> Result<(), Refusal> {
        if self.config.all_peers().is_empty() {
            return Err((
                SendErrorClass::NoPeers,
                "no peers are configured, so nothing would carry the transaction".into(),
            ));
        }
        let fresh = self
            .last_peer_answered
            .is_some_and(|at| at.elapsed() <= Duration::from_secs(FRESHNESS_SECS));
        if !fresh {
            return Err((
                SendErrorClass::NotSynchronized,
                format!(
                    "no peer has answered within {FRESHNESS_SECS}s, so this node's view of \
                     its coins may be stale"
                ),
            ));
        }
        let status = self
            .chain
            .lock()
            .map_err(|_| {
                (
                    SendErrorClass::Internal,
                    "the chain is unavailable".to_string(),
                )
            })?
            .status();
        if status.header_tip.height > status.economic_tip.height.saturating_add(1) {
            return Err((
                SendErrorClass::NotSynchronized,
                format!(
                    "still downloading blocks (headers at {}, blocks at {})",
                    status.header_tip.height, status.economic_tip.height
                ),
            ));
        }
        Ok(())
    }

    /// Accept ONE request over the authenticated send boundary and handle it.
    ///
    /// M-14 item 3's other half. The refusal in `validate_and_sign` is what stops
    /// an unattributed request; this is what lets an attributed one through, and
    /// the two are deliberately in the same file so neither can be read without
    /// the other.
    ///
    /// # Why the request still goes through the queue
    ///
    /// The socket establishes WHO ASKED. The queue is the node's DURABLE RECORD
    /// of what it was asked, and every property built on that record -- the
    /// journal, idempotency across restarts, double-spend protection, the
    /// operation tombstones -- keys off it. Bypassing the queue to "go straight
    /// to signing" would trade all of those for one fewer file write. So the
    /// boundary writes the request where the node already keeps requests, and
    /// then handles it **in this same call**, carrying the authority with it.
    ///
    /// # The consequence of that, stated rather than discovered
    ///
    /// If this process dies between the write and the handling, the request file
    /// is left in the queue, and the ordinary round loop will find it and
    /// **refuse** it, because that loop passes no authority. The participant
    /// sees a refusal rather than a silent retry. That is the fail-closed
    /// direction: nothing was signed, so nothing is in flight, and
    /// `CYCLE-19-SIGNING-TRUST.md` §3 is about journals that *were* signed --
    /// a different case, and still replayed.
    #[cfg(unix)]
    pub(crate) fn accept_authorized_send(
        &mut self,
        boundary: &crate::econ_node::send_boundary::Boundary,
        // WHERE THE OPERATOR IS ASKED. M-14 item 6. Taken as a parameter and not
        // built here so that the node holds ONE terminal for its whole run: the
        // single-flight guard in `send_confirm` is process-wide, and a reader
        // left waiting on a timed-out prompt belongs to the terminal rather than
        // to the request that started it.
        operator: &mut dyn crate::econ_node::send_confirm::Operator,
        now: u64,
    ) -> Result<Handled, NodeError> {
        // JOURNAL RECOVERY FIRST, EXACTLY AS THE ROUND LOOP REQUIRES IT.
        //
        // `round` refuses to handle ANY request while `send_recovered` is false,
        // and carries a `debug_assert!` saying why: "no request may be handled
        // while journal recovery is unresolved". That is the cycle-19 property
        // which stops a second transaction being signed behind one instruction
        // whose first signature this node cannot account for.
        //
        // This entry point reaches `handle_request` WITHOUT going through
        // `round`, so until now it did not honour that precondition at all -- an
        // authenticated participant could have had a request signed in exactly
        // the state where the round loop refuses to sign anything. The bypass
        // was mine, introduced with this entry point; the invariant is not new.
        //
        // Checked BEFORE the connection is accepted, so a node that cannot serve
        // does not take a request off the socket and then decline it.
        if !self.send_recovered {
            // FIRST, THE ONE CASE THAT IS NOT A PENDING JOURNAL.
            //
            // A node that has never sent anything has no send directory, and
            // cycle 19 deliberately does NOT mark recovery complete for an absent
            // queue: "never mark recovery complete simply because the queue is
            // absent, replaced, unreadable or partially scanned." That is right,
            // and taken alone it would deadlock this entry point for the life of
            // the process -- the directory is created by queueing, and nothing
            // may be queued until recovery has completed. A first LOCAL send
            // creates the directory and the next round sweeps it; this does the
            // same thing explicitly and then lets the sweep decide, rather than
            // deciding on its behalf.
            //
            // A node that does have a journal to account for is unaffected: the
            // sweep finds it, leaves it unresolved, and the refusal below stands.
            let dir = send_dir(&self.config.data_dir);
            ensure_send_dir(&dir).map_err(|e| NodeError::SendQueueUnreadable(e.to_string()))?;
            // The round's own error is reported by the round; here it is the
            // state afterwards that decides, and that is read below.
            let _ = self.process_send_requests(now);
        }
        if !self.send_recovered {
            return Err(NodeError::SendRecoveryUnresolved(
                self.send_recovery_unresolved.clone().unwrap_or_else(|| {
                    "journal recovery has not completed on this node, so no request may be \
                     signed yet -- including an authenticated one. Nothing was read from the \
                     socket, nothing was queued and THE WALLET WAS NOT USED. Let the node \
                     complete a round and try again."
                        .to_string()
                }),
            ));
        }

        let req = boundary
            .accept_one()
            .map_err(|e| NodeError::SendBoundaryRefused(e.to_string()))?;

        // PARSED BEFORE IT IS WRITTEN ANYWHERE. A malformed request from an
        // authorized account is still malformed, and writing it into the queue
        // first would leave a file the round loop then has to refuse.
        let request: SendRequestFile = serde_json::from_slice(&req.bytes).map_err(|e| {
            NodeError::SendBoundaryRefused(format!(
                "an authorized account sent something that is not a send request: {e}."
            ))
        })?;
        let id = request.id.clone();

        // THE FEE MUST BE STATED, BECAUSE THE OPERATOR HAS TO SEE THE TOTAL.
        //
        // `fee_stardust: None` means "whatever policy decides", and a total the
        // operator cannot see is a total they cannot approve. Asking them to
        // confirm an amount and letting the fee be settled afterwards is a blank
        // cheque with a confirmation prompt drawn on it. This is a refusal and
        // not a default: filling one in here would be this node deciding what
        // the participant is willing to pay.
        let fee_stardust =
            crate::econ_node::send_confirm::fee_for_confirmation(request.fee_stardust)
                .map_err(|r| NodeError::SendBoundaryRefused(r.to_string()))?;

        // ASKED BEFORE IT IS WRITTEN ANYWHERE. A transfer nobody approved leaves
        // no queue file behind to be found, replayed or reasoned about later.
        let proposal = crate::econ_node::send_confirm::Proposal::new(
            request.id.clone(),
            request.network.clone(),
            request.to.clone(),
            request.amount_stardust,
            fee_stardust,
            req.authority.principal().clone(),
            req.authority.pid(),
        );
        let confirmed = crate::econ_node::send_confirm::confirm(operator, &proposal)
            .map_err(|r| NodeError::SendBoundaryRefused(r.to_string()))?;

        queue_request(&self.config.data_dir, &request)
            .map_err(|e| NodeError::SendQueueUnreadable(e.to_string()))?;

        // THE SEND DIRECTORY, NOT THE DATA DIRECTORY. `queue_request` above takes
        // the data directory and derives this itself; `Queue::open` does not, and
        // takes the derived one. Passing the wrong one produced a handle rooted a
        // level too high, so reading back the request file that had just been
        // written failed with an I/O error, `handle_request` took its
        // `ReadError::Io` arm, and the transfer came back `Handled::Dropped` with
        // no answer written and the request still in the queue -- a transfer that
        // an authorized account had asked for and an operator had confirmed,
        // silently doing nothing. Hosted run 53146197198 is what named it.
        let queue = Queue::open(&send_dir(&self.config.data_dir))
            .map_err(|e| NodeError::SendQueueUnreadable(e.to_string()))?;
        self.handle_request(&queue, &id, now, Some(&req.authority), Some(&confirmed))
    }

    fn handle_request(
        &mut self,
        queue: &Queue,
        id: &str,
        now: u64,
        // Carried, unchanged, to `validate_and_sign`. M-14 item 3.
        authority: Option<&crate::econ_node::send_attribution::Authorized>,
        // WHAT A PERSON AT THIS NODE'S TERMINAL APPROVED, IF ANYTHING.
        // M-14 item 6. Carried, unchanged, to `validate_and_sign`.
        confirmation: Option<&crate::econ_node::send_confirm::Confirmed>,
    ) -> Result<Handled, NodeError> {
        let request_leaf = leaf_for(id, "request");
        // WHICH ANSWER IS ALREADY THERE, IF ANY. CYCLE 19, PRIORITY 1.
        //
        // This was `queue.holds(&leaf_for(id, "result"))` -- the existence of
        // a file -- and existence is no longer the question. This build writes
        // a NON-TERMINAL answer for an indeterminate journal publication, and
        // treating that as "answered already" would drop the request and
        // leave the caller holding "this did not complete" for ever. The
        // whole point of that status is that it gets reconciled.
        match existing_result(queue, id) {
            // Answered already (a crash after the answer, or a replayed
            // file): never executed twice.
            // ===== CYCLE 27, PRIORITY 2 requirement 6 =====
            //
            // THE STATUS AND THE TXID ARE READ, not discarded by `..`. Cycle 23
            // put the txid ON THIS TYPE so that "a second reader is
            // unnecessary"; this site then ignored both fields and removed the
            // request file on the strength of a record it had not looked at.
            // An answer that contradicts itself is not a disposition, so
            // NOTHING IS REMOVED and the round reports it unresolved.
            ExistingResult::Terminal(status, ref txid) => {
                if !mutations::cleanup_coherence_skipped() {
                    if let Some(why) = status_txid_coherence(status, txid.as_deref()) {
                        return Ok(self.leave_unresolved(id, why));
                    }
                }
                let _ = queue.remove(&request_leaf);
                return Ok(Handled::Dropped);
            }
            // THE JOURNAL STATE IS ESTABLISHED BEFORE ANYTHING IS ALLOWED.
            // CYCLE 19, PRIORITY 1, REQUIREMENT 3: "Preserve the operation ID
            // and reconcile the journal and result state before allowing a
            // retry."
            //
            // The lookup must SUCCEED, and that is why this is
            // `holds_established` and not `holds`. Answered `true`, the
            // branch below replays the journal, and that replay IS the
            // reconciliation. Answered `false`, the journal is established
            // not to be in the queue and the request is planned again.
            // UNANSWERED, nothing is planned: a failed lookup reading as
            // "absent" is exactly the condition under which a second signed
            // transaction must not be produced behind one instruction.
            // Nothing extra is needed here: the single fallible lookup below
            // decides, and it decides for this arm and for `None` alike.
            //
            // WHAT STOOD HERE WAS THE DEFECT. CYCLE 21, PRIORITY 3. This arm
            // called `holds_established` -- the right instrument -- and then
            // inspected ONLY its `Err`, throwing away the `Ok(true)` /
            // `Ok(false)` that the comment above says the decision is made
            // on. The decision was then actually taken thirty lines down by
            // `queue.holds(..)`, the LOSSY form, which answers `false` to
            // "absent" and to "could not be established" alike. So the
            // fallible lookup guarded only this one arm, and the call that
            // chose between replaying a journal and SIGNING AFRESH was the
            // lossy one -- on every path, `None` included, which is the
            // ordinary path. `sq732` measured the second signing.
            ExistingResult::Indeterminate(_) => {}
            // An answer is there and this node cannot read it, so what the
            // caller has been told is unknown. Nothing is planned, nothing is
            // signed, nothing is removed.
            ExistingResult::Unreadable => {
                return Ok(self.leave_unresolved(
                    id,
                    format!(
                        "an answer is already written for request {id} and it could not be \
                         read or parsed, so what the caller has been told is unknown. The \
                         request was not planned, nothing was signed, and nothing was \
                         removed."
                    ),
                ));
            }
            // WHETHER AN ANSWER EXISTS COULD NOT BE ESTABLISHED. Nothing is
            // planned, nothing is signed, nothing is removed -- the same
            // treatment as `Unreadable`, reported as the different fact it
            // is. CYCLE 21, PRIORITY 3.
            ExistingResult::Unestablished(e) => {
                return Ok(self.leave_unresolved(
                    id,
                    format!(
                        "whether an answer is already written for request {id} could not \
                         be established ({e}), so whether this operation has already been \
                         answered is UNKNOWN. An existence check that cannot be made is \
                         not an answer that does not exist. The request was not planned, \
                         nothing was signed, and nothing was removed."
                    ),
                ));
            }
            ExistingResult::None => {}
        }
        // ONE FALLIBLE LOOKUP, AND ITS ANSWER IS THE ONE THAT DECIDES.
        // CYCLE 21, PRIORITY 3.
        //
        // This is the call that chooses between finishing an existing claim
        // and planning a new transaction, so it is the call that must not
        // confuse "there is no journal" with "I could not tell". It was
        // `queue.holds(..)`, which confuses exactly those two, and
        // `holds_established`'s own doc comment names this site: "`false` is
        // a fine answer where it only decides whether to do optional work; it
        // is not a fine answer where it decides whether a signed transaction
        // may be planned a second time."
        let journal_present = match queue.holds_established(&leaf_for(id, "signed")) {
            Ok(present) => present,
            Err(e) => {
                return Ok(self.leave_unresolved(
                    id,
                    format!(
                        "whether {id}.signed is in the queue could not be established \
                         ({e}), so whether a transaction has already been signed for this \
                         operation is UNKNOWN. The request was NOT planned again, nothing \
                         was signed, and nothing was removed."
                    ),
                ));
            }
        };
        // Claimed already: finish that claim, never plan anew.
        if journal_present {
            let handled = self.finish_from_journal(queue, id, now)?;
            // THE INSTRUCTION IS KEPT WHEN THE CLAIM IS UNRESOLVED. CYCLE 19:
            // removing the request would discard a payment instruction whose
            // transaction's fate is unknown.
            // `AdmittedUnreported` joins it for the same reason, CYCLE 20:
            // the transaction moved and the answer did not, so the
            // instruction is the durable record that the operation is
            // outstanding.
            if !matches!(handled, Handled::Unresolved | Handled::AdmittedUnreported) {
                let _ = queue.remove(&request_leaf);
            }
            return Ok(handled);
        }
        // READ THROUGH THE VERIFIED DIRECTORY, AND ATTRIBUTED (cycle 15).
        //
        // THIS LINE WAS `read_bounded(&request_path, ..)` AND THE COMMENT ON IT
        // WAS THE DEFECT. It read, in full:
        //
        //   > `read_bounded` never returns `Untrusted` -- only
        //   > `read_bounded_verified` does, and the node does not use it here on
        //   > purpose: a request written by another local account is the
        //   > ordinary case this queue is FOR, and the request's own signature
        //   > is what admits it.
        //
        // `SendRequestFile` HAS NO SIGNATURE FIELD. It never had one: version,
        // id, network, to, amount_stardust, fee_stardust, created_unix, and
        // `deny_unknown_fields` so one cannot be added by a writer either.
        // There was no signature to admit anything, so the sentence that
        // justified reading an unattributed request justified nothing -- and
        // the `Untrusted` arm below was unreachable, which is why no test
        // could ever have caught it. A comment asserting a mechanism that does
        // not exist is worse than no comment: it answers the reviewer's
        // question.
        //
        // What that reasoning got right is that a SECOND TOOL ON THIS MACHINE
        // queueing a transaction is a supported use. It still is: such a tool
        // runs as the operator's own account, writes into a directory only that
        // account may write to, and its request is attributed to that account
        // here. What is no longer supported is a request from an account that
        // is NOT this one, which is the case that could spend the wallet.
        let bytes = match queue.read(&leaf_for(id, "request"), MAX_REQUEST_BYTES) {
            Ok(b) => b,
            // NOT THIS ACCOUNT'S INSTRUCTION TO SPEND, so it is not executed.
            //
            // Reachable now, and it is the whole of Priority 0A: the object's
            // owner is read from the handle that read its bytes, so this covers
            // a request dropped through a grant that has since been removed and
            // a request left in the directory before it was narrowed -- neither
            // of which the directory's current permissions can speak to.
            //
            // The file is removed so the refusal is made once rather than every
            // iteration for ever; removing it is this account's to do, because
            // the directory is owned by this account and was established as
            // such above. The answer is written so the operator learns of it.
            Err(ReadError::Untrusted) => {
                let _ = queue.remove(&request_leaf);
                return self.refuse(
                    queue,
                    id,
                    None,
                    (
                        SendErrorClass::Unauthorized,
                        "the request was not written by this account, so it is not this                          account's instruction to spend; nothing was planned and nothing                          was signed"
                            .into(),
                    ),
                    now,
                );
            }
            Err(ReadError::Unsafe) => {
                // Removes a symlink itself, never its target.
                let _ = queue.remove(&request_leaf);
                return self.refuse(
                    queue,
                    id,
                    None,
                    (
                        SendErrorClass::UnsafePath,
                        "the request is not a regular file".into(),
                    ),
                    now,
                );
            }
            Err(ReadError::TooLarge) => {
                let _ = queue.remove(&request_leaf);
                return self.refuse(
                    queue,
                    id,
                    None,
                    (
                        SendErrorClass::OversizedRequest,
                        format!("the request is larger than {MAX_REQUEST_BYTES} bytes"),
                    ),
                    now,
                );
            }
            Err(ReadError::Io) => return Ok(Handled::Dropped),
        };
        let request = match parse_request(&bytes) {
            // The name decides where the claim and the answer go, so a file
            // whose content names another id could write into that id's slot.
            Ok(r) if r.id != id => Err((
                SendErrorClass::MalformedRequest,
                "the id inside the request does not match its file name".to_string(),
            )),
            other => other,
        };
        let request = match request {
            Ok(r) => r,
            Err(refusal) => {
                let _ = queue.remove(&request_leaf);
                return self.refuse(queue, id, None, refusal, now);
            }
        };
        // ============ THE OPERATION'S OWN IDENTITY. CYCLE 21, PRIORITY 1 ====
        //
        // Everything above established that this id has no terminal answer
        // and no journal. That was the whole of cycle 20's protection, and it
        // is not enough: both of those records retire, and a repeat carrying
        // a fresh `created_unix` was eligible again once they had. From here
        // on the question "have I accepted this operation before?" is
        // answered from a record THIS NODE wrote, on THIS NODE's clock.
        let terms = terms_digest(&request);
        // THE THIRD VALUE IS NEW IN CYCLE 24, PRIORITY 2, and it is the
        // whole of requirements 2 and 3: WHAT THE DURABLE RECORD SAYS ABOUT
        // SIGNING UNDER THIS ID, carried to the signing boundary instead of
        // being consumed here.
        //
        // The second value is UNCHANGED and is a different question. It asks
        // "may this node tell a caller, in words, that nothing was ever
        // signed under this id", and Cycle 21 answers `false` for a
        // first-sight operation because an id this node has never seen may
        // have been used somewhere it cannot see. The third asks "has THIS
        // NODE established that it has not used the key under this id", and
        // for a first-sight operation the answer is yes -- the record saying
        // so was published and COMMITTED three lines above. Two questions,
        // two answers, and conflating them is how a gate that should refuse
        // a repeat would have refused every new payment instead.
        let (accepted_unix, nothing_was_ever_signed_under_it, durable_signing) =
            match read_operation(queue, id) {
                // NO RECORD: a new operation. The record is written BEFORE
                // anything is planned or signed, so an interruption anywhere
                // after this point finds it.
                OperationState::None => {
                    // ===== CYCLE 22, PRIORITY 1: THE TOMBSTONE GATE =====
                    //
                    // "NO RECORD" IS NOT THE SAME FACT AS "NEVER SEEN". That is
                    // the whole of the supplied cycle-21 finding, and until this
                    // gate existed the two were the same branch: the absence of
                    // `{id}.op` was taken as a new operation, and `prune_send_dir`
                    // creates that absence ON PURPOSE for every operation that has
                    // been answered and has aged out.
                    //
                    // So before an operation is accepted as new, this node asks
                    // the one further question that distinguishes them, and it
                    // asks it of a record that OUTLIVES the binding. All three
                    // non-`None` answers refuse: an id that was retired is
                    // refused, and an id whose retirement status cannot be
                    // established is refused too, because requirement 9 says to
                    // fail closed when the previous outcome cannot be established
                    // and a tombstone this node cannot read is exactly that.
                    let tombstone = if mutations::tombstone_gate_removed() {
                        // THE FROZEN CYCLE-21 BEHAVIOUR: the acceptance path does
                        // not ask the question at all, and "no record" is taken as
                        // "never seen". `sq750` arms this and measures the second
                        // payment come back.
                        TombstoneState::None
                    } else {
                        read_tombstone(queue, id)
                    };
                    match tombstone {
                        TombstoneState::None => {}
                        TombstoneState::Present(tomb) => {
                            return self.answer_retired(queue, id, &request, &terms, &tomb, now);
                        }
                        TombstoneState::Unreadable(why) => {
                            return Ok(self.leave_unresolved(
                                id,
                                format!(
                                    "the tombstone for operation {id} could not be read or \
                                 parsed ({why}), so whether this node has ALREADY \
                                 executed this operation and retired its records is \
                                 unknown. An operation that may have paid once is not \
                                 accepted as new. Nothing was planned and nothing was \
                                 signed."
                                ),
                            ));
                        }
                        TombstoneState::Unestablished(e) => {
                            return Ok(self.leave_unresolved(
                                id,
                                format!(
                                    "whether a tombstone exists for operation {id} could not \
                                 be established ({e}). An existence check that cannot be \
                                 made is not a record that does not exist, so this \
                                 operation is not treated as new. Nothing was planned \
                                 and nothing was signed."
                                ),
                            ));
                        }
                    }
                    let record = OperationRecord {
                        version: SEND_VERSION,
                        id: id.to_string(),
                        terms: terms.clone(),
                        accepted_unix: now,
                        txid: None,
                        // TRUE AT THIS INSTANT BY CONSTRUCTION. This record is
                        // published before the request is validated and long
                        // before the key is touched, so "nothing has been signed
                        // under this id" is not an assumption here -- it is the
                        // state of the world at the line that writes it. CYCLE
                        // 23, PRIORITY 1 requirement 5.
                        signing: SigningEvidence::NeverSigned,
                    };
                    let bytes = match serde_json::to_vec(&record) {
                        Ok(b) => b,
                        Err(e) => {
                            return Ok(self.leave_unresolved(
                                id,
                                format!(
                                    "the operation record for {id} could not be serialized \
                                 ({e}), so this node cannot bind the operation to its \
                                 terms. Nothing was planned and nothing was signed."
                                ),
                            ));
                        }
                    };
                    // PUBLISHED WITH NO-REPLACE, so a second writer racing this
                    // one loses rather than overwrites, and FAIL-CLOSED on both
                    // non-committed outcomes. Priority 1 requirement 8: without a
                    // durable identity there is no protection to rely on later,
                    // so nothing is signed.
                    match queue.publish_reporting(&leaf_for(id, "op"), &bytes) {
                        // FIRST SIGHT. This node had no record of the id until
                        // this instant, so it cannot establish that nothing was
                        // ever signed under it -- see the refusal at the
                        // `validate_and_sign` call site.
                        Published::Committed => {
                            // INTERRUPTION BOUNDARY: the identity record is
                            // durable and nothing has been planned. CYCLE 21,
                            // PRIORITY 4 -- `sq742`.
                            crash_point("op-published");
                            // THE RECORD ON DISK SAYS `NeverSigned` AND IT COMMITTED.
                            // CYCLE 24, PRIORITY 2: this is the value the gate
                            // reads, and it is the state of the world at this
                            // line rather than an assumption about it.
                            (now, false, SigningEvidence::NeverSigned)
                        }
                        Published::NotCommitted(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                            // A concurrent round or process accepted this same id
                            // between the read above and this write. The other
                            // one owns it; this one does nothing at all.
                            return Ok(self.leave_unresolved(
                                id,
                                format!(
                                    "operation {id} was accepted by another writer between \
                                 this round reading its record and writing one ({e}), so \
                                 two requests carry the same operation ID. Nothing was \
                                 planned and nothing was signed here; the operation \
                                 belongs to whichever writer published first."
                                ),
                            ));
                        }
                        Published::NotCommitted(e) => {
                            return Ok(self.leave_unresolved(
                                id,
                                format!(
                                    "the operation record for {id} was MEASURED not to have \
                                 been written ({e}). Signing without it would leave a \
                                 transaction whose operation this node has no durable \
                                 record of accepting, so nothing was planned and \
                                 nothing was signed."
                                ),
                            ));
                        }
                        Published::Indeterminate(e) => {
                            return Ok(self.leave_unresolved(
                                id,
                                format!(
                                    "whether the operation record for {id} was written \
                                 neither committed nor provably failed ({e}), so whether \
                                 this node has a durable record of accepting this \
                                 operation is UNKNOWN. Nothing was planned and nothing \
                                 was signed. The record, if it is there, is left alone."
                                ),
                            ));
                        }
                    }
                }
                // A RECORD EXISTS. This is a repeat, and what may be done with it
                // depends on whether the terms match and whether it ever signed.
                OperationState::Present(record) => {
                    // DIFFERENT TERMS UNDER ONE ID. Priority 1 requirement 5.
                    // Refused, not executed: this is a different instruction
                    // wearing a name that is already taken.
                    if record.terms != terms {
                        let _ = queue.remove(&request_leaf);
                        return self.refuse(
                            queue,
                            id,
                            Some(&request),
                            (
                                SendErrorClass::MalformedRequest,
                                format!(
                                    "operation {id} was already accepted by this node with \
                                 DIFFERENT terms, so this request is a different payment \
                                 under a name that is already taken. The destination, \
                                 amount or fee differs from the accepted ones. Use a new \
                                 operation ID for a different payment."
                                ),
                            ),
                            now,
                        );
                    }
                    // ===== CYCLE 23, PRIORITY 2 requirements 4, 5, 7 AND 8 =====
                    //
                    // A TOMBSTONE OUTRANKS THIS RECORD. Until now the tombstone
                    // was consulted in the `OperationState::None` arm ONLY, so
                    // with `{id}.op` present the node never looked at it.
                    //
                    // THE SUPPLIED CYCLE 22 DISPOSITION, verbatim: "The signing
                    // path consults the tombstone only when `.op` is absent. A
                    // partial retirement can therefore leave a tombstone
                    // alongside an unsigned binding that takes precedence if the
                    // clock moves back into its acceptance window."
                    //
                    // `sq782` MEASURED THE PAYMENT. Fail the binding write
                    // (Priority 1 requirement 1) so the record carries no txid,
                    // refuse the final `{id}.op` deletion (requirement 6) so the
                    // two records coexist, move the clock back inside the
                    // acceptance window (requirement 7), and replay the
                    // instruction: the frozen source reports `submitted: 1`. A
                    // SECOND transaction, for an operation whose own tombstone
                    // records `answered:Submitted`, because the arm below read a
                    // record with no txid and concluded nothing had ever been
                    // signed.
                    //
                    // WHY ANY TOMBSTONE IS ENOUGH TO STOP PLANNING. A tombstone
                    // exists only where this node RETIRED the operation, and
                    // retirement happens on two paths, both of which require the
                    // operation to be past its replay window
                    // (`within_replay_window`, and the elapsed-lifetime check on
                    // the never-executed path). So an operation with a tombstone
                    // is an operation this node has already finished with, on any
                    // clock, and planning it again is precisely what Priority 2
                    // forbids. The answer is written from the STRONGEST evidence
                    // the two records hold between them, so the coexistence
                    // cannot lose what either one knows.
                    //
                    // AND AN UNREADABLE TOMBSTONE STOPS EVERYTHING, as it
                    // already does in the `None` arm: whether this operation has
                    // paid is then unknown, and an unknown previous outcome is
                    // not permission to sign.
                    if !mutations::tombstone_precedence_removed() {
                        match read_tombstone(queue, id) {
                            TombstoneState::None => {}
                            TombstoneState::Present(tomb) => {
                                let merged = strongest_evidence(&tomb, &record);
                                return self
                                    .answer_retired(queue, id, &request, &terms, &merged, now);
                            }
                            TombstoneState::Unreadable(why)
                            | TombstoneState::Unestablished(why) => {
                                return Ok(self.leave_unresolved(
                                    id,
                                    format!(
                                        "a tombstone for operation {id} exists or may exist \
                                     and could not be read ({why}). This node holds an \
                                     operation record for {id} as well, so the two \
                                     together decide whether a payment has already gone \
                                     out under this id -- and one of them is unreadable. \
                                     Nothing was planned and nothing was signed."
                                    ),
                                ));
                            }
                        }
                    }
                    // SAME TERMS, AND IT ALREADY SIGNED SOMETHING. There is no
                    // journal and no terminal answer -- both were checked above --
                    // so this node signed a transaction and has since lost every
                    // record of what became of it. Requirement 8: fail closed.
                    // Nothing is replanned, and no outcome is invented for a
                    // transaction whose fate is genuinely unknown here.
                    if let Some(txid) = &record.txid {
                        // THE ANSWER IS `Indeterminate`, AND THAT IS THE WHOLE
                        // POINT OF THAT STATUS. Its own documentation reads
                        // "simultaneously 'here is what may have happened' and
                        // 'this did not complete'", which is exactly this state:
                        // a transaction was signed, and what became of it is not
                        // recorded here any more.
                        //
                        // WHY NOT THE OTHER THREE:
                        //   * `Submitted` would claim a payment. The txid is
                        //     written once the JOURNAL is durable, which is
                        //     before admission, so this node cannot say the
                        //     transaction ever reached a mempool.
                        //   * `Failed` means "nothing was spent" and would be
                        //     false if it settled -- the worst direction, since
                        //     it invites a resend.
                        //   * `leave_unresolved` blocks ALL new signing until an
                        //     operator intervenes. A caller retrying an old ID
                        //     reaches this state by ordinary means, so that
                        //     would let any client wedge the node's signing by
                        //     replaying a stale request. Recovery-blocking is
                        //     for states this node cannot explain; this one it
                        //     can explain exactly.
                        //
                        // The instruction is REMOVED (the return is `Dropped`),
                        // so the answer is written once rather than rewritten
                        // every round, and nothing is planned.
                        let detail = format!(
                            "this node accepted operation {id} at {} and signed transaction \
                         {txid}. Neither that transaction's journal nor a terminal answer \
                         for the operation is on disk now, so what became of it is NOT \
                         recorded here. NO SECOND TRANSACTION WAS PLANNED: the first may \
                         have settled, in which case a replan would select different \
                         inputs, conflict with nothing, and pay twice. Query transaction \
                         {txid} to establish the outcome.",
                            record.accepted_unix
                        );
                        let published = self.answer(
                            queue,
                            SendResultFile {
                                version: SEND_VERSION,
                                id: id.to_string(),
                                status: SendStatus::Indeterminate,
                                txid: Some(txid.clone()),
                                to: Some(request.to.clone()),
                                amount_stardust: Some(request.amount_stardust),
                                fee_stardust: request.fee_stardust,
                                change_stardust: None,
                                error: Some(SendFailure {
                                    class: SendErrorClass::Expired.name().to_string(),
                                    detail,
                                }),
                                height: self.wallet.tip_height(),
                                processed_unix: now,
                            },
                        );
                        // A NON-TERMINAL ANSWER NOBODY CAN READ IS NOT AN ANSWER
                        // YET. That is cycle 19's rule, and the first version of
                        // THIS branch -- written earlier in cycle 21 -- broke it:
                        // it called `answer` for effect, discarded the
                        // three-outcome result, and removed the instruction
                        // regardless. A failed write would have left the caller
                        // with no answer, no request and nothing to retry on,
                        // which is the exact defect `refuse` was given its
                        // `is_committed_outcome` check to avoid.
                        //
                        // The instruction is now removed ONLY once the answer is
                        // on disk, so the reply is written exactly once and a
                        // failed write is retried on a later round. Nothing is
                        // signed on this path in either case, so keeping the
                        // request costs nothing but another attempt.
                        return Ok(if published.is_committed_outcome() {
                            let _ = queue.remove(&request_leaf);
                            Handled::Dropped
                        } else {
                            // `refuse`'s shape exactly: the request stays and the
                            // round ends. NOT `leave_unresolved`, which would set
                            // `send_recovered = false` and stop ALL new signing --
                            // a stale replay plus one transient write failure must
                            // not be able to wedge the node's signing.
                            Handled::Unresolved
                        });
                    }
                    // SAME TERMS, AND NO TOMBSTONE. The operation is still the
                    // one this node accepted; it continues on the ORIGINAL
                    // acceptance time, so a repeat cannot extend its own
                    // lifetime by refreshing a timestamp.
                    //
                    // ===== CYCLE 23, PRIORITY 1 requirement 5 =====
                    //
                    // WHAT STOOD HERE WAS `(record.accepted_unix, true)`, under a
                    // comment asserting that a record carrying no transaction
                    // "MEASURES that nothing was ever signed under this id". It
                    // does not, and that sentence is the same unsound inference
                    // `answer_retired` made from the same field: the binding write
                    // is best-effort, so `txid: None` covers "not yet signed"
                    // and "signed, and the record of it did not reach the disk".
                    //
                    // THE RECORD NOW CARRIES THE ANSWER ITSELF.
                    // `SigningEvidence::NeverSigned` is written at acceptance,
                    // before anything is planned, and downgraded to `Unknown` on
                    // the last line before the key is used -- a write that must
                    // commit or nothing is signed. So this value is a
                    // MEASUREMENT, and the `Expired` refusal below is routed on it.
                    (
                        record.accepted_unix,
                        record.signing.proves_non_execution(),
                        // AND THE EVIDENCE ITSELF, UNDERIVED. CYCLE 24,
                        // PRIORITY 2 requirement 2.
                        record.signing,
                    )
                }
                OperationState::Unreadable(why) => {
                    return Ok(self.leave_unresolved(
                        id,
                        format!(
                            "the operation record for {id} could not be read or parsed \
                         ({why}), so whether this node has already accepted this \
                         operation -- and on what terms -- is unknown. Nothing was \
                         planned and nothing was signed."
                        ),
                    ));
                }
                OperationState::Unestablished(e) => {
                    return Ok(self.leave_unresolved(
                        id,
                        format!(
                            "whether an operation record exists for {id} could not be \
                         established ({e}). An existence check that cannot be made is \
                         not a record that does not exist, so this operation is not \
                         treated as new. Nothing was planned and nothing was signed."
                        ),
                    ));
                }
            };
        let outcome = match self.validate_and_sign(
            queue,
            &request,
            now,
            accepted_unix,
            &terms,
            durable_signing,
            // CARRIED, NEVER MANUFACTURED. M-14 item 3.
            //
            // Whatever authenticated this request -- and on the round loop's
            // path that is nothing, because those requests were enumerated from
            // a directory. The directory's mode establishes which account can
            // write there and says nothing whatever about which process did;
            // `sl001` measures exactly that.
            //
            // The old inference was "it is in my directory, therefore it is
            // mine". This parameter is that inference being withdrawn rather
            // than overridden: there is no value a call site could pass that
            // would stand in for authentication it never performed, because
            // `Authorized` cannot be constructed outside `authorize`.
            authority,
            // CARRIED THE SAME WAY, AND FOR THE SAME REASON. M-14 item 6.
            //
            // On the round loop's path this is `None`, because a request
            // enumerated from a directory was approved by nobody. `Confirmed`
            // cannot be constructed outside `send_confirm::confirm`, so no call
            // site can stand in for an approval it never obtained.
            confirmation,
        ) {
            Ok(built) => self.journal_and_submit(queue, &request, built, now, accepted_unix),
            // A TERMINAL `Failed` REQUIRES THAT NOTHING WAS SIGNED, AND THAT
            // HAS TO BE ESTABLISHED RATHER THAN ASSUMED. CYCLE 21, PRIORITY 2.
            //
            // `Failed` means "nothing was spent" in this module. The node may
            // say it when it holds a durable record of the operation that
            // carries no transaction -- then it KNOWS -- and not when it has
            // no record at all, because an id whose records have retired may
            // have paid already. `sq720` phase D is that case and it was
            // answered `Failed` until this changed.
            //
            // Only the expiry refusals are routed this way. Every other class
            // keeps its terminal answer: the same argument could be made of a
            // malformed or wallet-locked refusal under a retired id, and that
            // is a WIDER question this cycle is not authorized to reopen. It
            // is recorded as a limitation in `CYCLE-21-OPERATION-IDENTITY.md`
            // rather than quietly half-fixed here.
            // AND THE SAME ARGUMENT, FOR THE SAME REASON, FOR THE GATE THIS
            // CYCLE ADDS. CYCLE 24, PRIORITY 2.
            //
            // `ExecutionUnknown` means "this node cannot establish whether
            // it already signed under this id". Answering that terminally
            // `Failed` would be the exact inversion the whole priority is
            // about -- `Failed` means "nothing was spent", which is the one
            // claim the refusal exists to avoid making. It is routed to
            // `Indeterminate`, and UNCONDITIONALLY: there is no
            // `nothing_was_ever_signed_under_it` guard on this arm because
            // the class is only ever produced when that value is false.
            Err(refusal) if refusal.0 == SendErrorClass::ExecutionUnknown => {
                self.refuse_not_claiming_nothing_was_sent(queue, id, Some(&request), refusal, now)
            }
            Err(refusal)
                if refusal.0 == SendErrorClass::Expired && !nothing_was_ever_signed_under_it =>
            {
                self.refuse_not_claiming_nothing_was_sent(queue, id, Some(&request), refusal, now)
            }
            Err(refusal) => self.refuse(queue, id, Some(&request), refusal, now),
        };
        // THE REQUEST FILE IS REMOVED ONLY WHEN THIS ROUND REACHED A
        // CONCLUSION. CYCLE 19, PRIORITY 1.
        //
        // It used to be removed unconditionally, which is wrong in both of
        // the new outcomes and was already wrong in one old one:
        //
        //   * `Indeterminate` -- the journal may or may not be in the queue.
        //     If it is not, this instruction is the only record that a payment
        //     was asked for, and the caller's answer says "this did not
        //     complete". Deleting it would make that answer permanent and the
        //     payment would simply never happen.
        //   * `Unresolved` -- nothing was recorded anywhere a caller can read,
        //     so there is nothing to be the conclusion.
        //
        // Keeping it is safe against double execution because the checks at
        // the top of this function run again on the next round and a TERMINAL
        // answer or a committed journal both stop it there.
        //   * `AdmittedUnreported` -- CYCLE 20. The transaction IS admitted
        //     and nothing a caller can read says so. Deleting the instruction
        //     here is what made the operation vanish: with the request gone
        //     and the journal pruned on settlement, there was no record left
        //     that a payment had ever been asked for.
        if !matches!(
            outcome,
            Ok(Handled::Indeterminate) | Ok(Handled::Unresolved) | Ok(Handled::AdmittedUnreported)
        ) {
            let _ = queue.remove(&request_leaf);
        }
        outcome
    }

    /// Every check, then plan and sign. Nothing is written and nothing leaves
    /// the process here.
    fn validate_and_sign(
        &self,
        queue: &Queue,
        request: &SendRequestFile,
        now: u64,
        // WHEN THIS NODE ACCEPTED THE OPERATION, from its own durable
        // record. CYCLE 21, PRIORITY 1: the expiry below is measured against
        // this and NOT against `request.created_unix`, which the caller
        // writes.
        accepted_unix: u64,
        // THE TERMS THIS OPERATION WAS ACCEPTED ON, so the record this
        // function rewrites before signing carries the same binding it
        // started with rather than a freshly computed one. CYCLE 23.
        terms: &str,
        // WHAT THE DURABLE RECORD SAYS ABOUT SIGNING UNDER THIS ID.
        // CYCLE 24, PRIORITY 2 requirement 2.
        //
        // IT IS A PARAMETER AND NOT A LOOKUP, deliberately. `handle_request`
        // has already read the record, decided the operation's acceptance
        // time from it and routed three refusals on it; reading it again
        // here would be a SECOND read of a file that can change between the
        // two, and the gate below must be decided on the same record the
        // acceptance time came from. The two values travel together.
        durable_signing: SigningEvidence,
        // WHO AUTHENTICATED THIS REQUEST, IF ANYONE. M-14 item 3.
        //
        // `Some` is only obtainable from `send_attribution::authorize`, which
        // only returns one for credentials the kernel reported on an accepted
        // connection. A caller cannot construct it: `Authorized` has a private
        // field and no public constructor, so this parameter cannot be
        // satisfied by a caller that simply believes it is authorized.
        //
        // `None` is the ordinary state of a request whose author is unknown,
        // which is every request found in a queue directory.
        authority: Option<&crate::econ_node::send_attribution::Authorized>,
        // WHAT A PERSON AT THIS NODE'S TERMINAL APPROVED, IF ANYTHING.
        // M-14 item 6.
        //
        // `Some` is only obtainable from `send_confirm::confirm`, which only
        // returns one when the code shown on this node's controlling terminal
        // was typed back at it. A caller cannot construct it: `Confirmed` has
        // private fields and no public constructor.
        confirmation: Option<&crate::econ_node::send_confirm::Confirmed>,
    ) -> Result<(Transaction, u64, u64), Refusal> {
        use SendErrorClass as C;
        // THE SIGNING TRUST GATE, AND IT IS THE FIRST THING THIS FUNCTION DOES.
        //
        // Cycle 18, for the cycle-17 review's open High finding. When signing
        // is disabled -- set so, or unset on a participant network, which is
        // `SigningTrust::default_when_unset` -- no request reaches the key:
        // not an expired one, not a malformed one, not a valid one. It is
        // first so that no other check can return before it and leave the
        // refusal depending on the order of the ones above.
        //
        // IT IS NOT THE TRUSTED-ACCOUNT MODEL and does not pretend to be. See
        // `docs/SIGNING-TRUST.md` for what that needs and why this build
        // cannot establish it. This is the directive's other branch: "If safe
        // enforcement cannot be established, leave participant signing
        // disabled and document the blocker."
        if self.config.signing_trust() == crate::econ_node::config::SigningTrust::Disabled {
            return Err((
                C::Unauthorized,
                "this node signs nothing for anyone: its `[wallet]` table has \
                 `signing = \"disabled\"`, or says nothing about signing on a network \
                 where that is what saying nothing means. The request \
                 is left unsigned and THE WALLET WAS NOT USED -- no key was read, no \
                 passphrase was wanted, nothing was decrypted. Signing on a shared \
                 Windows account is not authentication: any process running as this \
                 account can write a request into the queue, and on this platform such a \
                 process can open this one with PROCESS_ALL_ACCESS, so no secret, reply \
                 or queue ownership can tell the two apart. `same-account` is accepted \
                 only on the private testnet, which is the development network; on this \
                 network it is REFUSED at startup rather than downgraded. The \
                 cross-account boundary that replaces it IS implemented -- an authenticated \
                 socket, one authorization decision shared with Windows, and a \
                 confirmation typed at this node's own terminal -- but it is NOT \
                 ACCEPTED in this build, so it cannot be turned on here. See \
                 docs/SIGNING-TRUST.md."
                    .into(),
            ));
        }
        // AND UNDER THE AUTHENTICATED BOUNDARY, AN UNATTRIBUTED REQUEST IS
        // REFUSED RATHER THAN INFERRED. M-14 item 3, and this is the line that
        // actually inverts the rule.
        //
        // IT IS SECOND, IMMEDIATELY AFTER THE DISABLED GATE, for the same reason
        // that gate is first: no later check may return before it and leave the
        // refusal depending on the order of the ones above.
        //
        // WHAT IT DOES NOT DO: it does not consult the queue's mode, the file's
        // owner, the lock holder or the request's contents. Under this value the
        // only question is whether `send_attribution::authorize` handed this call
        // an `Authorized`, and the only way it does that is for the kernel to
        // have named the peer on an accepted connection to the send boundary.
        if self.config.signing_trust()
            == crate::econ_node::config::SigningTrust::AuthenticatedBoundary
            && authority.is_none()
        {
            return Err((
                C::Unauthorized,
                "this node accepts send requests only over its authenticated send \
                 boundary, and nothing authenticated this one. A request found in \
                 the queue directory has no author this node can establish: the \
                 directory's mode says which account may write there and says \
                 nothing about which process did, so under \
                 `signing = \"authenticated-boundary\"` it is REFUSED rather than \
                 assumed to be ours. The request is left unsigned and THE WALLET \
                 WAS NOT USED -- no key was read, no passphrase was wanted, nothing \
                 was decrypted. Connect to the socket named by \
                 `[wallet.boundary] socket` from an account listed in \
                 `authorized_accounts`. See docs/SIGNING-TRUST.md."
                    .into(),
            ));
        }
        // AND AN AUTHENTICATED ACCOUNT IS STILL NOT A PERSON. M-14 item 6.
        //
        // IT IS THIRD, IMMEDIATELY AFTER THE TWO GATES ABOVE, and for the same
        // reason they are where they are: no later check may return before it.
        //
        // WHY IT EXISTS AT ALL. The two gates above answer "which account" and
        // answer it with the kernel's word, which is as good as that question
        // gets. They do not answer "did anyone mean this". Any process running
        // as an allow-listed account -- a compromised script, a build step, a
        // dependency's installer -- satisfies both of them completely, and on a
        // node whose wallet is already unlocked that is the whole distance to
        // the key. Encryption at rest does not close it: the node is running.
        //
        // WHAT IT REQUIRES. Proof that the transfer THIS CALL IS ABOUT was
        // shown on this node's controlling terminal and that its code was typed
        // back. The id is checked, not merely the existence of an approval: an
        // approval is for one transfer, and carrying one to another request is
        // precisely the substitution the code is derived over the request to
        // prevent.
        if self.config.signing_trust()
            == crate::econ_node::config::SigningTrust::AuthenticatedBoundary
        {
            if !crate::econ_node::send_confirm::approval_covers(confirmation, &request.id) {
                return Err((
                    C::Unauthorized,
                    "this transfer was not confirmed at this node's terminal. Under \
                     `signing = \"authenticated-boundary\"` an authenticated account may \
                     ASK for a transfer; it cannot approve one. The node prints the \
                     network, destination, amount, fee and total on its own controlling \
                     terminal with a confirmation code, and signs only when that code is \
                     typed back there -- which the asking process cannot do. The request \
                     is left unsigned and THE WALLET WAS NOT USED: no key was read, no \
                     passphrase was wanted, nothing was decrypted. An approval shown for \
                     one transfer does not carry to another: the code is derived over the \
                     whole request. See docs/SIGNING-TRUST.md."
                        .into(),
                ));
            }
        }
        // AND NOTHING IS SIGNED WHILE A JOURNAL IS UNACCOUNTED FOR.
        //
        // CYCLE 19, PRIORITY 1: "Block new signing until recovery is
        // conclusively complete." `process_send_requests` already returns
        // before reaching any request when recovery is pending, so in the
        // node's own loop this is unreachable -- which is exactly why it is
        // here. The requirement is about the SIGNING BOUNDARY, and a boundary
        // that holds only because of the order of two loops in another
        // function is one refactor away from not holding. Whoever calls this
        // next gets the same refusal.
        //
        // IT IS CHECKED BEFORE THE KEY, like the gate above it: the wallet is
        // not touched on this path either.
        if !self.send_recovered {
            return Err((
                C::Unauthorized,
                format!(
                    "this node has a journaled send it cannot account for, so it is \
                     signing nothing new: {} The request is left unsigned and the wallet \
                     was not used. A journal is this node's record that a transaction was \
                     signed; signing another while one is unaccounted for could create a \
                     second transaction for work that may already be in flight.",
                    self.send_recovery_unresolved
                        .clone()
                        .unwrap_or_else(|| "journal recovery has not completed.".to_string())
                ),
            ));
        }
        if request.network != self.profile.id {
            return Err((
                C::NetworkMismatch,
                format!(
                    "the request is for `{}`; this node runs `{}`",
                    request.network, self.profile.id
                ),
            ));
        }
        // EXPIRED, AND THE OLD WORDING WAS A CLAIM THIS NODE CANNOT SUPPORT.
        //
        // CYCLE 20, PRIORITY 2, "define safe behavior when old results or
        // journals are pruned". It read "nothing was sent", and reaching this
        // line means only that no `.result` and no `.signed` exist for the id
        // -- `handle_request` returns earlier when either does. For a genuinely
        // new request that sat too long, "nothing was sent" is true. For a
        // REPEAT of an id whose answer has been aged out it is false, and
        // false in the worst direction: the operation may have been submitted
        // and settled, and the caller is handed a terminal answer saying it
        // was not.
        //
        // That case is reachable by construction and not by accident. The
        // retention rule keeps an answer while `now <= processed_unix +
        // REQUEST_TTL_SECS`; once it is gone, any repeat of that id is
        // necessarily past its own expiry, so this is exactly the branch a
        // forgotten repeat lands in.
        //
        // WHAT IT SAYS NOW is what is actually established: this attempt did
        // not execute, and this node holds no record of the id either way. It
        // does not say nothing was sent, and it does not pretend the node can
        // tell a first attempt from a repeat once the answer is gone -- which
        // it cannot, and which is the whole reason the wording mattered.
        // MEASURED AGAINST THE NODE'S OWN ACCEPTANCE TIME. CYCLE 21,
        // PRIORITY 1 requirements 2, 3 and 7.
        //
        // This read `request.created_unix`, a field the CALLER writes, and
        // that is the whole of the supplied finding. Two consequences, both
        // closed by this one line:
        //
        //   * A REFRESHED REPEAT. A caller resending an id with a new
        //     `created_unix` made it eligible again however long ago the
        //     operation really began, so the retention window -- measured on
        //     the node's `processed_unix` -- did not dominate the eligibility
        //     window, and cycle 20's "there is no third case" did not hold.
        //     `sq730`.
        //   * A TIMESTAMP IN THE FUTURE. `now > created + TTL` is false for
        //     as long as the caller cares to push `created_unix` forward, so
        //     a request could sit indefinitely and remain eligible. No test
        //     had to be written for that one to be true; it follows from the
        //     comparison.
        //
        // CLOCK ROLLBACK is safe in this direction and deliberately not
        // "handled". If `now` moves backwards the comparison simply stays
        // false and the operation does not expire EARLY, which is the
        // conservative error: an unexpired operation is protected by its own
        // record, while a prematurely expired one would be refused as
        // "not executed" and invite a resend. `saturating_add` keeps a record
        // with an absurd `accepted_unix` from wrapping into the past.
        if now > accepted_unix.saturating_add(REQUEST_TTL_SECS) {
            // ===== THE SENTENCE IS NOW CONDITIONAL. CYCLE 24, PRIORITY 2
            // requirement 6 =====
            //
            // WHAT STOOD HERE ENDED, with no condition on it at all, "and
            // its record carries no transaction, so nothing was ever signed
            // under this id."
            //
            // CYCLE 21 ALREADY ROUTED THE STATUS CORRECTLY. The call site
            // sends this refusal to `refuse_not_claiming_nothing_was_sent`
            // when the node cannot establish non-execution, and that
            // function answers `Indeterminate`. But it takes the refusal's
            // `detail` and passes it through UNCHANGED, so the caller
            // received a status meaning "the outcome is not established"
            // wrapped around a sentence meaning "the outcome is established
            // and it is nothing". `sq812` measured one such reply for an
            // operation whose key the test had watched being used.
            //
            // The sibling refusal twelve lines below has said the right
            // thing since Cycle 21 -- "WHETHER A PAYMENT WAS ALREADY MADE
            // UNDER THIS ID IS A SEPARATE QUESTION" -- which is how the two
            // came to disagree without anyone noticing.
            //
            // THE GATE ABOVE MAKES THIS UNREACHABLE WITH `Unknown` TODAY,
            // and it is corrected anyway. A reply that is true only because
            // of a check somewhere else in the same function is one edit
            // away from being false, and requirement 6 is about what the
            // caller is told, not about which line stopped them.
            let what_is_known = if mutations::expiry_wording_unconditional()
                || durable_signing.proves_non_execution()
            {
                "its record MEASURES that nothing was ever signed under this id"
            } else {
                "and WHETHER ANYTHING WAS SIGNED UNDER THIS ID IS NOT ESTABLISHED \
                 HERE: this node's record for it says so in terms. Reconcile against \
                 the chain before resending"
            };
            return Err((
                C::Expired,
                format!(
                    "this node accepted operation {} at {accepted_unix} and that is more \
                     than {REQUEST_TTL_SECS}s ago, so THIS ATTEMPT was not executed. The \
                     node holds no journal and no answer for it, {what_is_known}. Submit \
                     a new operation if the payment is still wanted.",
                    request.id
                ),
            ));
        }
        // AND THE CALLER'S OWN TIMESTAMP IS STILL ALLOWED TO REFUSE.
        //
        // CYCLE 21, PRIORITY 1 requirement 2, and the distinction the whole
        // finding turns on: a caller-controlled value may make this node do
        // LESS, never more. Using `created_unix` to GRANT eligibility was the
        // defect, because a repeat could refresh it and buy a second
        // transaction. Using it to REFUSE costs an attacker nothing they did
        // not already have -- they can simply not send the request -- and it
        // keeps a genuine protection: an instruction whose author believes it
        // long dead should not execute because it sat in a queue.
        //
        // Both checks must pass. The authoritative lifetime is the one above.
        if now > request.created_unix.saturating_add(REQUEST_TTL_SECS) {
            return Err((
                C::Expired,
                format!(
                    "the request says it was created at {} and that is more than \
                     {REQUEST_TTL_SECS}s ago, so it was not executed. This is the \
                     caller's own timestamp and it is used only to REFUSE: it cannot \
                     extend an operation's life, which is measured from this node's \
                     acceptance at {accepted_unix}. WHETHER A PAYMENT WAS ALREADY \
                     MADE UNDER THIS ID IS A SEPARATE QUESTION, and this node does \
                     NOT answer it: holding no durable record of the operation, it \
                     makes no claim either way, because an id whose record and \
                     answer have both been retired may already have paid. Query the \
                     destination before resending.",
                    request.created_unix
                ),
            ));
        }
        // A TIMESTAMP IN THE FUTURE IS NOT A REQUEST THIS NODE CAN REASON
        // ABOUT. Requirement 7, "timestamp manipulation".
        //
        // On frozen Cycle 20 source `now > created_unix + TTL` was false for
        // as long as a caller cared to push `created_unix` forward, so such a
        // request never expired and stayed eligible indefinitely. The
        // authoritative lifetime above already defangs that; this refuses it
        // outright rather than leaving a nonsensical value in a file that
        // records a payment. The tolerance is deliberately generous, because
        // a small skew between a client's clock and this node's is ordinary
        // and is not an attack.
        if request.created_unix > now.saturating_add(REQUEST_TTL_SECS) {
            return Err((
                C::MalformedRequest,
                format!(
                    "the request says it was created at {}, which is more than \
                     {REQUEST_TTL_SECS}s in this node's future; a creation time that has \
                     not happened yet cannot be reasoned about and is refused.",
                    request.created_unix
                ),
            ));
        }
        // ===== AND NOTHING IS SIGNED FOR AN OPERATION THIS NODE CANNOT SAY
        // IT HAS NOT ALREADY SIGNED FOR. CYCLE 24, PRIORITY 2 =====
        //
        // THE SUPPLIED FINDING, verbatim: "`SigningEvidence::Unknown` can
        // still permit a same-terms request to reach planning when the
        // journal, result, and tombstone are absent."
        //
        // IT WAS EXACTLY RIGHT. `handle_request` computed
        // `nothing_was_ever_signed_under_it` from this very record and then
        // handed it to NOTHING: the value appears in one match guard, on the
        // `Err` side, where it can only soften the WORDING of a refusal that
        // had already happened for some other reason. If every other check
        // passed -- and inside the operation's own lifetime they do -- the
        // key was reached with a record on disk saying the node could not
        // establish whether it had used that key already. `sq810` restarts a
        // real process in the signing window and measures it.
        //
        // AND THE TYPE ALREADY SAID SO. `SigningEvidence::Unknown`'s own
        // documentation, written in Cycle 23 and unchanged since, reads:
        // "Fail closed: no terminal `Failed`, no claim of non-execution, and
        // no second signature." Two of those three were enforced. This is
        // the third.
        //
        // IT IS HERE, BESIDE THE OTHER TWO SIGNING GATES, AND NOT AT THE
        // CALL SITE, for the reason the recovery gate above states about
        // itself: a boundary that holds only because of the order of
        // decisions in another function is one refactor away from not
        // holding. Requirement 2 names `validate_and_sign` AND its callers,
        // so the value is computed by the caller and ENFORCED here, where no
        // future caller can route around it.
        //
        // IT IS CHECKED BEFORE THE KEY AND BEFORE THE WALLET, like both
        // gates above it.
        //
        // ===== WHAT IT COSTS, STATED PLAINLY =====
        //
        // An operation interrupted between the marker and its journal is NOT
        // replanned under the same id, even though in that particular window
        // nothing had been signed yet. The node cannot tell that window from
        // the one where a transaction exists, which is what `Unknown` means,
        // so it refuses both. The caller is told `Indeterminate` -- not
        // `Failed`, which would be a claim -- the instruction is KEPT, and
        // the payment can be made under a new operation id once the operator
        // has reconciled. `sq810` measured the frozen behaviour here: a
        // payment that WOULD have gone out on the next round now does not.
        // That is an availability cost taken deliberately, it is recorded in
        // `CYCLE-24-OPERATION-IDENTITY.md`, and it is the direction the
        // directive asks for in terms: "prevent signing or replanning when
        // previous execution is unknown".
        //
        // `NeverSigned` IS THE ONLY VALUE THAT PASSES, and the question is
        // asked through `proves_non_execution` so it cannot drift from the
        // type.
        if !mutations::signing_evidence_gate_removed() && !durable_signing.proves_non_execution() {
            return Err((
                C::ExecutionUnknown,
                format!(
                    "this node holds a durable record for operation {} saying that it \
                     CANNOT ESTABLISH whether a transaction was already signed under \
                     that id ({durable_signing:?}). The record is written on the last \
                     line before the signing key is used and is only upgraded once a \
                     journal is durable, so this state means a key MAY have been used \
                     here and the evidence of what became of it did not survive. \
                     Nothing was planned, nothing was signed, and THE WALLET WAS NOT \
                     USED. This node does NOT claim nothing was spent -- that is the \
                     claim it is refusing to make. Reconcile this operation against the \
                     chain and this node's wallet history; if the payment is still \
                     wanted after that, submit it under a NEW operation id.",
                    request.id
                ),
            ));
        }
        // WHERE IT SITS, AND WHY NOT FIRST. The two gates above are the
        // trust gate and the recovery gate, and both argue in their own
        // comments that they must precede everything because they protect
        // the WALLET. This one protects the wallet too and is still well
        // upstream of it -- but it is placed AFTER the three time checks
        // rather than beside them, deliberately:
        //
        //   * AN EXPIRED OPERATION SHOULD BE TOLD IT EXPIRED. When a request
        //     is both expired and unknown, the expiry refusal is the one
        //     that explains why THIS attempt did nothing, and since
        //     requirement 6's correction it carries the uncertainty too --
        //     "WHETHER ANYTHING WAS SIGNED UNDER THIS ID IS NOT ESTABLISHED
        //     HERE". No fact is lost by letting it answer first.
        //   * AND THE WORDING WOULD OTHERWISE BE UNREACHABLE. With this gate
        //     ahead of the expiry checks, no `Unknown` operation can ever
        //     reach them, so requirement 6's correction would be dead code
        //     that no test could exercise -- and `sq812` would have passed
        //     while measuring this gate instead of the sentence it is about.
        //     That is precisely the shape of failure P7 requirement 4 asks
        //     to be checked for, and it was found by checking.
        //
        // NEITHER PATH SIGNS, and neither answer is terminal, so the order
        // decides what the caller is told and nothing else.

        if self.wallet.is_locked() {
            return Err((C::WalletLocked, "the wallet is locked".into()));
        }
        self.send_readiness()?;
        let to = self
            .wallet
            .parse_address(&request.to)
            .map_err(|e| classify_wallet_error(&e))?;
        if request.amount_stardust == 0 {
            return Err((
                C::InvalidAmount,
                "the amount must be greater than zero".into(),
            ));
        }
        let fee = match request.fee_stardust {
            Some(f) => {
                check_fee_cap(f)?;
                FeeChoice::Explicit(f)
            }
            None => FeeChoice::Estimated,
        };
        let spend = SpendRequest {
            outputs: vec![SpendOutput::to_address(&to, request.amount_stardust)],
            fee,
            change_to: None,
            locktime: 0,
        };
        // ===== CYCLE 23, PRIORITY 1 requirement 1: THE LAST DURABLE TRUTH
        // BEFORE A SIGNATURE CAN EXIST =====
        //
        // "Never treat a failed or indeterminate ID-to-txid binding write as
        // successful persistence." The binding write happens AFTER signing,
        // and on the failure path there is nothing left to write it with. So
        // the fact that a signature is about to exist is recorded HERE, where
        // the write can still be allowed to fail safely, and the record is
        // downgraded from `NeverSigned` to `Unknown`.
        //
        // WHY THIS MUST COMMIT, AND WHY FAILING CLOSED COSTS NOTHING.
        // Nothing has been signed at this line -- the counter below is the
        // first thing that even observes the key. A refusal here is a
        // refusal of an operation that produced no transaction, so the
        // terminal `Failed` the caller receives ("nothing was spent") is
        // true, and the request can be retried under the same operation id.
        // Had this write been best-effort too, a crash-free failure would
        // have left `NeverSigned` on disk for an operation that went on to
        // sign and pay -- the very inversion `sq780` measures.
        //
        // WHAT IT COSTS, STATED PLAINLY: an operation whose WALLET call fails
        // after this line keeps `Unknown` for ever, so its eventual
        // retirement answers `Indeterminate` rather than the crisper "no
        // transaction was ever signed". That is the conservative direction
        // and the directive asks for it in terms. It is recorded as a
        // limitation in `CYCLE-23-OPERATION-IDENTITY.md` rather than left for
        // a reader to discover.
        let about_to_sign = OperationRecord {
            version: SEND_VERSION,
            id: request.id.clone(),
            terms: terms.to_string(),
            accepted_unix,
            txid: None,
            signing: SigningEvidence::Unknown,
        };
        let marker = serde_json::to_vec(&about_to_sign).map_err(|e| {
            (
                C::Internal,
                format!(
                    "the operation record for {} could not be serialized: {e}",
                    request.id
                ),
            )
        })?;
        match queue.write_replacing_reporting(&leaf_for(&request.id, "op"), &marker) {
            Published::Committed => {}
            Published::NotCommitted(e) => {
                return Err((
                    C::Internal,
                    format!(
                        "the operation record for {} could not be updated before signing \
                         ({e}), and this node will not sign a transaction it cannot \
                         durably admit to having signed; nothing was signed and nothing \
                         was sent",
                        request.id
                    ),
                ));
            }
            Published::Indeterminate(e) => {
                return Err((
                    C::Internal,
                    format!(
                        "whether the operation record for {} was updated before signing \
                         neither committed nor provably failed ({e}), so this node will \
                         not sign; nothing was signed and nothing was sent",
                        request.id
                    ),
                ));
            }
        }
        // INTERRUPTION BOUNDARY: THE RECORD NOW SAYS `Unknown` AND NOTHING
        // HAS BEEN SIGNED. CYCLE 24, PRIORITY 2.
        //
        // This is the window the Codex finding is about, and it had no
        // boundary because until this cycle nothing distinguished it: the
        // record on disk says "a key may have been used under this id", the
        // key is used on the next line but one, and the journal that would
        // record it is not durable until `journal_and_submit`. A process that
        // dies anywhere in here restarts holding exactly the state the
        // finding names -- `Unknown`, no journal, no reply, no tombstone --
        // and `sq810` restarts a real second process on it.
        //
        // It is `#[cfg(test)]` through `crash_point`'s own no-op twin, so no
        // shipped binary contains it. `sd623` measures that for the family.
        crash_point("signing-marked");
        // THE LAST LINE BEFORE THE KEY IS USED. Every check that authorizes a
        // request is upstream of this point; the counter is here so a test can
        // assert that an unauthorized request never arrives, rather than
        // inferring it from an outcome that has other causes.
        #[cfg(test)]
        signing_reached::record();
        let (plan, tx) = self
            .wallet
            .create_transaction(&spend)
            .map_err(|e| classify_wallet_error(&e))?;
        Ok((tx, plan.fee, plan.change))
    }

    /// Journal first, then admit through the one admission path.
    fn journal_and_submit(
        &mut self,
        queue: &Queue,
        request: &SendRequestFile,
        (tx, fee, change): (Transaction, u64, u64),
        now: u64,
        accepted_unix: u64,
    ) -> Result<Handled, NodeError> {
        let journal = SignedJournal {
            version: SEND_VERSION,
            id: request.id.clone(),
            txid: hex::encode(tx.txid()),
            tx_hex: hex::encode(tx.serialize()),
            to: request.to.clone(),
            amount_stardust: request.amount_stardust,
            fee_stardust: fee,
            change_stardust: change,
            signed_unix: now,
        };
        let signed_leaf = leaf_for(&request.id, "signed");
        let bytes = serde_json::to_vec_pretty(&journal).unwrap_or_default();
        if bytes.is_empty() {
            // Nothing was written at all, so nothing was admitted and nothing
            // was spent: refusing is safe and "nothing was sent" is true.
            return self.refuse(
                queue,
                &request.id,
                Some(request),
                (
                    SendErrorClass::Internal,
                    "the transaction could not be serialized for the journal; nothing was \
                     sent"
                        .into(),
                ),
                now,
            );
        }
        // ========== THE JOURNAL'S OUTCOME, ALL THREE OF IT ==========
        //
        // CYCLE 19, PRIORITY 1, REQUIREMENTS 1, 2 AND 4. This was
        //
        //     if bytes.is_empty() || queue.publish(&signed_leaf, &bytes).is_err()
        //
        // and the cycle-18 review is exact about what that costs:
        // `journal_and_submit` "treats either error as a definite failure and
        // writes 'nothing was sent'. If journal publication is indeterminate,
        // a journal can remain visible after that refusal."
        //
        // The three branches below are three different facts about the world
        // and they get three different answers.
        match queue.publish_reporting(&signed_leaf, &bytes) {
            // The journal is in the queue. Carry on and admit.
            Published::Committed => {
                // INTERRUPTION BOUNDARY: the exact signed bytes are durable
                // and the identity record does not yet name them. CYCLE 21,
                // PRIORITY 4 -- `sq743`, and `sq747`'s control.
                crash_point("journal-published");
                // BIND THE OPERATION TO THE TRANSACTION IT SIGNED. CYCLE 21,
                // PRIORITY 1 requirement 1, and done HERE because the journal
                // is durable as of the line above -- a record naming a txid
                // whose journal never reached the disk would be a claim about
                // a transaction that may not exist.
                //
                // BEST EFFORT, AND THAT IS SAFE RATHER THAN SLOPPY. The
                // protection does not rest on this write:
                //
                //   * While the journal is on disk it is the stronger record
                //     and `handle_request` stops on it before reaching the
                //     operation record at all.
                //   * The journal is pruned only once a TERMINAL ANSWER
                //     exists, and a terminal answer stops a repeat earlier
                //     still.
                //   * An answer is retained until at least `processed_unix +
                //     REQUEST_TTL_SECS`, and `processed_unix >=
                //     accepted_unix`, so the answer cannot be gone while
                //     `now <= accepted_unix + REQUEST_TTL_SECS` -- which is
                //     exactly the window in which anything may be planned.
                //
                // So failing to write this costs diagnostics, not safety,
                // and refusing a successfully journaled transaction because
                // a 300-byte bookkeeping update failed would be the worse
                // trade. What it buys when it DOES land is the message an
                // operator gets when journal and answer have both been lost:
                // which transaction this operation signed.
                let record = OperationRecord {
                    version: SEND_VERSION,
                    id: request.id.clone(),
                    terms: terms_digest(request),
                    accepted_unix,
                    txid: Some(journal.txid.clone()),
                    signing: SigningEvidence::Signed,
                };
                // ===== CYCLE 23, PRIORITY 1 requirement 1 =====
                //
                // STILL BEST EFFORT, AND NOW THAT IS SOUND RATHER THAN MERELY
                // DEFENSIBLE. The trade the comment above describes is the
                // right one and it is kept: a journaled, signed transaction
                // is not refused because a bookkeeping update failed.
                //
                // WHAT CHANGED IS WHAT ITS FAILURE MEANS. The record on disk
                // already says `signing: Unknown` -- written on the last line
                // before the key was used, and that write had to COMMIT or
                // nothing would have been signed. So a failure here leaves
                // "a transaction may exist under this id and this node cannot
                // name it", which is true, instead of the frozen source's
                // `txid: None` that `answer_retired` read as "nothing was
                // ever signed". The directive's requirement is that a failed
                // binding write is never treated as successful persistence;
                // it is not, because the persistence that matters happened
                // earlier and is not this write.
                //
                // AND THE TXID IS RECOVERABLE WHILE THE JOURNAL LIVES:
                // `prune_send_dir` repairs this binding from the journal
                // before it is allowed to collect it.
                if let Ok(b) = serde_json::to_vec(&record) {
                    let _ = queue.write_replacing_reporting(&leaf_for(&request.id, "op"), &b);
                }
                // INTERRUPTION BOUNDARY: the identity record now names the
                // transaction, and nothing has been admitted. CYCLE 21,
                // PRIORITY 4 -- `sq744`.
                crash_point("operation-bound");
            }
            // MEASURED not to be in the queue. Nothing was admitted, so
            // nothing was spent, and saying so is a statement this node can
            // support.
            Published::NotCommitted(e) => {
                return self.refuse(
                    queue,
                    &request.id,
                    Some(request),
                    (
                        SendErrorClass::Internal,
                        format!(
                            "could not record the transaction durably, and the journal was \
                             measured not to have been written ({e}); nothing was sent"
                        ),
                    ),
                    now,
                );
            }
            // THE JOURNAL MAY BE THERE. Three things follow, and each of them
            // is a requirement rather than a preference:
            //
            //   * NOTHING IS ADMITTED. A transaction admitted without a
            //     journal known to exist is the exact thing the journal is
            //     for. The transaction is signed and goes no further.
            //   * THE ANSWER IS NOT TERMINAL. `Failed` means "nothing was
            //     spent"; this node cannot say that, and `Submitted` would be
            //     worse. `SendStatus::Indeterminate` says what is true, and
            //     is the only status `finish_from_journal` will supersede.
            //   * RECOVERY GOES BACK TO PENDING, so the next round rescans
            //     the queue, and until it concludes NOTHING NEW IS SIGNED.
            //     If the journal is there, recovery admits it and writes the
            //     terminal answer. If it is genuinely absent, recovery
            //     completes and this request can be planned again -- which is
            //     safe precisely because nothing was admitted.
            Published::Indeterminate(e) => {
                let detail = format!(
                    "the transaction for request {} was signed, and recording its journal \
                     at {:?} neither committed nor provably failed ({e}). It was NOT \
                     submitted and nothing is known to have been spent. No new request \
                     will be signed until this node has reconciled the queue.",
                    request.id, signed_leaf
                );
                self.send_recovered = false;
                self.send_recovery_unresolved = Some(detail.clone());
                self.answer(
                    queue,
                    indeterminate_result(&journal, self.wallet.tip_height(), now, detail),
                );
                return Ok(Handled::Indeterminate);
            }
        }
        match self.admit_signed(&tx)? {
            Ok(Admission::Candidate) => {
                // ADMISSION IS NOT PUBLICATION. CYCLE 20, PRIORITY 1,
                // REQUIREMENT 2. The transaction is in the mempool as of the
                // line above. Whether the caller can READ that fact is a
                // separate event with its own three-outcome answer, and
                // cycle 19 discarded that answer on exactly this line while
                // handling it correctly on the refusal path.
                //
                // INTERRUPTION BOUNDARY: the transaction is in THIS process's
                // mempool and nobody can read that it is. The mempool is
                // in-memory, so an interruption here loses the admission and
                // leaves the journal as the only evidence it happened. CYCLE
                // 21, PRIORITY 4 -- `sq745`.
                crash_point("admitted");
                let reported = self.answer(
                    queue,
                    submitted_result(&journal, self.wallet.tip_height(), now),
                );
                // INTERRUPTION BOUNDARY: the terminal answer is durable and
                // the request has not been taken out of the queue. CYCLE 21,
                // PRIORITY 4 -- `sq746`.
                crash_point("reply-published");
                Ok(self.settle_reported(reported, &request.id, &journal.txid))
            }
            // AN ORPHAN IS NOT A SUBMITTED PAYMENT. CYCLE 21, PRIORITY 2.
            //
            // Reaching this on the signing path means the inputs this
            // transaction was planned against were consumed between planning
            // and admission. The bytes are real and journaled, and they can
            // still become valid if those outputs reappear, so neither
            // `Submitted` nor `Failed` is true: `Failed` would say nothing
            // was spent, and whether anything was spent is the open
            // question. The journal STAYS and nothing new is signed.
            Ok(Admission::Orphan(missing)) => Ok(self.leave_unresolved(
                &request.id,
                format!(
                    "transaction {} was signed and journaled, and the mempool BUFFERED \
                     IT AS AN ORPHAN rather than admitting it: {} of its inputs are not \
                     available ({}). It is therefore not a candidate for any block and \
                     is NOT reported as submitted. The inputs were available when it \
                     was planned, so something consumed them in between. The journal is \
                     kept and nothing further is signed for this operation.",
                    journal.txid,
                    missing.len(),
                    missing
                        .iter()
                        .map(|op| format!("{}:{}", hex::encode(op.txid), op.index))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )),
            Err(e) => {
                // Never admitted, so never relayed: the claim can go.
                let answered = self.refuse(
                    queue,
                    &request.id,
                    Some(request),
                    classify_wallet_error(&e),
                    now,
                );
                let _ = queue.remove(&signed_leaf);
                answered
            }
        }
    }

    /// Re-admit a journal's exact bytes and make sure the request has an answer.
    /// Never plans or signs.
    fn finish_from_journal(
        &mut self,
        queue: &Queue,
        id: &str,
        now: u64,
    ) -> Result<Handled, NodeError> {
        // THE JOURNAL IS ATTRIBUTED TOO (cycle 15). A journal cannot be forged
        // into a spend -- its transaction carries this wallet's signature and
        // `admit_signed` would refuse anything else -- so this is not where the
        // 0A defect was. It is read the same way regardless, because a file in
        // this directory that this account did not write is a fact worth
        // refusing on wherever it appears, and because leaving one unverified
        // read beside a verified one invites the next reader to copy the wrong
        // one.
        // WHAT THE CALLER HAS ALREADY BEEN TOLD, read and PARSED before
        // anything is admitted.
        //
        // CYCLE 19, PRIORITY 1, REQUIREMENT 4: "Ensure recovery cannot admit
        // an indeterminate journal in contradiction to a terminal result
        // previously shown to the caller."
        //
        // Cycle 18 asked `queue.holds(&result_leaf)` -- does a file exist --
        // and asked it AFTER `admit_signed`. Both are wrong for this
        // requirement. A `.result` saying `failed`, whose own documentation
        // reads "nothing was spent", is a terminal statement to a person; if
        // recovery then admits the journal, that person was told the payment
        // did not happen and the payment happened. Existence is also the
        // wrong question: this build writes a NON-terminal status, and a
        // reconciliation that treats it as terminal would never reconcile
        // anything.
        let existing = existing_result(queue, id);
        if matches!(existing, ExistingResult::Unreadable) {
            // Nothing is admitted on a guess about what the caller knows.
            return Ok(self.leave_unresolved(
                id,
                format!(
                    "the answer already written for request {id} could not be read or \
                     parsed, so what the caller has been told is unknown. The journal is \
                     NOT re-admitted and is left where it is."
                ),
            ));
        }
        // AND THE SAME FOR AN EXISTENCE CHECK THAT COULD NOT BE MADE. CYCLE
        // 21, PRIORITY 3: re-admitting here would be acting on the assumption
        // that no answer exists, which is precisely what was not established.
        if let ExistingResult::Unestablished(e) = &existing {
            return Ok(self.leave_unresolved(
                id,
                format!(
                    "whether an answer is already written for request {id} could not be \
                     established ({e}), so what the caller has been told is unknown. The \
                     journal is NOT re-admitted and is left where it is."
                ),
            ));
        }
        // THE JOURNAL ITSELF. The read and the parse are now SEPARATE
        // failures, because they mean different things and cycle 18 gave them
        // one answer.
        //
        // `queue.read(..).ok().and_then(parse)` collapsed "this node could
        // not read the file right now" into "this journal is corrupt", and
        // then wrote a TERMINAL `failed` answer. That answer is read by
        // `prune_send_dir`, which deletes a journal whose result is `failed`
        // -- so one transient read error (a sharing violation, an I/O error,
        // a lock) destroyed a perfectly good journal for a transaction that
        // may already have been relayed. Neither branch writes a terminal
        // answer any more.
        let raw = match queue.read(&leaf_for(id, "signed"), MAX_JOURNAL_BYTES) {
            Ok(b) => b,
            Err(e) => {
                return Ok(self.leave_unresolved(
                    id,
                    format!(
                        "the journal for request {id} could not be READ: {}. That is not \
                         evidence that it is corrupt and it is not evidence about what the \
                         transaction did. The journal is untouched and nothing was \
                         re-admitted.",
                        e.reason()
                    ),
                ));
            }
        };
        let parsed = serde_json::from_slice::<SignedJournal>(&raw)
            .ok()
            .and_then(|j| {
                let tx = Transaction::deserialize(&hex::decode(&j.tx_hex).ok()?).ok()?;
                (hex::encode(tx.txid()) == j.txid && j.id == id).then_some((j, tx))
            });
        let Some((journal, tx)) = parsed else {
            // READ, AND GENUINELY UNUSABLE. This node can never admit it, so
            // it cannot establish whether the transaction it describes was
            // ever admitted or relayed -- which was decided before the crash,
            // not here. Cycle 18 answered `failed`, meaning "nothing was
            // spent"; that is a claim about a transaction this node cannot
            // even deserialize.
            //
            // THE COST OF THIS IS DELIBERATE AND IT IS REAL: one unusable
            // journal file leaves recovery pending, and nothing new is signed
            // until an operator deals with it. That is the directive's
            // instruction -- "Preserve pending recovery when an outstanding
            // journal has no verified terminal disposition. Block new signing
            // until recovery is conclusively complete" -- and the message
            // below is written so the operator knows exactly which file.
            return Ok(self.leave_unresolved(
                id,
                format!(
                    "the journal for request {id} was read but does not parse as this \
                     node's own signed record of a transaction, so whether that \
                     transaction was ever admitted or relayed cannot be established here. \
                     It was NOT re-sent and no other transaction was created. Move or \
                     remove {:?} in the node's send directory to let signing resume.",
                    leaf_for(id, "signed")
                ),
            ));
        };
        // A TERMINAL `failed` MUST NOT BE CONTRADICTED. The caller holds a
        // statement that nothing was spent. Honouring it means not admitting:
        // the journal stays unadmitted, `prune_send_dir` collects it on the
        // strength of that same `failed` answer, and the two agree.
        if matches!(existing, ExistingResult::Terminal(SendStatus::Failed, _)) {
            return Ok(Handled::Dropped);
        }
        // ===== CYCLE 24, PRIORITY 3: THE RECORDS ARE CONSULTED BEFORE THE
        // MEMPOOL IS =====
        //
        // THE FINDING, in the supplied words: "`finish_from_journal` can
        // re-admit a transaction before comparing the journal with the
        // operation binding or tombstone."
        //
        // WHAT STOOD HERE. The ONLY cross-record check before `admit_signed`
        // was the `Terminal(Failed, _)` shortcut four lines up -- a
        // comparison of one STATUS against one enum variant. The operation
        // binding was never read on this path, and neither was the
        // tombstone. A journal file at an operation's name was, by itself,
        // sufficient instruction to put a transaction into the mempool and
        // then to publish a TERMINAL `Submitted` reply naming it.
        //
        // TWO STATES THAT REACHES, BOTH REPRODUCED:
        //
        //   * `sq830`: the binding says operation X signed transaction A and
        //     the journal at X's name carries transaction B. The journal is
        //     admitted and the caller is told X paid B, while this node's own
        //     durable binding for X says A. Nothing compared them.
        //   * `sq831`: a tombstone for X says this node RETIRED it, answered
        //     `Submitted`. Recovery finds a journal at X's name after a
        //     restart, admits it, and answers `Submitted` a second time for
        //     an operation this node's own record says it has finished with.
        //     The acceptance path has refused that id since Cycle 22 on the
        //     strength of that tombstone; the RECOVERY path never read it.
        //
        // ONE DECISION, THREE READERS. `record_agreement` is the same
        // function `prune_send_dir` consults, asked the other question.
        // Pruning may collect a RETIRED operation's journal -- that is what
        // retirement is for -- so only `permits_readmission` consults
        // `retired`. This single call covers BOTH sites the directive names
        // on this path: the re-admission below, and the terminal reply
        // published further down, which is reachable only through it.
        //
        // UNRESOLVED, NOT DROPPED, AND NOT A TERMINAL ANSWER. This node
        // cannot tell which of two disagreeing records is wrong, so it states
        // that and stops: no admission, no reply, the journal untouched. It
        // CONVERGES -- `prune_send_dir` still collects the journal once the
        // records it CAN compare agree, after which there is nothing left
        // here to be unresolved about.
        let readmission = record_agreement(
            &existing,
            Some(journal.txid.as_str()),
            &read_operation(queue, id),
            &read_tombstone(queue, id),
        );
        if !mutations::readmission_agreement_removed() && !readmission.permits_readmission() {
            let why = if let Some(what) = &readmission.not_established {
                format!(
                    "a journal for request {id} naming transaction {} is on disk, but \
                     {what} could not be read or its existence could not be established. \
                     A record this node cannot read is NOT agreement that the operation \
                     is outstanding. The transaction was NOT re-admitted, no reply was \
                     published, and the journal is left where it is.",
                    journal.txid
                )
            } else if readmission.retired {
                format!(
                    "a journal for request {id} naming transaction {} is on disk, but \
                     this node holds its own TOMBSTONE for that operation: it has already \
                     retired it and is finished with it. A journal surviving retirement is \
                     a record that should not be there; it is NOT an instruction to pay \
                     again. The transaction was NOT re-admitted and no second reply was \
                     published.",
                    journal.txid
                )
            } else if let Some(what) = &readmission.contradicted {
                // CYCLE 25, PRIORITY 2 requirements 3, 6 and 9. The answer
                // already shown to the caller claims categorical
                // non-execution while this node's own durable records name a
                // signed transaction. THE ANSWER IS NOT OVERWRITTEN AND THE
                // JOURNAL IS NOT ADMITTED: this node cannot establish which
                // statement is true, and the directive is explicit that an
                // ambiguous outcome must not be turned into a categorical
                // one in either direction.
                format!(
                    "a journal for request {id} names transaction {}, and {what}. This \
                     node cannot establish which statement is true, so it will neither \
                     re-admit the transaction nor let the FAILED answer stand as \
                     established. Nothing was re-admitted, no reply was published, and \
                     the journal, the result, the binding and any tombstone are all left \
                     where they are so the contradiction can be reconciled.",
                    journal.txid
                )
            } else {
                format!(
                    "a journal for request {id} names transaction {}, and this node's own \
                     durable records for that operation name a DIFFERENT transaction. One \
                     of them is wrong and this node cannot tell which, so it will not \
                     admit either or tell the caller that one of them was paid. Nothing \
                     was re-admitted and the journal is left where it is. Reconcile this \
                     operation against the chain.",
                    journal.txid
                )
            };
            return Ok(self.leave_unresolved(id, why));
        }
        let admitted = self.admit_signed(&tx)?;
        // ===== THE INDEX REFRESH FAILURE IS NOT DISCARDED. CYCLE 22,
        // PRIORITY 2 requirement 1 =====
        //
        // The index is advanced BEFORE the classification so that an index
        // merely LAGGING the chain does not read as "cannot establish". That
        // part is cycle 21's and it stands.
        //
        // WHAT WAS WRONG WAS THE `let _`. The comment that stood here said
        // the refresh was "best-effort on purpose -- if it fails, the
        // classification below says so", and that was NOT TRUE: the
        // classification below reads the index without knowing whether the
        // refresh succeeded, so a stale index and a current one arrived at it
        // looking identical. That is precisely the state the supplied
        // cycle-21 finding describes -- "transaction-index state can be stale
        // or belong to a different chain branch" -- and this one line is how
        // a node that had every means to notice arranged not to.
        //
        // IT IS NOW FAIL-CLOSED. A refresh that did not succeed means the
        // index may describe a chain state this node has moved on from, so
        // nothing terminal is concluded from it on this round. The
        // re-admission above has already happened and is harmless: admitting
        // a transaction the mempool already holds is idempotent, and the
        // journal is kept, so a later round reclassifies against an index
        // that is current.
        match self.index_once() {
            Ok(()) => {}
            // THE FROZEN `let _ =`: the failure reaches nothing. `sq761` arms it.
            Err(_) if mutations::index_failure_discarded() => {}
            Err(e) => {
                return Ok(self.leave_unresolved(
                    id,
                    format!(
                        "the transaction index could not be advanced to the active chain \
                     ({e:?}) before classifying the journal for request {id}, so neither \
                     an entry in it nor an absence from it is evidence about the chain \
                     this node is actually on. Nothing terminal was concluded, the \
                     journal is kept, and nothing new is signed until this resolves."
                    ),
                ));
            }
        }
        let outcome = self.on_chain(&tx)?;
        match admitted {
            Ok(Admission::Candidate) => {}
            // ESTABLISHED CONFIRMED, so the orphan buffer is beside the
            // point: the payment is on the chain. CYCLE 21, PRIORITY 2
            // requirement 3 -- "account for original outputs subsequently
            // being spent" -- is this arm, reached when a long-confirmed
            // transaction's outputs have all moved on and the mempool can no
            // longer resolve its inputs.
            Ok(Admission::Orphan(_)) if outcome.is_confirmed_payment() => {}
            // AN ORPHAN AND NOT ESTABLISHED CONFIRMED. Its inputs are not
            // available, so it is not a candidate for any block; where they
            // were taken by a conflict it never will be. Not `Submitted`,
            // and not `Failed` either -- see the refusal arm below for why
            // `Failed` would be a false statement here.
            Ok(Admission::Orphan(missing)) => {
                return Ok(self.leave_unresolved(
                    id,
                    format!(
                        "transaction {} was NOT admitted: the mempool buffered it as an \
                         orphan because {} of its inputs are not available ({}), so it \
                         is not a candidate for any block. {} It is NOT reported as \
                         submitted, and the journal is kept.",
                        journal.txid,
                        missing.len(),
                        missing
                            .iter()
                            .map(|op| format!("{}:{}", hex::encode(op.txid), op.index))
                            .collect::<Vec<_>>()
                            .join(", "),
                        match &outcome {
                            OnChain::Replaced =>
                                "It was never in a block on the active chain and its \
                                 inputs are spent by a different transaction, so this \
                                 operation did not pay and re-sending these bytes never \
                                 will.",
                            OnChain::Ambiguous(_) =>
                                "Whether it ever confirmed could not be established \
                                 here.",
                            _ =>
                                "Its inputs may reappear, in which case these bytes \
                                  become valid again.",
                        }
                    ),
                ));
            }
            // ESTABLISHED CONFIRMED. The transaction is on the chain, so the
            // mempool refusing it now means only that it is no longer a
            // candidate -- which is what confirmation does.
            //
            // THIS WAS `Err(_) if confirmed`, WHERE `confirmed` WAS
            // `on_chain(..) != OnChain::Unconfirmed`. CYCLE 21, PRIORITY 2:
            // that expression was also true for a transaction that had never
            // been in a block, so a lost double-spend arrived here, had its
            // admission refusal discarded, and was published as `Submitted`.
            Err(_) if outcome.is_confirmed_payment() => {}
            Err(e) => {
                // ADMISSION REFUSED AND THE TRANSACTION IS NOT ESTABLISHED
                // CONFIRMED. CYCLE 21, PRIORITY 2 requirements 6 and 8.
                //
                // `refuse` writes `SendStatus::Failed`, and this file is
                // explicit elsewhere about what that status MEANS to the
                // person who reads it: "The caller holds a statement that
                // nothing was spent." For both states below that statement
                // would be FALSE -- the inputs of this transaction are
                // spent, which is exactly how it got here -- so neither may
                // be turned into a definite failure merely to let recovery
                // finish. The directive says so in terms: "Do not turn
                // ambiguous outcomes into success or definite failure merely
                // to make recovery complete."
                //
                // `Replaced` is FINAL and still not reportable as `Failed`:
                // the money moved, just not through these bytes.
                let unresolved_why = match &outcome {
                    OnChain::Replaced => Some(format!(
                        "transaction {} was NEVER in a block on the active chain, and \
                         its inputs have been spent by a different transaction, so this \
                         operation did not pay and re-sending these bytes never will. \
                         The inputs ARE spent, so this is NOT the same thing as \
                         'nothing was sent' and it is not reported as such. The journal \
                         is kept so the exact signed bytes remain inspectable. The \
                         mempool's refusal was: {e}",
                        journal.txid
                    )),
                    OnChain::Ambiguous(why) => Some(format!(
                        "whether transaction {} ever confirmed could not be established: \
                         {why}. Its inputs are spent and it is not pending, so it either \
                         paid and was spent onward or was replaced -- and this node \
                         will not pick one. The journal is kept and nothing new is \
                         signed. The mempool's refusal was: {e}",
                        journal.txid
                    )),
                    OnChain::Confirmed(_) | OnChain::ConfirmedSpent(_) => None,
                    OnChain::Unconfirmed => None,
                };
                if let Some(why) = unresolved_why {
                    return Ok(self.leave_unresolved(id, why));
                }
                // A terminal answer already shown is not overwritten; without
                // one, the refusal is this request's first and only answer.
                // CYCLE 27, PRIORITY 2: "already shown" requires an answer that
                // says something. An incoherent one is left exactly where it is.
                if let ExistingResult::Terminal(st, tx) = &existing {
                    if let Some(why) = status_txid_coherence(*st, tx.as_deref()) {
                        return Ok(self.leave_unresolved(id, why));
                    }
                    return Ok(Handled::Dropped);
                }
                return self.refuse(queue, id, None, classify_wallet_error(&e), now);
            }
        }
        // ADMITTED. A terminal `submitted` already on disk says the same
        // thing, so it is left alone; an INDETERMINATE answer is superseded,
        // which is the whole reason that status exists.
        // CYCLE 27, PRIORITY 2: ditto on the admitted path. A terminal
        // `submitted` that names nothing does NOT say the same thing as this
        // admission, so it may not suppress publication of the real answer.
        if let ExistingResult::Terminal(st, tx) = &existing {
            if let Some(why) = status_txid_coherence(*st, tx.as_deref()) {
                return Ok(self.leave_unresolved(id, why));
            }
            return Ok(Handled::Dropped);
        }
        // ADMISSION IS NOT PUBLICATION, ON THE RECOVERY PATH TOO. CYCLE 20,
        // PRIORITY 1, REQUIREMENT 6: journal replay and reply publication are
        // handled INDEPENDENTLY. The replay above has succeeded; if the reply
        // does not reach the disk, this journal STAYS and recovery stays
        // pending, so a later round repairs the reply instead of reporting a
        // success nobody can read and then pruning the evidence.
        let reported = self.answer(
            queue,
            submitted_result(&journal, self.wallet.tip_height(), now),
        );
        Ok(self.settle_reported(reported, id, &journal.txid))
    }

    /// Record that a journal has no verified terminal disposition: recovery
    /// stays pending, nothing new is signed, and the journal is untouched.
    ///
    /// CYCLE 19, PRIORITY 1. Deliberately writes NO result file. Every caller
    /// reaches here because something about this id could not be established,
    /// and writing an answer would be inventing one.
    fn leave_unresolved(&mut self, id: &str, why: String) -> Handled {
        let detail = format!("request {id}: {why}");
        self.send_recovered = false;
        self.send_recovery_unresolved = Some(detail);
        Handled::Unresolved
    }

    /// An ADMITTED transaction's round outcome, decided by whether its
    /// terminal reply actually reached the disk.
    ///
    /// CYCLE 20, PRIORITY 1, REQUIREMENTS 2, 3 AND 5. Both callers have just
    /// admitted a transaction. `answer` already returns all three outcomes;
    /// cycle 19 built that type, acted on it in `refuse`, and dropped it
    /// here -- on the two paths where the transaction has already moved.
    ///
    /// `Committed` is the ONLY outcome that may report `Submitted`.
    ///
    /// The other two mean the caller has not been told, so recovery goes
    /// pending (which fails signing closed), and the guards that test for
    /// `AdmittedUnreported` keep both the request file and the journal, so
    /// the operation stays reconstructible across a restart.
    ///
    /// NO TERMINAL RESULT IS INVENTED -- requirement 5. The reply that failed
    /// to publish is the only terminal statement there would be, and this
    /// node cannot write it. Writing `failed` here would be the worst
    /// available answer: it means "nothing was spent" about a transaction
    /// that is in the mempool.
    ///
    /// `NotCommitted` AND `Indeterminate` GET THE SAME OUTCOME, deliberately.
    /// They differ in what is known about the reply, but not in what to do
    /// about it: both leave "has the caller been told?" unanswered, and the
    /// repair for both is to write the reply again from the journal, which is
    /// idempotent. What differs is what the operator is told, so the detail
    /// distinguishes them by name.
    fn settle_reported(&mut self, reported: Published, id: &str, txid: &str) -> Handled {
        if reported.is_committed_outcome() {
            return Handled::Submitted;
        }
        let why = match reported {
            Published::Indeterminate(e) => format!(
                "transaction {txid} IS admitted to the mempool, and writing the terminal \
                 reply neither committed nor provably failed ({e}), so whether the caller \
                 can read an answer is UNKNOWN. The journal and the request are both kept \
                 and the reply is written again on a later round."
            ),
            Published::NotCommitted(e) => format!(
                "transaction {txid} IS admitted to the mempool, and its terminal reply was \
                 MEASURED not to have been written ({e}), so the caller has not been told. \
                 The journal and the request are both kept and the reply is written again \
                 on a later round."
            ),
            // Returned above; matched rather than `_` so that a fourth
            // outcome added to `Published` fails to compile here instead of
            // quietly taking this branch.
            Published::Committed => unreachable!("Committed returns Submitted above"),
        };
        self.send_recovered = false;
        self.send_recovery_unresolved = Some(format!("request {id}: {why}"));
        Handled::AdmittedUnreported
    }

    /// [`crate::econ_wallet::Wallet::submit`] → `Mempool::admit`. Already held is
    /// success. The outer error is this node's own trouble; the inner one is the
    /// mempool's verdict.
    ///
    /// ============ CYCLE 21, PRIORITY 2 ============
    ///
    /// THIS RETURNED `Ok(())` FOR AN ORPHAN, and that is a second route to
    /// the same false success the `Gone` conflation produced. `Mempool::admit`
    /// has TWO success shapes: `Accepted`, which puts a transaction in the
    /// mempool as a candidate for a block, and `Orphan`, which buffers it
    /// precisely BECAUSE its inputs are not available. This function matched
    /// `Ok(_)` and reported both as admission, so a caller was told
    /// `Submitted` about a transaction that was not a candidate for any block
    /// and -- where its inputs had been spent by a conflict -- never could be.
    ///
    /// `sq731` reached this by the ordinary route rather than a contrived
    /// one: the losing transaction's inputs had been consumed by a confirmed
    /// winner, so they were absent from the utxo set, so the mempool buffered
    /// it as an orphan, so `Ok(_)` matched, so `Submitted` was published with
    /// `error: None`. The outright-rejection path the `Gone` fix addresses is
    /// the OTHER way in, reached when the conflict is still in the mempool or
    /// the orphan buffer is full. Both had to be closed.
    fn admit_signed(
        &mut self,
        tx: &Transaction,
    ) -> Result<Result<Admission, WalletError>, NodeError> {
        let mempool = Arc::clone(&self.mempool);
        let mut guard = mempool.lock().map_err(|_| NodeError::Unavailable)?;
        Ok(match self.wallet.submit(&mut guard, tx) {
            Ok(TxAdmissionResult::Accepted { .. })
            | Err(WalletError::MempoolRejected(MempoolError::Duplicate)) => {
                Ok(Admission::Candidate)
            }
            Ok(TxAdmissionResult::Orphan { missing, .. }) => Ok(Admission::Orphan(missing)),
            Err(e) => Err(e),
        })
    }

    fn on_chain(&self, tx: &Transaction) -> Result<OnChain, NodeError> {
        let txid = tx.txid();
        let (confirmed_at, inputs_spent) = {
            let chain = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
            let utxos = chain.utxo_set();
            let confirmed_at = (0..tx.outputs.len() as u32).find_map(|index| {
                utxos
                    .get(&OutPoint { txid, index })
                    .map(|u| u.height_created)
            });
            let inputs_spent = tx.inputs.iter().all(|i| {
                !utxos.contains(&OutPoint {
                    txid: i.prev_txid,
                    index: i.prev_index,
                })
            });
            (confirmed_at, inputs_spent)
        };
        if let Some(h) = confirmed_at {
            return Ok(OnChain::Confirmed(h));
        }
        let pending = self
            .mempool
            .lock()
            .map_err(|_| NodeError::Unavailable)?
            .contains(&txid);
        if !(inputs_spent && !pending) {
            return Ok(OnChain::Unconfirmed);
        }
        // THE FINAL BRANCH, AND IT IS TWO OUTCOMES, NOT ONE. CYCLE 21,
        // PRIORITY 2.
        //
        // Everything above is about the CURRENT utxo set, and from that alone
        // these two states are identical: a transaction confirmed long ago
        // whose outputs have been spent onward, and a transaction that never
        // confirmed because a conflict took its inputs. Both have spent
        // inputs, no live outputs, and no mempool entry. The question that
        // separates them is not askable of the utxo set at all -- it is
        // "was THIS txid ever in a block?" -- and it is answered below, or
        // it is answered "I cannot tell".
        Ok(self.was_ever_confirmed(&txid))
    }

    /// Was `txid` ever in a block on the active chain?
    ///
    /// CYCLE 21, PRIORITY 2 requirements 1-4. Answers with the three
    /// classifications the caller may act on, and NEVER guesses: absence from
    /// an index that has not reached the chain tip is not absence from the
    /// chain, which is the same mistake as a failed existence check reading as
    /// "not there" (Priority 3) in a different costume.
    fn was_ever_confirmed(&self, txid: &[u8; 32]) -> OnChain {
        let Some(explorer) = self.explorer.as_ref() else {
            return OnChain::Ambiguous(
                "this node keeps no transaction index (services.explorer_enabled is \
                 false), so whether this transaction was ever in a block cannot be \
                 established here. Its inputs ARE spent and it is NOT pending, so it \
                 either confirmed and was spent onward or was replaced by a conflict, \
                 and those differ by whether the payment happened"
                    .to_string(),
            );
        };
        // ===== CYCLE 22, PRIORITY 2 =====
        //
        // WHAT THE SUPPLIED CYCLE 21 FINDING SAYS, verbatim: "Codex confirmed
        // that transaction-index state can be stale or belong to a different
        // chain branch."
        //
        // WHAT STOOD HERE, AND WHY IT WAS NOT ENOUGH. The index hit returned
        // `ConfirmedSpent(record.height)` on the strength of the entry
        // EXISTING, and the absence path decided coverage by comparing two
        // HEIGHTS. A height is not an identity. `TxRecord` carries
        // `block_hash` for exactly this purpose and neither branch read it,
        // so both branches answered a question about THE ACTIVE CHAIN using
        // evidence that does not mention which chain it is about.
        //
        // Two concrete states that defeated the height comparison:
        //
        //   * AN INDEX ENTRY FROM AN ABANDONED BRANCH. `update_to_chain`
        //     detects a branch switch and rebuilds, so this needs a rebuild
        //     that did not happen -- which `finish_from_journal` arranged on
        //     its own by discarding `index_once`'s error (corrected below).
        //     The entry then names a block at a height the active chain also
        //     reaches, with a different hash, and `ConfirmedSpent` was
        //     returned for a transaction that is not on this chain at all.
        //   * AN EQUAL-HEIGHT REORGANIZATION. `indexed >= chain_height` was
        //     true with the two tips at the same height on DIFFERENT
        //     branches, so absence from an index of the wrong branch was
        //     reported as `Replaced` -- a terminal, final classification.
        //
        // BOTH ARE NOW DECIDED BY IDENTITY. A positive hit must name a block
        // the active chain actually has AT THAT HEIGHT; coverage must be
        // demonstrated by the index tip BEING the active chain's block at
        // that height. Everything that fails those checks is `Ambiguous` with
        // the two hashes in the message, because an operator's first question
        // is which branch the index is on.
        let hit = explorer
            .transactions()
            .get(txid)
            .map(|record| (record.block_hash, record.height));
        let chain = match self.chain.lock() {
            Ok(chain) => chain,
            Err(_) => {
                return OnChain::Ambiguous(
                    "the chain could not be read, so neither this transaction index's \
                     entry for the transaction nor its absence from it can be checked \
                     against the active chain"
                        .to_string(),
                );
            }
        };
        let chain_height = chain.economic_tip().height;
        let active = chain.frozen_chain();
        if let Some((block_hash, height)) = hit {
            if mutations::block_identity_removed() {
                // THE FROZEN LINE: an index row existing, taken as
                // confirmation on the active chain. `sq759` arms it.
                return OnChain::ConfirmedSpent(height);
            }
            return match active.hash_at(height) {
                // THE INDEX ENTRY NAMES A BLOCK THIS CHAIN HAS AT THAT
                // HEIGHT. Requirement 2 is met: the positive hit is verified
                // against the active chain AND against that block's identity,
                // not merely against the existence of a row.
                Some(h) if h == block_hash => OnChain::ConfirmedSpent(height),
                Some(h) => OnChain::Ambiguous(format!(
                    "the transaction index places this transaction in block {} at height \
                     {height}, and the active chain's block at that height is {}. The \
                     index entry therefore describes a branch this node is not on, and \
                     it is NOT evidence that this transaction confirmed on the active \
                     chain. Rebuilding the index will resolve it",
                    hex::encode(block_hash),
                    hex::encode(h)
                )),
                None => OnChain::Ambiguous(format!(
                    "the transaction index places this transaction in block {} at height \
                     {height}, which the active chain does not reach (its economic tip \
                     is at height {chain_height}), so the entry is not evidence of \
                     confirmation on this chain",
                    hex::encode(block_hash)
                )),
            };
        }
        // ABSENCE FROM THE INDEX, WHICH IS ONLY EVIDENCE IF THE INDEX COVERS
        // THE ACTIVE CHAIN. The index is built from genesis upward
        // (`rebuild_from_chain`) and advanced to `economic_tip().height`
        // (`sync_to_chain`), so its coverage is a contiguous prefix -- but a
        // prefix OF SOME CHAIN, and which one is the question the height
        // comparison could not ask. Requirement 3: coverage is DEMONSTRATED
        // before absence means anything.
        let indexed = explorer.tip_height();
        if indexed < chain_height {
            return OnChain::Ambiguous(format!(
                "the transaction index has reached height {indexed} and the active \
                 chain is at {chain_height}, so this transaction's absence from the \
                 index is not evidence that it is absent from the chain"
            ));
        }
        if mutations::block_identity_removed() {
            // THE FROZEN COVERAGE TEST: `indexed >= chain_height` and nothing
            // about which branch either number describes. `sq760` arms it.
            return OnChain::Replaced;
        }
        let indexed_tip = explorer.tip_hash();
        match active.hash_at(indexed) {
            Some(h) if h == indexed_tip => OnChain::Replaced,
            // REQUIREMENT 7, AND IT IS THE REASON THIS ARM EXISTS SEPARATELY
            // FROM THE ONE BELOW: the heights agree and the branches do not.
            // The height test alone said "covered" here and a terminal
            // `Replaced` followed from an index describing blocks this node
            // has abandoned.
            Some(h) => OnChain::Ambiguous(format!(
                "the transaction index has reached height {indexed}, which is at or \
                 beyond the active chain's economic tip at {chain_height}, but the \
                 index's own tip is block {} while the active chain's block at that \
                 height is {}. The index covers a DIFFERENT BRANCH of the same height, \
                 so this transaction's absence from it says nothing about the active \
                 chain. Rebuilding the index will resolve it",
                hex::encode(indexed_tip),
                hex::encode(h)
            )),
            None => OnChain::Ambiguous(format!(
                "the transaction index has reached height {indexed}, which the active \
                 chain does not reach (its economic tip is at height {chain_height}), so \
                 the index cannot be checked against the chain and its contents are not \
                 evidence either way"
            )),
        }
    }

    /// ANSWER A REPEAT OF AN OPERATION THIS NODE HAS ALREADY RETIRED.
    ///
    /// CYCLE 22, PRIORITY 1 requirements 6 and 9. Nothing is planned and
    /// nothing is signed on any path through here; the only decision is WHAT
    /// THE CALLER IS TOLD, and it is decided by the one thing the tombstone
    /// records that matters for it: whether a transaction was ever signed
    /// under this id.
    ///
    /// WHY THE TWO STATUSES ARE THE ONES THEY ARE.
    ///
    ///   * A TOMBSTONE CARRYING A TXID gets [`SendStatus::Indeterminate`],
    ///     the status whose own documentation reads "simultaneously 'here is
    ///     what may have happened' and 'this did not complete'". A
    ///     transaction was signed under this id and this node no longer holds
    ///     its journal or its answer, so what became of it is not recorded
    ///     here -- which is that status exactly. `Failed` is REFUSED on this
    ///     path however convenient it would be, because `Failed` means
    ///     "nothing was spent" in this module and a caller who reads it
    ///     resends. That is the single worst direction available: the money
    ///     may already have moved.
    ///
    ///   * A TOMBSTONE CARRYING NO TXID gets [`SendStatus::Failed`], and here
    ///     that statement is TRUE and established rather than assumed: the
    ///     tombstone was written from an [`OperationRecord`] whose `txid` was
    ///     `None`, and that field is set once the journal is durable, so its
    ///     absence is a durable record that nothing was ever signed.
    ///
    /// REQUIREMENT 6'S FOUR STATES, AND WHERE EACH ONE IS SAID. "Expired" is
    /// the existing `SendErrorClass::Expired` refusal, written while the
    /// record still exists. "Unresolved" is `leave_unresolved`, which writes
    /// no answer at all. The two states reached HERE are
    /// "previously-completed" (`Indeterminate`, with the txid) and
    /// "retired-without-executing" (`Failed`), and they carry the same new
    /// class with different statuses and different detail, so a caller can
    /// tell all four apart without parsing prose.
    ///
    /// THE TERMS ARE COMPARED AND REPORTED, NOT ACTED ON. A repeat with
    /// CHANGED terms is refused by this same path -- the id is spent either
    /// way -- and saying which of the two it was is the difference between
    /// "your retry arrived too late" and "you reused an id for a different
    /// payment", which are different mistakes with different fixes.
    fn answer_retired(
        &mut self,
        queue: &Queue,
        id: &str,
        request: &SendRequestFile,
        terms: &str,
        tomb: &OperationTombstone,
        now: u64,
    ) -> Result<Handled, NodeError> {
        let same_terms = if tomb.terms == TERMS_NOT_RECORDED {
            // CYCLE 23: the retirement had no binding to read the terms from,
            // so this node cannot say whether this request is the same
            // payment or a different one wearing the same name. It says that
            // instead of guessing, and it refuses either way -- which is the
            // only direction that cannot authorize a second payment.
            "WHICH PAYMENT this operation was accepted for is NOT RECORDED: it \
             retired without an operation record, which is how every answer in a \
             data directory written before Cycle 21 retires. So this node cannot \
             tell whether this request is a late retry of it or a different \
             payment under the same name, and it will not sign either one. Use a \
             new operation ID."
        } else if tomb.terms == terms {
            "The destination, amount and fee in this request are the SAME ones that \
             operation was accepted with, so this looks like a late retry."
        } else {
            "The destination, amount or fee in this request DIFFERS from the ones that \
             operation was accepted with, so this is a different payment under a name \
             that is already spent. Use a new operation ID."
        };
        // ===== CYCLE 23, PRIORITY 1 requirements 4 AND 5 =====
        //
        // THREE STATES, NOT TWO. What stood here matched on `tomb.txid`
        // alone: a txid meant `Indeterminate`, and its absence meant
        // `SendStatus::Failed` together with the sentence "NO TRANSACTION WAS
        // EVER SIGNED UNDER IT, so nothing was spent".
        //
        // `sq780` MEASURED WHAT THAT COSTS. The binding write at the end of
        // `journal_and_submit` is a 300-byte bookkeeping update whose failure
        // the frozen source discards. Fail it, and the operation record
        // carries no txid while the transaction it signed is admitted,
        // answered `Submitted`, and SEVEN BLOCKS DEEP. Retirement then copied
        // that empty field into the tombstone, and this match turned it into
        // a terminal claim that nothing was spent -- in the same sentence as
        // the outcome string 'answered:Submitted'. One reply contradicting
        // itself, and the half a caller acts on is the one that invites a
        // resend of a payment that has already settled.
        //
        // THE FIX IS TO STOP ASKING ONE FIELD TWO QUESTIONS.
        // [`SigningEvidence`] carries what this node ESTABLISHED, and only
        // `NeverSigned` licenses the terminal answer. `Unknown` -- which is
        // what every Cycle 22 tombstone and every unrepairable binding reads
        // as -- gets `Indeterminate`, because that status exists to say "this
        // did not complete and here is what may have happened".
        let (status, detail) = match (&tomb.txid, tomb.signing) {
            (Some(txid), _) => (
                SendStatus::Indeterminate,
                format!(
                    "this node accepted operation {id} at {} and signed transaction \
                     {txid} under it; the operation's records were retired at {} with \
                     outcome '{}'. NO SECOND TRANSACTION WAS PLANNED OR SIGNED: the \
                     first may have settled, in which case a replan would select \
                     different inputs, conflict with nothing, and pay twice. Query \
                     transaction {txid} to establish the outcome. {same_terms}",
                    tomb.accepted_unix, tomb.retired_unix, tomb.outcome
                ),
            ),
            // THE ONLY BRANCH THAT MAY SAY "NOTHING WAS SPENT", and it says
            // it because the retirement that wrote this tombstone MEASURED
            // it: no txid in the binding, and no journal, no request and no
            // answer under this id, each by an established lookup, after the
            // whole lifetime had elapsed.
            (None, evidence) if evidence.proves_non_execution() => (
                SendStatus::Failed,
                format!(
                    "this node accepted operation {id} at {} and retired its records at \
                     {} with outcome '{}'. NO TRANSACTION WAS EVER SIGNED UNDER IT, so \
                     nothing was spent -- and nothing is signed now either, because the \
                     ID is inside its protected period and is no longer admissible as a \
                     new payment. {same_terms}",
                    tomb.accepted_unix, tomb.retired_unix, tomb.outcome
                ),
            ),
            // NO TXID AND NO PROOF. The honest answer, and the whole of
            // requirement 5.
            (None, _) => (
                SendStatus::Indeterminate,
                format!(
                    "this node accepted operation {id} at {} and retired its records at \
                     {} with outcome '{}'. WHETHER A TRANSACTION WAS SIGNED UNDER IT IS \
                     NOT ESTABLISHED HERE: this node holds no transaction id for the \
                     operation and has not measured that none was signed, so it will \
                     NOT say nothing was spent. NO SECOND TRANSACTION WAS PLANNED OR \
                     SIGNED. Reconcile against the chain and this node's wallet history \
                     before resending; a resend under a NEW operation id would pay \
                     again if the first payment did happen. {same_terms}",
                    tomb.accepted_unix, tomb.retired_unix, tomb.outcome
                ),
            ),
        };
        let published = self.answer(
            queue,
            SendResultFile {
                version: SEND_VERSION,
                id: id.to_string(),
                status,
                txid: tomb.txid.clone(),
                to: Some(request.to.clone()),
                amount_stardust: Some(request.amount_stardust),
                fee_stardust: request.fee_stardust,
                change_stardust: None,
                error: Some(SendFailure {
                    class: SendErrorClass::OperationRetired.name().to_string(),
                    detail,
                }),
                height: self.wallet.tip_height(),
                processed_unix: now,
            },
        );
        // THE INSTRUCTION GOES ONLY ONCE THE ANSWER IS ON DISK, which is
        // cycle 19's rule and the shape the `txid: Some(..)` branch of
        // `OperationState::Present` already uses. A failed write leaves the
        // request in place for a later round rather than leaving the caller
        // with no answer and nothing to retry on.
        Ok(if published.is_committed_outcome() {
            let _ = queue.remove(&leaf_for(id, "request"));
            Handled::Dropped
        } else {
            Handled::Unresolved
        })
    }

    fn refuse(
        &self,
        queue: &Queue,
        id: &str,
        request: Option<&SendRequestFile>,
        (class, detail): Refusal,
        now: u64,
    ) -> Result<Handled, NodeError> {
        let answered = self.answer(
            queue,
            SendResultFile {
                version: SEND_VERSION,
                id: id.to_string(),
                status: SendStatus::Failed,
                txid: None,
                to: request.map(|r| r.to.clone()),
                amount_stardust: request.map(|r| r.amount_stardust),
                fee_stardust: None,
                change_stardust: None,
                error: Some(SendFailure {
                    class: class.name().to_string(),
                    detail,
                }),
                height: self.wallet.tip_height(),
                processed_unix: now,
            },
        );
        // A REFUSAL NOBODY CAN READ IS NOT A REFUSAL YET. CYCLE 19.
        //
        // Nothing was signed on any path that reaches here, so this does not
        // gate signing and does not touch recovery -- it only says "this
        // request has not reached a recorded conclusion", which keeps its
        // request file in place for another attempt.
        Ok(if answered.is_committed_outcome() {
            Handled::Failed
        } else {
            Handled::Unresolved
        })
    }

    /// Refuse the request WITHOUT claiming that nothing was spent.
    ///
    /// CYCLE 21, PRIORITY 2, and it corrects a contradiction inside cycle
    /// 20's own expiry refusal rather than a defect the review named.
    ///
    /// `refuse` writes `SendStatus::Failed`, and this module documents what
    /// that status MEANS: nothing was spent. Cycle 20's expiry detail said
    /// the opposite in words -- "it cannot tell a first attempt from a repeat
    /// of one whose answer has since been aged out; it therefore does not
    /// claim that nothing was ever sent under this id" -- and then published
    /// it with the status that does claim exactly that. The sentence was
    /// right and the status was wrong.
    ///
    /// `sq720` phase D is the case where the difference is money: an
    /// operation executed and SETTLED, its answer was later retired by the
    /// retention rule, and a repeat of the id arrives. A terminal `Failed`
    /// there tells the caller their payment did not happen when it did.
    ///
    /// So this exists for refusals where the node cannot establish that
    /// nothing was signed. The answer is non-terminal; the instruction is
    /// removed once the answer is on disk, because a stale instruction that
    /// stayed would be re-refused on every round for ever.
    fn refuse_not_claiming_nothing_was_sent(
        &self,
        queue: &Queue,
        id: &str,
        request: Option<&SendRequestFile>,
        (class, detail): Refusal,
        now: u64,
    ) -> Result<Handled, NodeError> {
        let answered = self.answer(
            queue,
            SendResultFile {
                version: SEND_VERSION,
                id: id.to_string(),
                status: SendStatus::Indeterminate,
                txid: None,
                to: request.map(|r| r.to.clone()),
                amount_stardust: request.map(|r| r.amount_stardust),
                fee_stardust: None,
                change_stardust: None,
                error: Some(SendFailure {
                    class: class.name().to_string(),
                    detail,
                }),
                height: self.wallet.tip_height(),
                processed_unix: now,
            },
        );
        // `refuse`'s own rule: an answer nobody can read is not an answer
        // yet, so the instruction is kept and this round ends.
        Ok(if answered.is_committed_outcome() {
            Handled::Dropped
        } else {
            Handled::Unresolved
        })
    }

    /// Write the answer, AND REPORT WHETHER IT WAS WRITTEN.
    ///
    /// CYCLE 19. The old body was `let _ = queue.write_replacing(..)` under a
    /// comment reading "A failure to write it is survivable: the request (or
    /// its journal) is still there, and is answered on a later round." The
    /// first half was true and the second was not: `handle_request` removed
    /// the request file unconditionally, so a failed answer-write left the
    /// caller with no answer, no request, and nothing to answer on a later
    /// round. The sentence is now true because the outcome reaches a caller
    /// that acts on it.
    ///
    /// A serialization failure is reported the same way as a write failure.
    /// Neither puts an answer on disk, which is the only thing a caller needs
    /// to know here.
    fn answer(&self, queue: &Queue, result: SendResultFile) -> Published {
        match serde_json::to_vec_pretty(&result) {
            Ok(bytes) => queue.write_replacing_reporting(&leaf_for(&result.id, "result"), &bytes),
            Err(e) => Published::NotCommitted(io::Error::other(format!(
                "the answer for request {} could not be serialized: {e}",
                result.id
            ))),
        }
    }

    /// Drop journals that are settled or were never admitted, the oldest results
    /// beyond [`MAX_RESULTS_KEPT`] WHOSE OPERATION CAN NO LONGER BE REPLAYED,
    /// and temporary files left by a crash.
    ///
    /// `now` is the round's clock, and it is a parameter rather than a fresh
    /// reading because the retention rule below has to be decided against the
    /// same instant the round's expiry check used.
    fn prune_send_dir(&self, queue: &Queue, now: u64, round: &mut SendRound) {
        let tip = self.wallet.tip_height();
        // A SCAN THAT FAILED PRUNES NOTHING. This pass DELETES journals, and a
        // journal is the record that stops a transaction being built twice.
        // Until cycle 18 a listing error arrived here as an empty vector,
        // which read as "there is nothing to prune" -- harmless by luck rather
        // than by design, and the same confusion that let recovery be skipped.
        // The safe direction is the one that does nothing.
        let Ok(signed) = queue.ids_of_kind("signed") else {
            return;
        };
        for id in signed {
            // VERIFIED, AND A REFUSAL MEANS "DO NOT PRUNE". These two reads
            // decide whether a JOURNAL is deleted, and a journal is the record
            // that stops a transaction being built twice. Read by path until
            // cycle 16; a refusal now simply leaves `failed` and `settled`
            // false, which keeps the journal. The safe direction is the one
            // that does nothing.
            // ===== CYCLE 22, PRIORITY 3: ONE VALIDATED RESULT READ =====
            //
            // WHAT THE SUPPLIED CYCLE 21 FINDING SAYS, verbatim: "Codex
            // identified that result deletion is not established before
            // `{id}.op` retirement and that some recovery paths bypass
            // validated result identity."
            //
            // THIS LOOP HAD BOTH READS. The `failed` decision below was an
            // UNVALIDATED read -- `queue.read` then `serde_json::from_slice`,
            // with no check that the answer it parsed names this id -- while
            // the `answered_terminally` decision thirty lines down went
            // through `existing_result`, which does check. One deletion
            // decision, two readers, and the lax one was the one that could
            // delete a journal ON ITS OWN (`failed || ..`).
            //
            // `sq754` MEASURED IT on the frozen source: a journal for a real
            // admitted payment, one block deep, DELETED because the answer
            // file at that name recorded a failure for a DIFFERENT operation.
            // The journal is the only copy of the signed bytes.
            //
            // THERE IS NOW ONE READ AND IT IS THE VALIDATED ONE. Both
            // decisions are taken from `answer` below, so they cannot
            // disagree about what is on disk and neither can be reached by a
            // file that names another operation.
            let answer = existing_result(queue, &id);
            // AND THE `Failed` SHORTCUT IS CHECKED AGAINST THE OPERATION
            // RECORD, not only against the answer. Requirement 4: "do not
            // allow a `Failed` result shortcut to bypass identity and
            // operation-state validation."
            //
            // `Failed` means "nothing was spent", and a journal plus a
            // `Failed` answer IS a legitimate state -- cycle 19 designed for
            // it: a transaction signed, never admitted, the caller told
            // nothing was spent, and this pass collecting the journal on the
            // strength of that answer. What must not pass is a `Failed`
            // answer that CONTRADICTS the durable record: an operation record
            // naming a transaction that is not the one in this journal, or a
            // record this node cannot read at all. Either way the journal
            // stays, because the safe direction is the one that deletes
            // nothing.
            let journal_txid = queue
                .read(&leaf_for(&id, "signed"), MAX_JOURNAL_BYTES)
                .ok()
                .and_then(|b| serde_json::from_slice::<SignedJournal>(&b).ok())
                .map(|j| j.txid);
            // ONE READER FOR THE OPERATION RECORD, as Cycle 22 made one
            // reader for the answer and for the same reason: three decisions
            // below depend on this record, and three separate reads of it
            // could disagree about what is on disk.
            let op_state = read_operation(queue, &id);
            let failed_agrees_with_the_record = match &op_state {
                // No record: nothing to contradict. The operation's binding
                // has retired or never existed, and the answer is the only
                // statement there is.
                OperationState::None => true,
                OperationState::Present(r) => match (r.txid.as_deref(), journal_txid.as_deref()) {
                    // A record carrying no txid is the ordinary shape here:
                    // `txid` is set once the journal is durable, so a crash
                    // between those two writes leaves exactly this.
                    (None, _) => true,
                    (Some(a), Some(b)) => a == b,
                    // The record says a transaction was signed and this
                    // journal does not parse as one, so the two cannot be
                    // matched up. Keep both.
                    (Some(_), None) => false,
                },
                OperationState::Unreadable(_) | OperationState::Unestablished(_) => false,
            };
            let failed = if mutations::validated_result_read_removed() {
                // THE FROZEN READ, restored verbatim: no id validation, no
                // operation-state check. `sq758` arms it.
                queue
                    .read(&leaf_for(&id, "result"), MAX_RESULT_BYTES)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<SendResultFile>(&b).ok())
                    .is_some_and(|r| r.status == SendStatus::Failed)
            } else {
                matches!(answer, ExistingResult::Terminal(SendStatus::Failed, _))
                    && failed_agrees_with_the_record
            };
            let settled = queue
                .read(&leaf_for(&id, "signed"), MAX_JOURNAL_BYTES)
                .ok()
                .and_then(|b| serde_json::from_slice::<SignedJournal>(&b).ok())
                .and_then(|j| Transaction::deserialize(&hex::decode(j.tx_hex).ok()?).ok())
                .and_then(|tx| self.on_chain(&tx).ok())
                // THE RULE MOVED ONTO THE TYPE. CYCLE 21, PRIORITY 2
                // requirement 7. What stood here mapped `OnChain::Gone =>
                // true`, so a transaction that was never in a block counted
                // as settled and its journal -- the only copy of the exact
                // signed bytes -- became prunable as soon as any terminal
                // answer existed. Where that answer was the false `Submitted`
                // this same conflation produced, the node recorded a payment
                // that had not happened and then deleted the one record that
                // would have contradicted it.
                .is_some_and(|state| state.settles_the_journal(tip));
            // A JOURNAL IS THE ONLY THING A MISSING REPLY CAN BE REBUILT
            // FROM. CYCLE 20, PRIORITY 1, REQUIREMENT 4.
            //
            // This asked whether the TRANSACTION was finished -- refused, or
            // settled deep enough, or gone -- and never whether anybody had
            // been TOLD. Those are different questions, and on the path where
            // they diverge the consequence was total: a transaction that
            // settled while its terminal reply failed to publish had its
            // journal deleted here, and the request file had already been
            // removed by the `Submitted` that reply failure did not prevent.
            // Nothing durable remained to rebuild the answer from, or even to
            // show that a payment had been asked for.
            //
            // THE JOURNAL NOW GOES ONLY WHEN A TERMINAL ANSWER EXISTS FOR IT.
            // `failed` is terminal by construction -- it is read from a
            // terminal result -- so only the `settled` arm changes, and it
            // changes because settlement is a fact about the chain that says
            // nothing whatsoever about the caller.
            //
            // THIS CONVERGES rather than retaining journals for ever: a
            // missing or non-terminal answer leaves recovery pending, and
            // `finish_from_journal` writes the terminal answer on a later
            // round, after which this prune drops the journal on the next
            // pass. It blocks only while something is genuinely unresolved,
            // which is the state it exists to preserve.
            // READ ONCE, ABOVE, AND VALIDATED. CYCLE 22, PRIORITY 3: this was
            // a SECOND call to `existing_result` beside an unvalidated read of
            // the same file, and the two could disagree. There is one reader
            // now and both decisions come from it.
            // CYCLE 27, PRIORITY 2 requirement 6: "do not prune the last
            // journal or binding when reply coherence cannot be established."
            // The journal is the only copy of the signed bytes and of the
            // txid. An answer that contradicts itself does not license
            // deleting it, so it does not count as a terminal answer here.
            let answered_terminally = match &answer {
                ExistingResult::Terminal(st, tx) => {
                    status_txid_coherence(*st, tx.as_deref()).is_none()
                }
                _ => false,
            };
            // ===== CYCLE 23, PRIORITY 1 requirements 2, 3 AND 6 =====
            //
            // TWO NEW CONDITIONS, AND BOTH OF THEM GUARD THE SAME DELETION:
            // the journal is the only copy of the exact signed bytes and of
            // the transaction id, and it was being deleted on the strength of
            // an answer nothing had been cross-checked against.
            //
            //   * THE RECORDS MUST AGREE. The disposition's words: "the
            //     settled-journal branch ... accepts a terminal result
            //     without checking that the result, journal, and operation
            //     binding agree on the transaction." Disagreement is a state
            //     this node cannot explain, and the safe direction is the one
            //     that deletes nothing.
            //   * THE IDENTITY MUST SURVIVE THE DELETION. If the binding
            //     carries no txid, it is REPAIRED from the journal first and
            //     that repair must COMMIT. A journal collected while its
            //     operation record names no transaction is how `sq780`'s
            //     tombstone came to claim nothing had ever been signed.
            //
            // THIS CONVERGES rather than retaining journals for ever: a
            // repair that fails or a record that cannot be read leaves the
            // journal in place, and the pass runs again every round.
            // ===== CYCLE 24, PRIORITY 3 =====
            //
            // ONE DECISION, AND IT NOW READS THE TOMBSTONE AS WELL. Cycle
            // 23's version of this check compared the answer, the journal and
            // the binding; its own requirement named FOUR records and the
            // fourth was never read.
            //
            // `permits_collection` keeps this site's meaning EXACTLY as Cycle
            // 23 left it -- a retired operation's journal is still
            // collectable, which is the whole point of retiring -- while the
            // tombstone's txid now takes part in the comparison. The SAME
            // decision, asked a different question, is what `finish_from_journal`
            // consults before re-admitting.
            let agreement = record_agreement(
                &answer,
                journal_txid.as_deref(),
                &op_state,
                &read_tombstone(queue, &id),
            );
            if (failed || (settled && answered_terminally))
                && agreement.permits_collection()
                && binding_preserves_the_transaction(queue, &id, journal_txid.as_deref(), &op_state)
            {
                let _ = queue.remove(&leaf_for(&id, "signed"));
                // INTERRUPTION BOUNDARY: a journal has just been collected and
                // the terminal answer it was collected on the strength of is
                // still there. CYCLE 21, PRIORITY 4 -- `sq748`.
                crash_point("prune-journal-removed");
            }
        }
        let Ok(results) = queue.ids_of_kind("result") else {
            return;
        };
        // ===== THE IDEMPOTENCY LIFETIME IS ENFORCED HERE =====
        //
        // CYCLE 20, PRIORITY 2. An operation ID is honoured for exactly as
        // long as this node holds one of four things for it: a queued
        // `.request`, a `.signed` journal, a `.result`, or -- nothing, after
        // which the ID is forgotten. Cycle 19 ended that protection on a
        // COUNT: results beyond `MAX_RESULTS_KEPT` were deleted, oldest
        // first, and the operation ID had no say in it.
        //
        // WHAT THAT COST, MEASURED BY `SQ720` BEFORE THIS CHANGE. A burst of
        // 256 newer answers deletes the answer for an operation that is still
        // inside its replay window. `queue_request`'s duplicate guard asks
        // whether any of the three files is held, so with the answer gone the
        // same instruction queues again; `handle_request` finds no result and
        // no journal, so it PLANS AND SIGNS AFRESH. If the first transaction
        // has settled, its inputs are spent, the replan necessarily chooses
        // different ones, the two transactions cannot conflict, and consensus
        // admits and settles BOTH. One instruction, two payments. The
        // recorded run shows `inputs disjoint = true`.
        //
        // ===== THE CYCLE 20 ARGUMENT THAT STOOD HERE IS RETRACTED =====
        //
        // It read: "`plan` already refuses any request that reaches it more
        // than `REQUEST_TTL_SECS` after the request was CREATED. So an
        // operation ID can be ACTED ON only inside that window, and an answer
        // retained for at least as long as the window cannot be absent while
        // a replay could still be executed. ... There is no third case, so
        // this is exactly-once for the whole of the only interval in which
        // twice was ever possible."
        //
        // IT IS WRONG, AND THE SUPPLIED CYCLE 20 REVIEW IS WHY: the two
        // windows were measured on two clocks with two different owners.
        // `created_unix` is a field in a file the CALLER writes;
        // `processed_unix` is written by this node. A repeat carrying a fresh
        // `created_unix` was eligible again whatever retention had done, so
        // retention did not dominate eligibility and the argument did not
        // close. There WAS a third case and `sq730` measured it: a second
        // transaction signed behind one operation ID whose first had already
        // settled -- so the two could not conflict and consensus settled
        // both.
        //
        // WHAT CLOSES IT NOW is that eligibility is no longer measured on a
        // caller's clock at all. `{id}.op` carries an `accepted_unix` THIS
        // NODE wrote, expiry is measured from it, and the record is collected
        // with the answer below and never before it. Both windows are now the
        // node's, derived from one constant, so the dominance the comment
        // above asserted is finally true. The exact guarantee and its limits
        // -- including that this is NOT permanent exactly-once execution --
        // are in `CYCLE-21-OPERATION-IDENTITY.md`.
        //
        // THE SAME CONSTANT AND THE SAME CLOCK as the check it has to
        // dominate, derived here rather than restated, so the two cannot be
        // changed apart and cannot disagree. `processed_unix` is when this
        // node ANSWERED, which is at or after the request was created, so
        // this window is at or wider than the expiry window for the same
        // operation -- conservative in the safe direction.
        //
        // STORAGE STAYS BOUNDED, which is what `MAX_RESULTS_KEPT` was for:
        // the protected set is the operations answered in the last
        // `REQUEST_TTL_SECS`, and a round answers at most
        // `REQUESTS_PER_ROUND` from a queue holding at most `MAX_QUEUED`. The
        // cap still applies to everything outside the window, so it is a
        // floor on what is kept and no longer a ceiling on what is safe.
        if results.len() > MAX_RESULTS_KEPT {
            for id in &results[..results.len() - MAX_RESULTS_KEPT] {
                // A journal in hand is the stronger record and already
                // prevents a replan; leave the pair alone.
                //
                // AND A LOOKUP THAT CANNOT BE MADE LEAVES IT ALONE TOO. CYCLE
                // 21, PRIORITY 3, "ensure pruning cannot remove the last
                // durable recovery record". This was `queue.holds(..)`, whose
                // `false` covers "there is no journal" and "I could not
                // tell"; on the second of those it fell through and DELETED
                // the answer, which on an operation whose journal is in fact
                // present is the one record a caller could still have been
                // given. This pass runs every round, so keeping the file
                // costs a retry and losing it is not recoverable.
                if queue
                    .holds_established(&leaf_for(id, "signed"))
                    .unwrap_or(true)
                {
                    continue;
                }
                if self.within_replay_window(queue, id, now) {
                    continue;
                }
                // ===== CYCLE 22, PRIORITIES 1 AND 3 =====
                //
                // THE RECORD THAT IS ABOUT TO BE RETIRED, AND WHAT THE CALLER
                // WAS LAST TOLD, both read BEFORE anything is deleted --
                // because after the deletion neither can be read at all, and
                // the tombstone has to carry both.
                //
                // A RECORD THIS NODE CANNOT READ STOPS THE RETIREMENT. There
                // is no tombstone to be written from an unreadable record, so
                // retiring on one would end the protection with nothing to
                // replace it. Requirement 7 of Priority 3: "fail closed when
                // result, journal or operation record state cannot be
                // trusted."
                let retiring = match read_operation(queue, id) {
                    OperationState::Present(record) => Some(record),
                    OperationState::None => None,
                    OperationState::Unreadable(_) | OperationState::Unestablished(_) => continue,
                };
                // THE ANSWER ITSELF IS KEPT, not just a string made from it.
                // CYCLE 23, PRIORITY 1: the binding-less retirement below
                // needs the txid and the status, and both are gone the moment
                // the file is deleted a few lines down.
                let answer_for_tombstone = existing_result(queue, id);
                let answered_at = queue
                    .read(&leaf_for(id, "result"), MAX_RESULT_BYTES)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<SendResultFile>(&b).ok())
                    .map(|r| r.processed_unix);
                let recorded_outcome = match &answer_for_tombstone {
                    ExistingResult::Terminal(status, _) => {
                        format!("{RETIRED_ANSWERED}:{status:?}")
                    }
                    ExistingResult::Indeterminate(_) => {
                        format!("{RETIRED_ANSWERED}:Indeterminate")
                    }
                    ExistingResult::None => RETIRED_NEVER_EXECUTED.to_string(),
                    // AN OUTCOME THIS NODE COULD NOT READ IS RECORDED AS
                    // UNREAD, NOT AS NOTHING. A repeat of this id is then
                    // treated as a possible payment, which is the only
                    // direction that cannot invite a second one.
                    ExistingResult::Unreadable | ExistingResult::Unestablished(_) => {
                        RETIRED_OUTCOME_UNREAD.to_string()
                    }
                };
                // ===== CYCLE 24, PRIORITY 1: THE ORDER OF THE DURABLE
                // TRANSITIONS =====
                //
                // THE SUPPLIED FINDING: *"`send.rs::prune_send_dir` can
                // delete the legacy result before committing its replacement
                // tombstone."* It is a statement about ORDER and not about a
                // missing branch: Cycle 23 added the binding-less retirement
                // below and it works. What it could not fix is that by the
                // time it ran, the answer it builds its tombstone FROM had
                // already been deleted -- so its own failure branch had to
                // concede that "the answer is already gone, so there is
                // nothing to put back".
                //
                // WHAT STOOD HERE, in this order:
                //
                // ```text
                //   remove {id}.result          <-- the last reliable record
                //   crash_point(..)
                //   tombstone_operation(..)     <-- may be REFUSED
                // ```
                //
                // Three ways that loses a settled payment, all measured:
                // `sq800` (publication refused), `sq801` (publication
                // INDETERMINATE), `sq802` (the process killed at the
                // boundary). In each the directory ends with no answer, no
                // binding, no journal and no tombstone, and the next request
                // carrying that id is a second payment.
                //
                // THE ORDER NOW, and requirement 1 is the first two lines of
                // it -- "construct, commit and verify the replacement
                // tombstone before removing the last reliable legacy result":
                //
                // ```text
                //   tombstone_operation(..)     <-- committed
                //   read_tombstone(..)          <-- and VERIFIED, by reading
                //   remove {id}.result
                //   crash_point(..)
                //   remove {id}.op (if any)
                // ```
                //
                // THE INVARIANT THIS BUYS. At every instant, at least one of
                // `{id}.result`, `{id}.op` and `{id}.tomb` exists. The old
                // comment below claimed that for the `op`/`tomb` pair and
                // was right about it; the ANSWER was never in the claim, and
                // on a legacy directory the answer is the only member the
                // pair has.
                //
                // ONE SUBJECT, BUILT ONCE, FOR BOTH PATHS. The binding path
                // and the binding-less path differ only in where the record
                // comes from, so they now share the commit, the
                // verification and the failure handling. The two
                // `tombstone_operation` call sites that used to live in the
                // two arms are one call site.
                let subject = match &retiring {
                    Some(record) => {
                        // THE EVIDENCE TRAVELS WITH THE RECORD. CYCLE 23,
                        // PRIORITY 2 requirement 8: "require the verified
                        // terminal state to survive the retirement
                        // transition." A txid in the binding IS a signature;
                        // otherwise the record's own measured evidence
                        // carries over unchanged, and for a Cycle 22 record
                        // that is `Unknown`.
                        let signing = if record.txid.is_some() {
                            SigningEvidence::Signed
                        } else {
                            record.signing
                        };
                        OperationRecord {
                            signing,
                            ..record.clone()
                        }
                    }
                    // ===== CYCLE 23, PRIORITY 1: A RETIREMENT WITH NO
                    // BINDING STILL LEAVES A TOMBSTONE =====
                    //
                    // `sq790` measured what stood here, which was nothing:
                    // `if let Some(record) = retiring` and no `else`, so an
                    // answer that retired without a binding beside it left
                    // the node holding NO record of the operation. The next
                    // request carrying that id was a second payment for an
                    // operation that had settled. THAT BRANCH IS KEPT AS IT
                    // WAS -- Cycle 24 moves it, it does not replace it, and
                    // nothing here is a second retirement mechanism.
                    //
                    // WHO IS IN THIS STATE: every answer in a data directory
                    // written before Cycle 21, which had no `{id}.op` files
                    // at all. Also any operation whose binding was removed by
                    // hand or lost. It needs no fault to reach, and that is
                    // why the directive asked for the test.
                    //
                    // WHAT THE TOMBSTONE CAN AND CANNOT CARRY. The id and the
                    // outcome are known. The txid is whatever the terminal
                    // answer named. The TERMS are not recoverable from an
                    // answer at all -- see [`TERMS_NOT_RECORDED`] -- so the
                    // sentinel goes in and `answer_retired` says so in words
                    // rather than reporting a false mismatch. `accepted_unix`
                    // is taken from the answer's `processed_unix`, which is
                    // the only acceptance-adjacent time on disk; it is later
                    // than the true acceptance by at most one round, and
                    // nothing is decided on it now that retention has no time
                    // term.
                    //
                    // AND IT IS NOW READ FROM A FILE THAT IS STILL THERE,
                    // which is a second thing the reorder buys. Under the old
                    // order `answered_at` was read before the deletion and
                    // used after it; a retry that found the answer gone fell
                    // back to `now`, and `now` differs between rounds -- so
                    // the occupant validation in `tombstone_operation` would
                    // reject this node's OWN earlier tombstone on
                    // `accepted_unix` and the retirement could never
                    // converge. With the answer still on disk at this point,
                    // the value is stable across retries and requirement 5
                    // ("retries remain idempotent") holds by construction
                    // rather than by luck.
                    //
                    // ===== THE EVIDENCE IS DERIVED FROM POSITIVE FACTS
                    // ONLY. CYCLE 24, PRIORITY 2 requirements 4 AND 5 =====
                    //
                    // WHAT STOOD HERE, and the comment that defended it:
                    //
                    // ```text
                    //   Terminal(Failed, t) => (t, NeverSigned)
                    // ```
                    //
                    //   "A terminal `Failed` from this module means 'nothing
                    //    was spent' and is the one answer that establishes
                    //    non-execution."
                    //
                    // THE FIRST HALF IS TRUE AND THE SECOND DOES NOT FOLLOW,
                    // and the directive says so in terms: "Do not assume a
                    // `Failed` result proves no transaction was signed."
                    //
                    // `journal_and_submit` writes a terminal `Failed` on its
                    // `Published::NotCommitted` arm, which is reached AFTER
                    // `create_transaction` has returned a signed
                    // transaction. Its own comment is careful and correct --
                    // "Nothing was ADMITTED, so nothing was spent" -- and
                    // nothing was spent. But `NeverSigned` does not mean
                    // "nothing was spent". It means, in the type's own
                    // words, "MEASURED: no transaction was ever signed under
                    // this id", it is the single value `proves_non_execution`
                    // admits, and `answer_retired` routes its one categorical
                    // reply on it. So an unadmitted transaction became
                    // `Failed`, and `Failed` became `NeverSigned`: a guess
                    // promoted to a measurement in two hops. `sq811` watches
                    // the key being used and then reads the tombstone saying
                    // it never was.
                    //
                    // WHO IS AFFECTED: every pre-Cycle-21 answer, because
                    // those directories have no `{id}.op` at all, which is
                    // the legacy migration requirement 5 names.
                    //
                    // A TXID IS STILL A SIGNATURE and that half is kept
                    // unchanged -- it is positive evidence, which is exactly
                    // what requirement 4 asks for. EVERYTHING ELSE IS
                    // `Unknown`, including `Failed`, including an answer
                    // this node could not read. Nothing a reader can act on
                    // is lost by that: `answer_retired`'s `(None, _)` arm
                    // states the uncertainty in words and tells the operator
                    // to reconcile. What is lost is the ability to say
                    // "nothing was ever signed" about an operation where
                    // this node did not measure it, which is the point.
                    None => {
                        let (txid, signing) = match &answer_for_tombstone {
                            // POSITIVE EVIDENCE: the answer names a
                            // transaction, so one was signed.
                            ExistingResult::Terminal(_, Some(t)) => {
                                (Some(t.clone()), SigningEvidence::Signed)
                            }
                            // THE FROZEN INFERENCE, BEHIND ITS MUTATION
                            // CONTROL. Requirement 8: `sq811` arms this and
                            // must fail.
                            ExistingResult::Terminal(SendStatus::Failed, t)
                                if mutations::result_status_evidence_restored() =>
                            {
                                (t.clone(), SigningEvidence::NeverSigned)
                            }
                            _ => (None, SigningEvidence::Unknown),
                        };
                        OperationRecord {
                            version: SEND_VERSION,
                            id: id.to_string(),
                            terms: TERMS_NOT_RECORDED.to_string(),
                            accepted_unix: answered_at.unwrap_or(now),
                            txid,
                            signing,
                        }
                    }
                };
                let signing = subject.signing;
                // THE MUTATION CONTROL FOR THIS CORRECTION. CYCLE 24,
                // PRIORITY 1 requirement 8: "add mutation controls that
                // deliberately restore the unsafe ordering and must cause the
                // tests to fail." Armed, the commit moves back to where Cycle
                // 23 had it -- AFTER the deletion and after the boundary --
                // and `sq803`, which reproduces `sq800`'s scenario with the
                // order put back, must fail.
                let reversed = mutations::retirement_ordering_reversed();
                if !reversed {
                    // COMMITTED. A refused or indeterminate publication
                    // returns `Err`, and requirement 6 is this `continue`:
                    // the answer below is NOT deleted, so the legacy result
                    // is retained and the retirement is left unresolved for a
                    // later round.
                    let intended = match tombstone_operation(
                        queue,
                        &self.tomb_seq_high,
                        &subject,
                        recorded_outcome.clone(),
                        signing,
                        now,
                    ) {
                        Ok(t) => t,
                        Err(_) => {
                            round.retirements_unresolved += 1;
                            continue;
                        }
                    };
                    // AND VERIFIED, BY READING IT BACK AND COMPARING IT.
                    // Requirement 1 says "committed AND VERIFIED", and those
                    // are two facts.
                    //
                    // CYCLE 25, PRIORITY 3. What stood here was
                    // `matches!(read_tombstone(queue, id),
                    // TombstoneState::Present(_))` -- which asks whether
                    // SOMETHING readable is at the name, not whether it is
                    // the record this retirement published. The independent
                    // review named it: "readback checks only for
                    // `TombstoneState::Present`". The next statements delete
                    // the answer and the binding on the strength of this
                    // check, so a substituted tombstone passed it and took
                    // with it the two records that would have revealed the
                    // substitution.
                    if let Err(_why) = tombstone_readback_establishes(queue, id, intended.as_ref())
                    {
                        round.retirements_unresolved += 1;
                        continue;
                    }
                }
                // THE DELETION IS ESTABLISHED, NOT ATTEMPTED. CYCLE 22,
                // PRIORITY 3 requirement 1.
                //
                // What stood here was `let _ = queue.remove(..)`, and the
                // very next thing this block did -- retire `{id}.op` -- was
                // the thing that depended on the outcome that `let _`
                // discarded. `sq753` measured it: an answer held open against
                // deletion, the removal refused, and the identity record
                // retired anyway. The operation was then unbound while its
                // answer was still on disk, which is the one combination the
                // whole design says cannot happen.
                //
                // A REFUSED DELETION NOW PRESERVES THE OPERATION IDENTITY --
                // requirement 2 -- by leaving BOTH files alone and trying
                // again on a later round. Under the new order it also leaves
                // the tombstone in place, and that is harmless: the next
                // round reaches `tombstone_operation` again, finds its own
                // occupant, validates the terms and the acceptance time, and
                // returns success without writing a second one.
                if mutations::established_deletion_removed() {
                    // THE FROZEN LINE, restored verbatim: the outcome of the
                    // one operation the next step depends on, discarded.
                    // `sq753` arms it.
                    let _ = queue.remove(&leaf_for(id, "result"));
                } else if !removed_and_established_gone(queue, &leaf_for(id, "result")) {
                    continue;
                }
                // INTERRUPTION BOUNDARY, AND THE SHARPEST ONE IN THE MODULE:
                // the answer has retired and its identity record has not.
                // Everything §3 of `CYCLE-21-OPERATION-IDENTITY.md` derives
                // from "the pair retires together" is being interrupted
                // half-way through, and what is left has to hold. CYCLE 21,
                // PRIORITY 4 -- `sq749`; CYCLE 24 -- `sq802`, which is the
                // same boundary on a directory that has no binding to
                // survive it.
                crash_point("prune-answer-removed");
                if reversed {
                    // THE CYCLE 23 ORDER, RESTORED VERBATIM AND ONLY HERE:
                    // the answer is already gone, and only now is the
                    // replacement attempted. `sq803` arms this.
                    if tombstone_operation(
                        queue,
                        &self.tomb_seq_high,
                        &subject,
                        recorded_outcome,
                        signing,
                        now,
                    )
                    .is_err()
                    {
                        continue;
                    }
                }
                // THE IDENTITY RECORD GOES WITH THE ANSWER AND NEVER BEFORE
                // IT. CYCLE 21, PRIORITY 1 requirement 4.
                //
                // If the record outlived the answer, nothing would be lost;
                // if it retired FIRST, a repeat would be accepted as a brand
                // new operation with a brand new acceptance time, which is
                // the hole cycle 21 closed. Removing them on the same pass
                // under the same condition is what makes the two windows one
                // window.
                //
                // THE RECORD GOES WHATEVER IT CARRIES, txid included, and an
                // earlier draft of cycle 21 got that wrong in a way worth
                // recording: it exempted records carrying a txid, on the
                // reasoning that such a record is the only remaining
                // statement of which transaction an operation signed. Two
                // things were wrong with it.
                //
                //   * UNBOUNDED STORAGE. Every operation that ever signed
                //     would leave a file behind for the life of the node. One
                //     small file per payment, for ever, is exactly the shape
                //     of growth `MAX_RESULTS_KEPT` exists to prevent.
                //   * IT CONTRADICTED THE DOCUMENTED GUARANTEE.
                //     `CYCLE-21-OPERATION-IDENTITY.md` §3.1 states that after
                //     full retirement an ID may be reused and that this is
                //     NOT permanent exactly-once execution. A record that
                //     never retires would have made that statement false
                //     while leaving it written down -- a guarantee document
                //     disagreeing with the code it documents.
                //
                // ===== CYCLE 23, PRIORITY 2 requirement 6 =====
                //
                // "Make deletion refusal recoverable without permitting a new
                // signature." What stood here was `let _ = queue.remove(..)`,
                // so a refused deletion was indistinguishable from a
                // completed retirement -- and nothing ever came back for it,
                // because this loop walks RESULTS and the result is gone by
                // now. The record leaked for the life of the node.
                //
                // THE COEXISTENCE ITSELF IS SAFE, which is what lets this be
                // a storage correction rather than a security one: the
                // tombstone is committed first and `handle_request` reads it
                // in preference to the binding. The retry is in the `op`
                // sweep below.
                if retiring.is_some() {
                    if mutations::op_deletion_check_removed() {
                        // THE FROZEN LINE, restored verbatim. `sq784` arms it.
                        let _ = queue.remove(&leaf_for(id, "op"));
                    } else if !removed_and_established_gone(queue, &leaf_for(id, "op")) {
                        continue;
                    }
                }
            }
        }
        // THROUGH THE HANDLE, AND IT NOW SWEEPS THIS BUILD'S OWN STAGING
        // NAMES AS WELL (cycle 17). What stood here enumerated by PATH and
        // then resolved each entry's path AGAIN to read its age -- two more
        // name resolutions per entry, inside the operation that DELETES
        // things, in a directory the round had already verified once.
        queue.drop_aged(|name| {
            Queue::is_our_temporary(name).then(|| Duration::from_secs(STALE_TMP_SECS))
        });
        // IDENTITY RECORDS FOR OPERATIONS THAT NEVER EXECUTED. CYCLE 21,
        // PRIORITY 1 requirement 4.
        //
        // The pass above collects a record alongside the answer it belongs
        // to. An operation that never produced an answer -- refused before
        // signing, expired, or abandoned -- has no answer for its record to
        // travel with, so without this pass those records would accumulate
        // for ever.
        //
        // THE CONDITIONS ARE DELIBERATELY ALL OF THEM, and every one is
        // fail-closed. A record is dropped only when
        //
        //   * it carries NO txid -- so nothing was ever signed under it;
        //   * no journal, no request and no answer bear its id, each
        //     ESTABLISHED and not merely looked up, so a lookup that cannot
        //     be made keeps the record;
        //   * and its own lifetime has fully elapsed, so no repeat of it
        //     could still be eligible.
        //
        // Priority 1 requirement 6 -- "keep unresolved operations protected
        // independently of ordinary result-pruning limits" -- is this
        // paragraph: nothing here counts files or trims to a cap, and an
        // operation with anything outstanding is never touched.
        if let Ok(ops) = queue.ids_of_kind("op") {
            for id in ops {
                let OperationState::Present(record) = read_operation(queue, &id) else {
                    continue;
                };
                // ===== CYCLE 23, PRIORITY 2 requirement 6: FINISH A
                // RETIREMENT WHOSE LAST STEP WAS REFUSED =====
                //
                // A tombstone for this id means the retirement above got as
                // far as committing it. If nothing is outstanding, the only
                // step left is the deletion that was refused or interrupted.
                // Running it through `tombstone_operation` rather than
                // deleting directly is deliberate: that path validates the
                // occupant and UPGRADES it if the binding knows more, so the
                // deletion still cannot lose a transaction id.
                if matches!(read_tombstone(queue, &id), TombstoneState::Present(_)) {
                    // THE FROZEN SOURCE HAD NO RETRY AT ALL, which is the
                    // other half of what `OpDeletionCheck` reverses: with the
                    // removal's outcome discarded, a refused deletion is
                    // indistinguishable from a completed retirement, so
                    // nothing is left to come back for. `sq784` arms this and
                    // measures the file still sitting there.
                    if mutations::op_deletion_check_removed() {
                        continue;
                    }
                    let nothing_outstanding = ["signed", "request", "result"]
                        .iter()
                        .all(|k| matches!(queue.holds_established(&leaf_for(&id, k)), Ok(false)));
                    if nothing_outstanding {
                        let signing = if record.txid.is_some() {
                            SigningEvidence::Signed
                        } else {
                            record.signing
                        };
                        // CYCLE 25, PRIORITY 3 requirement 4. THE IDENTITY
                        // RECORD IS THE ORIGINAL HERE, and requirement 4 says
                        // to preserve the original until an exact acceptable
                        // replacement has been VERIFIED. `is_ok()` says the
                        // write was accepted; it does not say that what is at
                        // the name afterwards is what was written. Removing
                        // `{id}.op` on that strength is the same hazard the
                        // pair-retirement path above had, on the one record
                        // that would reveal the substitution.
                        if let Ok(intended) = tombstone_operation(
                            queue,
                            &self.tomb_seq_high,
                            &record,
                            RETIRED_OUTCOME_UNREAD.to_string(),
                            signing,
                            now,
                        ) {
                            if tombstone_readback_establishes(queue, &id, intended.as_ref()).is_ok()
                            {
                                let _ = removed_and_established_gone(queue, &leaf_for(&id, "op"));
                            }
                        }
                    }
                    continue;
                }
                // A BINDING THAT NAMES A TRANSACTION AND HAS NO TOMBSTONE is
                // left to the pair-retirement path above while its answer
                // lives, and reaches the retirement below once the answer has
                // gone -- carrying `Signed` into its tombstone rather than
                // being skipped for ever. What stood here was
                // `if record.txid.is_some() { continue; }`, which skipped it
                // unconditionally: a tombstone write that failed on the pair
                // path left the record with nothing to come back for it.
                if now <= record.accepted_unix.saturating_add(REQUEST_TTL_SECS) {
                    continue;
                }
                let nothing_outstanding = ["signed", "request", "result"]
                    .iter()
                    .all(|k| matches!(queue.holds_established(&leaf_for(&id, k)), Ok(false)));
                if nothing_outstanding {
                    // THE SAME RULE ON THE OTHER RETIREMENT PATH. CYCLE 22,
                    // PRIORITY 1.
                    //
                    // This operation never signed anything, so a repeat of it
                    // could not pay twice and the strict reading of the
                    // directive does not require a tombstone here. It gets
                    // one anyway, for two reasons worth stating:
                    //
                    //   * ONE RULE IS CHECKABLE AND TWO ARE NOT. "Every
                    //     operation id this node retires leaves a tombstone"
                    //     can be verified by looking at the two places that
                    //     retire one. "Every operation id this node retires
                    //     leaves a tombstone unless it never signed, in which
                    //     case it does not" invites the next reader to decide
                    //     which case they are in, and one of the two answers
                    //     is a hole.
                    //   * REQUIREMENT 6 NEEDS THE RECORD TO EXIST AT ALL.
                    //     "Distinguish expired, retired, unresolved and
                    //     previously-completed" cannot be done for an id
                    //     whose retirement left nothing behind; this path is
                    //     where the `never-executed` distinction comes from.
                    //
                    // WHAT IT COSTS, STATED PLAINLY: a caller who lets an
                    // operation expire without executing it can no longer
                    // reuse that id for the protected period. They are told
                    // so, with `Failed` -- which is TRUE here, nothing was
                    // spent -- and told to use a new id. That is a real
                    // behaviour change and it is recorded as one in
                    // `CYCLE-22-OPERATION-IDENTITY.md`.
                    // THE OUTCOME STRING AND THE SIGNING EVIDENCE ARE TWO
                    // DIFFERENT FACTS, and keeping them in two fields is the
                    // whole of Cycle 23's Priority 1.
                    // `RETIRED_NEVER_EXECUTED` says no ANSWER was ever
                    // written; `signing` says what became of the KEY. Cycle
                    // 22 had one field doing both jobs and
                    // `answer_retired` read the wrong one.
                    let signing = if record.txid.is_some() {
                        SigningEvidence::Signed
                    } else {
                        record.signing
                    };
                    // CYCLE 25, PRIORITY 3 requirement 4: read it back and
                    // compare it before the identity record goes. A tombstone
                    // that merely EXISTS at the name would otherwise take
                    // `{id}.op` with it, and `{id}.op` is the only remaining
                    // record of what this id was -- there is no answer on
                    // this path to fall back on.
                    let intended = match tombstone_operation(
                        queue,
                        &self.tomb_seq_high,
                        &record,
                        RETIRED_NEVER_EXECUTED.to_string(),
                        signing,
                        now,
                    ) {
                        Ok(t) => t,
                        Err(_) => continue,
                    };
                    if tombstone_readback_establishes(queue, &id, intended.as_ref()).is_err() {
                        continue;
                    }
                    let _ = removed_and_established_gone(queue, &leaf_for(&id, "op"));
                }
            }
        }
        // ===== TOMBSTONE RETENTION: THERE IS NO LONGER ANY =====
        //
        // CYCLE 23, PRIORITY 3. What stood here evicted a tombstone once BOTH
        // `TOMBSTONE_TTL_SECS` (24 h from `retired_unix`) and `MAX_TOMBSTONES`
        // (the newest 1,024 retirements, by the clock-free `seq`) had lapsed.
        // Cycle 22 chose that bound deliberately, documented it, and proved it
        // really ended -- `sq763`'s last phase existed to make the claim
        // checkable rather than merely modest.
        //
        // CODEX CONFIRMED THE BOUND AND NAMED THE CONSEQUENCE: "After both
        // protections lapse, reuse becomes possible." The directive's answer
        // is not a longer bound: "If safe automatic reuse cannot be
        // established after retirement, REJECT REUSE or require explicit
        // verified reconciliation rather than silently accepting a new
        // payment."
        //
        // AND SAFE AUTOMATIC REUSE CANNOT BE ESTABLISHED. The argument is in
        // `CYCLE-23-OPERATION-IDENTITY.md` §0 and it is short: an operation id
        // is an opaque caller-chosen string, so when a request arrives for an
        // id this node holds no record of, "it is new" and "it was retired and
        // the record was deleted" are both consistent with every piece of
        // evidence available -- `created_unix` is caller-controlled and
        // excluded from the identity on purpose. The node's ignorance is
        // SYMMETRIC, so no rule over bounded storage can refuse the second
        // case without refusing the first, which would refuse every payment.
        //
        // SO THE RECORDS ARE PERMANENT, AND THE COST IS STORAGE. One
        // tombstone per retired operation, for the life of the data
        // directory, in one flat directory that `prune_send_dir` enumerates
        // every round -- so both the bytes AND the per-round enumeration grow
        // with the number of payments ever made. That is not a bound and
        // §5 of the guarantee document does not call it one; it states the
        // numbers, measured by `sq785`, and specifies the operator
        // reconciliation procedure that is the only way out of it.
        //
        // WHAT IS DELIBERATELY NOT DONE HERE: no size cap, no age cap, no
        // "emergency" eviction. A size constant that deletes a retirement
        // record is a size constant that authorizes a second payment, and the
        // whole of Priority 3 is that such a decision belongs to a person who
        // has reconciled against the chain, not to a number in this file.
    }

    /// Could a repeat of `id` still be EXECUTED, so that its answer is the

    /// thing stopping a second transaction?
    ///
    /// CYCLE 20, PRIORITY 2. The window is derived from
    /// [`REQUEST_TTL_SECS`] -- the constant `plan` refuses on -- so retention
    /// cannot drift apart from expiry.
    ///
    /// AN ANSWER THIS NODE CANNOT READ IS NOT EVIDENCE THAT THE WINDOW HAS
    /// CLOSED. Both reads below can fail -- a refused open, bytes that do not
    /// parse -- and either failure leaves the operation's timing unknown. The
    /// safe direction is the one that deletes nothing, so unknown answers
    /// `true` and the file stays. It is not lost: `MAX_RESULTS_KEPT` is a
    /// floor, this pass runs every round, and an answer that becomes readable
    /// is collected on a later one. An answer that never becomes readable is
    /// one file for the operator to look at, which is the better of the two
    /// outcomes.
    fn within_replay_window(&self, queue: &Queue, id: &str, now: u64) -> bool {
        let Some(answered_at) = queue
            .read(&leaf_for(id, "result"), MAX_RESULT_BYTES)
            .ok()
            .and_then(|b| serde_json::from_slice::<SendResultFile>(&b).ok())
            .map(|r| r.processed_unix)
        else {
            return true;
        };
        now <= answered_at.saturating_add(REQUEST_TTL_SECS)
    }
}

/// WHAT IS ALREADY WRITTEN AT A REQUEST'S `.result`. CYCLE 19, PRIORITY 1.
///
/// Four states, and the fourth is the one cycle 18 had no name for.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ExistingResult {
    /// No answer has been written.
    None,
    /// A terminal answer, with its status AND the transaction it names: a
    /// statement already made to the caller that recovery must not
    /// contradict.
    ///
    /// CYCLE 23, PRIORITY 1 requirement 6 -- "validate that terminal result,
    /// journal, operation record, and tombstone describe the same operation
    /// and transaction". The txid is carried HERE, on the value the decision
    /// is taken from, rather than fetched by a second reader beside it. Cycle
    /// 22's own Priority 3 was a defect of exactly that shape: two readers of
    /// one answer file, one validated and one not, taking two halves of a
    /// single deletion decision. Putting the field on the type is what makes
    /// a second reader unnecessary.
    Terminal(SendStatus, Option<String>),
    /// [`SendStatus::Indeterminate`] -- an answer that says "this did not
    /// complete", and the only one reconciliation may replace.
    ///
    /// ===== CYCLE 25, PRIORITY 2 requirement 2 =====
    ///
    /// IT NOW CARRIES ITS TXID, AND IT DID NOT BEFORE. `existing_result`
    /// matched `SendStatus::Indeterminate => ExistingResult::Indeterminate`
    /// and DISCARDED `r.txid` on that arm alone, while the terminal arm
    /// beside it kept it. The variant had nowhere to put it.
    ///
    /// THAT DROP WAS LOAD-BEARING IN THE WRONG DIRECTION. An indeterminate
    /// answer is written precisely when a transaction HAS BEEN SIGNED and
    /// its publication could not be established -- `indeterminate_result`
    /// records the txid for exactly that reason, so the caller can
    /// reconcile. Dropping it on the way back in meant the one record that
    /// knew which transaction was at stake contributed nothing to the
    /// agreement check, and a journal naming a DIFFERENT transaction
    /// compared cleanly against it.
    ///
    /// `None` is still possible and still means what it says: the answer was
    /// written before a txid existed.
    Indeterminate(Option<String>),
    /// SOMETHING IS THERE AND IT CANNOT BE READ OR PARSED. What the caller
    /// has been told is unknown, so no branch may assume either way.
    Unreadable,
    /// WHETHER ANYTHING IS THERE AT ALL COULD NOT BE ESTABLISHED.
    ///
    /// CYCLE 21, PRIORITY 3. Distinct from [`ExistingResult::Unreadable`]
    /// deliberately, and not folded into it: `Unreadable` asserts that a file
    /// IS present and resists reading, which is a fact about the world. A
    /// failed existence check establishes nothing -- not presence, not
    /// absence -- and a message claiming an answer exists would be inventing
    /// the same kind of detail this cycle is removing. The two are treated
    /// identically everywhere it matters (fail closed), and they are reported
    /// differently because they are different.
    Unestablished(String),
}

/// Classify request `id`'s existing answer.
///
/// The read is through the verified queue handle and a refusal is NOT
/// silence: `Err` from the read means a file is there that this node could
/// not get at, which is [`ExistingResult::Unreadable`] and not
/// [`ExistingResult::None`]. Distinguishing those two is the entire point of
/// this function -- `None` lets recovery write an answer, `Unreadable`
/// forbids it.
fn existing_result(queue: &Queue, id: &str) -> ExistingResult {
    let leaf = leaf_for(id, "result");
    // THROUGH THE FALLIBLE LOOKUP. CYCLE 21, PRIORITY 3.
    //
    // This was `if !queue.holds(&leaf) { return ExistingResult::None; }`, and
    // the doc comment above -- "a refusal is NOT silence ... Distinguishing
    // those two is the entire point of this function" -- was true of the READ
    // below and false of this line. `Queue::holds` answers `false` both when
    // the name is absent and when the check could not be made, so a directory
    // this node could not interrogate reported "no answer has been written":
    // the one value that lets recovery go and write one. `sq732` measured a
    // second transaction signed through exactly that gap, with the terminal
    // answer sitting untouched on disk the whole time.
    match queue.holds_established(&leaf) {
        Ok(true) => {}
        Ok(false) => return ExistingResult::None,
        Err(e) => return ExistingResult::Unestablished(e.to_string()),
    }
    let Ok(bytes) = queue.read(&leaf, MAX_RESULT_BYTES) else {
        return ExistingResult::Unreadable;
    };
    match serde_json::from_slice::<SendResultFile>(&bytes) {
        Ok(r) if r.id != id => ExistingResult::Unreadable,
        Ok(r) => match r.status {
            // CYCLE 25, PRIORITY 2 requirement 2. `r.txid.clone()` rather
            // than nothing: this arm used to drop it while the arm below
            // kept it, so the agreement check never saw the transaction an
            // indeterminate answer names. `mutations::indeterminate_txid_dropped`
            // puts the drop back, and `sq860` asserts the damage returns.
            SendStatus::Indeterminate => {
                ExistingResult::Indeterminate(if mutations::indeterminate_txid_dropped() {
                    None
                } else {
                    r.txid.clone()
                })
            }
            terminal => ExistingResult::Terminal(terminal, r.txid.clone()),
        },
        Err(_) => ExistingResult::Unreadable,
    }
}

/// WHAT IS AT AN OPERATION'S `.op`.
///
/// Four states, for exactly the reason [`ExistingResult`] has four: "there is
/// no record", "there is one and I cannot read it" and "I could not find out
/// whether there is one" are three different facts, and only the first of
/// them permits accepting the operation as new.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum OperationState {
    /// This node holds no record of having accepted this operation.
    None,
    /// It holds one.
    Present(OperationRecord),
    /// Something is there and it could not be read or parsed.
    Unreadable(String),
    /// Whether anything is there could not be established.
    Unestablished(String),
}

/// Read operation `id`'s durable identity record.
fn read_operation(queue: &Queue, id: &str) -> OperationState {
    let leaf = leaf_for(id, "op");
    match queue.holds_established(&leaf) {
        Ok(true) => {}
        Ok(false) => return OperationState::None,
        Err(e) => return OperationState::Unestablished(e.to_string()),
    }
    let bytes = match queue.read(&leaf, MAX_OPERATION_BYTES) {
        Ok(b) => b,
        Err(e) => {
            return OperationState::Unreadable(format!("{:?}", e.reason()));
        }
    };
    match serde_json::from_slice::<OperationRecord>(&bytes) {
        // A record naming another id is not this operation's record, and
        // nothing is inferred from it either way.
        Ok(r) if r.id != id => OperationState::Unreadable(format!(
            "the record at {id}.op names operation {} instead",
            r.id
        )),
        Ok(r) => OperationState::Present(r),
        Err(e) => OperationState::Unreadable(e.to_string()),
    }
}

/// The NON-TERMINAL answer for a signed transaction whose journal publication
/// could not be established. CYCLE 19, PRIORITY 1.
///
/// Everything the caller needs to reconcile is here: the id, the txid of the
/// transaction that WAS signed, and the destination and amounts it would pay.
/// `status` is [`SendStatus::Indeterminate`] and `error` carries the reason,
/// because this is simultaneously "here is what may have happened" and "this
/// did not complete" -- a reader that looks only at `error` must not conclude
/// the payment failed, and the detail string says so in words.
fn indeterminate_result(
    journal: &SignedJournal,
    height: u64,
    now: u64,
    detail: String,
) -> SendResultFile {
    SendResultFile {
        version: SEND_VERSION,
        id: journal.id.clone(),
        status: SendStatus::Indeterminate,
        txid: Some(journal.txid.clone()),
        to: Some(journal.to.clone()),
        amount_stardust: Some(journal.amount_stardust),
        fee_stardust: Some(journal.fee_stardust),
        change_stardust: Some(journal.change_stardust),
        error: Some(SendFailure {
            class: SendErrorClass::Internal.name().to_string(),
            detail,
        }),
        height,
        processed_unix: now,
    }
}

fn submitted_result(journal: &SignedJournal, height: u64, now: u64) -> SendResultFile {
    SendResultFile {
        version: SEND_VERSION,
        id: journal.id.clone(),
        status: SendStatus::Submitted,
        txid: Some(journal.txid.clone()),
        to: Some(journal.to.clone()),
        amount_stardust: Some(journal.amount_stardust),
        fee_stardust: Some(journal.fee_stardust),
        change_stardust: Some(journal.change_stardust),
        error: None,
        height,
        processed_unix: now,
    }
}

#[cfg(test)]
mod tests {
    include!("send_tests.rs");
}

/// TEST-ONLY: make one directory's listing fail, to reach the error path.
///
/// Compiled out of every non-test build. It exists because the cycle-17
/// review's finding was entirely about what [`Queue::ids_of_kind`] did when
/// the native listing FAILED -- it returned an empty vector, and
/// `process_send_requests` read that as "nothing to recover" and marked
/// journal recovery complete. A real listing through a real directory handle
/// does not fail to order, so without this the corrected path could be
/// asserted about but never executed.
///
/// KEYED TO A DIRECTORY, not a global flag: the Rust suite runs tests in
/// parallel, and a global "fail the next listing" would be taken by whichever
/// test got there first.
#[cfg(test)]
pub(super) mod listing_fault {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static ARMED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// Fail every listing of `dir` until [`disarm`] is called.
    pub(crate) fn arm(dir: &Path) {
        ARMED.lock().unwrap().push(dir.to_path_buf());
    }

    pub(crate) fn disarm(dir: &Path) {
        ARMED.lock().unwrap().retain(|p| p != dir);
    }

    pub(crate) fn armed_for(dir: &Path) -> bool {
        ARMED.lock().unwrap().iter().any(|p| p == dir)
    }
}

/// TEST-ONLY: SD610's two halves, so the corrected publication can be measured
/// against the defective one instead of against an argument.
///
/// Compiled out of every non-test build. It does two things, both keyed to a
/// directory so that the parallel Rust suite cannot have one test take
/// another's arming:
///
///   * [`staging_leaf_for`] RESTORES THE DEFECT on request. Armed, a
///     publication into that directory stages at `<destination>.tmp` again --
///     the shared name every producer of one id computed identically. This is
///     the negative control's mechanism, and it is the REAL `write_atomic`
///     running with the old name rather than a copy of the old function, so
///     there is no second implementation to drift from the one under test
///     (the cycle-16 lesson: verification code can pass while being wrong).
///
///   * [`pause_if_armed`] STOPS A PUBLICATION BETWEEN STAGING AND PLACEMENT.
///     Nothing outside the process can schedule a competing producer into that
///     window, so until this existed SD610 could be reproduced only as a race
///     and a negative control for it could only be flaky. With the window
///     named, "another producer's cleanup removed my staged file" is a
///     choreography rather than a coincidence, and the corrected code can be
///     put through the identical choreography to show it is unaffected.
///
/// THE ARMING FUNCTIONS ARE UNUSED IN A WINDOWS TEST BUILD and are allowed to
/// be. `write_atomic` is compiled there -- that is what `SD625` exercises --
/// so `staging_leaf_for` and `pause_if_armed` are reached on both platforms,
/// but the tests that ARM them are `cfg(not(windows))` because the defect only
/// ever existed in the non-Windows publication.
#[cfg(test)]
#[cfg_attr(windows, allow(dead_code))]
pub(super) mod staging_defect {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::sync::{Condvar, Mutex};

    struct State {
        /// Directories whose publications stage at the old shared name.
        shared: Vec<PathBuf>,
        /// Directories whose publications stop before placement.
        pause: Vec<PathBuf>,
        /// Where a stopped publication staged, once it has stopped.
        stopped: Vec<(PathBuf, PathBuf)>,
        /// Directories whose stopped publication may now proceed.
        released: Vec<PathBuf>,
    }

    static STATE: Mutex<State> = Mutex::new(State {
        shared: Vec::new(),
        pause: Vec::new(),
        stopped: Vec::new(),
        released: Vec::new(),
    });
    static CV: Condvar = Condvar::new();

    /// THE NEEDLE SD623 LOOKS FOR. This module is `#[cfg(test)]`, and a
    /// promise this file makes about itself is a promise on trust until
    /// something measures it. `sd623` searches a shipped binary for each
    /// needle after first proving the needle is in the TEST binary, so the
    /// constant has to be reachable from code the test binary keeps, and
    /// through `black_box` so no optimiser can decide the bytes are unused.
    /// Nothing reads its value: being in the bytes IS its purpose.
    /// If it ever IS optimised away, sd623's own control arm says so rather
    /// than the search quietly proving nothing.
    pub(crate) static NEEDLE: &str = "STAGING-DEFECT-AT-TEST-ONLY";

    /// Stage at `<destination>.tmp` in `dir` again, as the defect did.
    pub(crate) fn arm_shared_name(dir: &Path) {
        let _ = std::hint::black_box(NEEDLE);
        STATE.lock().unwrap().shared.push(dir.to_path_buf());
    }

    /// Stop the next publication into `dir` after it has staged.
    pub(crate) fn arm_pause(dir: &Path) {
        STATE.lock().unwrap().pause.push(dir.to_path_buf());
    }

    /// Forget everything armed for `dir`, whatever state it reached.
    pub(crate) fn disarm(dir: &Path) {
        let mut s = STATE.lock().unwrap();
        s.shared.retain(|p| p != dir);
        s.pause.retain(|p| p != dir);
        s.released.retain(|p| p != dir);
        s.stopped.retain(|(d, _)| d != dir);
        drop(s);
        CV.notify_all();
    }

    /// The staging name a publication into `dir` should use for `path`.
    ///
    /// THE DEFECT WAS A PAIR, SO THE ARMED ARM RESTORES BOTH HALVES. SD610 was
    /// not the shared name on its own and not the unconditional
    /// `fs::remove_file` on its own: it was computing a name every producer of
    /// one id computes identically AND then deleting whatever is at it. The
    /// correction removed both, so arming only the name would leave the
    /// defective publication refusing its own staging name with
    /// `AlreadyExists` -- a different failure, which would make the negative
    /// control prove something other than what it claims. The remove therefore
    /// lives HERE, in the test-only arm, and not in `write_atomic` at all:
    /// there is no longer a path through the shipping code that deletes a file
    /// it did not create.
    pub(crate) fn staging_leaf_for(dir: &Path, path: &Path) -> OsString {
        if STATE.lock().unwrap().shared.iter().any(|p| p == dir) {
            let mut name = path
                .file_name()
                .map(|n| n.to_os_string())
                .unwrap_or_default();
            name.push(".tmp");
            let _ = std::fs::remove_file(dir.join(&name));
            return name;
        }
        super::staging_leaf()
    }

    /// Called by `write_atomic` once `tmp` holds the bytes and before the
    /// placement. Returns at once unless this directory is armed.
    pub(crate) fn pause_if_armed(dir: &Path, tmp: &Path) {
        let mut s = STATE.lock().unwrap();
        if !s.pause.iter().any(|p| p == dir) {
            return;
        }
        // ONE PUBLICATION PER ARMING. Taken here so a second producer into the
        // same directory runs straight through instead of queueing behind the
        // one the test is holding.
        s.pause.retain(|p| p != dir);
        s.stopped.push((dir.to_path_buf(), tmp.to_path_buf()));
        CV.notify_all();
        while !s.released.iter().any(|p| p == dir) {
            s = CV.wait(s).unwrap();
        }
    }

    /// Block until a publication into `dir` has stopped, and say where it
    /// staged. Panics rather than hanging if one never does.
    pub(crate) fn wait_until_stopped(dir: &Path) -> PathBuf {
        let mut s = STATE.lock().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            if let Some((_, tmp)) = s.stopped.iter().find(|(d, _)| d == dir) {
                return tmp.clone();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no publication into {} stopped at the staging window within 30 s; the seam \
                 is not being reached, so whatever this test went on to measure would have \
                 measured nothing",
                dir.display()
            );
            let (guard, _) = CV
                .wait_timeout(s, std::time::Duration::from_millis(50))
                .unwrap();
            s = guard;
        }
    }

    /// Let the stopped publication into `dir` proceed.
    pub(crate) fn release(dir: &Path) {
        STATE.lock().unwrap().released.push(dir.to_path_buf());
        CV.notify_all();
    }
}
