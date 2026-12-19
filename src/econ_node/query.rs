//! Asking a running node about itself: `veltris-node status` and
//! `veltris-node address` while the node holds the data directory.
//!
//! A running node holds its data directory's locks, the wallet's among them, so
//! a second process cannot open the wallet or the chain to read a balance or an
//! address, and must not try. The answer comes from the node itself, through the
//! same kind of request file `send` uses ([`super::send`]), in a directory of its
//! own:
//!
//! ```text
//!   CLI:   query/<id>.request      atomic, exclusive; asks for nothing secret
//!   node:  query/<id>.result       a status view: no key, no path
//!   CLI:   reads the result and removes both files
//! ```
//!
//! **Read-only.** A query changes nothing in the node, the chain or the wallet,
//! opens no network surface, and carries no key material either way: what the
//! node writes is the same view `status` prints for a stopped node, plus the
//! wallet's receiving address and the payout address, both public. The
//! directory has the same boundary as `send/` and `wallet.vwlt`: whoever can
//! write a request there can already read the wallet. Files are 0600 and the
//! directory 0700 where the platform has mode bits; entries that are not
//! regular files are never followed; sizes, queue length, requests per loop
//! iteration and what is kept afterwards are all bounded.

// ONLY `check_account` STILL READS A NAME IN THIS MODULE, and it is Unix-only:
// every query-namespace operation goes through `Queue` as of cycle 17.
#[cfg(unix)]
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::send::{
    Queue, ReadError, STAGING_PREFIX, ensure_query_dir, is_real_dir, is_request_id, leaf_for,
};
use super::{Node, NodeStatus};

/// The directory, inside the data directory, that carries queries.
///
/// A NEW GENERATION, for the same reason the send queue has one (cycle 16).
/// Codex's cycle-12 finding about this channel was that "that reply is only as
/// trustworthy as the writable IPC namespace", and `address` prints the
/// `wallet_address` out of whatever it reads here. An existing `query`
/// directory from a build before cycle 15 inherits its parent's permissions
/// and can never be shown to be private; cycle 15 narrowed it in place, which
/// is the thing this cycle removed. So this build does not use that object at
/// all. It makes its own, protected from the instant it exists.
pub const QUERY_DIR: &str = "query.v2";

/// The query directory this build will NEVER READ OR WRITE: cycle 15's and
/// earlier.
///
/// Unlike [`super::send::LEGACY_SEND_DIR`] its presence does not refuse
/// anything, because nothing in it is a journal -- see
/// [`super::send::ensure_query_dir`] for why the two namespaces differ here.
/// It is left exactly as it is, with its permissions intact, for the operator
/// to inspect and remove.
pub const LEGACY_QUERY_DIR: &str = "query";
/// The request and result schema version this build reads and writes.
/// The query protocol version.
///
/// RAISED TO 2 on 2026-12-01 (cycle 11), when [`QueryRequestFile`] gained its
/// required `subject`. A node that reads version 1 refuses a version-2 request
/// and says so with both numbers, which is what must happen: the alternative
/// — a defaulted field — would have an old node silently answer the wrong
/// question.
pub const QUERY_VERSION: u32 = 2;
/// The largest request file read.
pub const MAX_QUERY_REQUEST_BYTES: u64 = 1024;
/// The largest result file read.
const MAX_QUERY_RESULT_BYTES: u64 = 8 * 1024;
/// Queries that may wait at once; the CLI refuses to queue beyond this.
pub const MAX_QUERIES_QUEUED: usize = 16;
/// Queries the node answers per loop iteration.
pub const QUERIES_PER_ROUND: usize = 8;
/// A request older than this when the node reaches it is answered with a
/// refusal: whoever asked has stopped waiting.
pub const QUERY_TTL_SECS: u64 = 120;
/// A result nobody collected is removed after this long.
const RESULT_KEEP_SECS: u64 = 120;
/// A temporary file older than this is left over from a crash.
const STALE_TMP_SECS: u64 = 600;

/// What the CLI is asking about.
///
/// ADDED 2026-12-01 (cycle 11). Until then this file's own comment read "There
/// is one question: the node's status", and that was the whole problem:
/// `send` finishes by telling a participant their transaction is "final once
/// mined" and there was no way to ask whether it had been. Someone who sent
/// coins had a txid and nothing to do with it.
///
/// WHY AN ENUM AND NOT A SECOND REQUEST FILE. The query path is already
/// correct in the ways that are hard — bounded reads, a TTL, a network check,
/// atomic result writes, pruning — and a second parallel path would be a
/// second place for all of that to be subtly different.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuerySubject {
    /// The node's status, as before.
    Status,
    /// What became of one transaction.
    Transaction {
        /// 64 lowercase hex characters. Validated by the CLI before the node
        /// is asked, and again here, because a request file can be written by
        /// anything that can write the directory.
        txid: String,
    },
}

/// What the CLI asks: a subject, and the bookkeeping that makes the answer
/// attributable to this request and no other.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryRequestFile {
    /// [`QUERY_VERSION`].
    pub version: u32,
    /// 128 random bits, lowercase hex; also the file name.
    pub id: String,
    /// The network the CLI read from `node.toml`.
    pub network: String,
    /// When the CLI wrote it (Unix seconds).
    pub created_unix: u64,
    /// What is being asked.
    ///
    /// NO `#[serde(default)]`, DELIBERATELY, and that is why
    /// [`QUERY_VERSION`] went to 2. A default would let a version-1 request
    /// deserialize as a status query, so an old CLI and a new node would
    /// appear to agree while the node answered a question it had not been
    /// asked. The version check refuses instead, naming both numbers.
    pub subject: QuerySubject,
}

/// The node's status, as a query answers it and `status` prints it. Carries
/// no key material and no path.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusView {
    /// The network identifier.
    pub network: String,
    /// Active economic height.
    pub height: u64,
    /// Active economic tip, hex.
    pub tip: String,
    /// Coins issued so far, in Stardust.
    pub issuance: u64,
    /// Transactions in the mempool.
    pub mempool: usize,
    /// The node wallet's confirmed balance, in Stardust.
    pub wallet_confirmed: u64,
    /// The node wallet's spendable balance, in Stardust.
    pub wallet_available: u64,
    /// Height the explorer index has reached, if it runs.
    pub indexed_height: Option<u64>,
    /// Configured peers.
    pub peers: usize,
    /// Live inbound connections across hardened listeners.
    pub connections: u64,
    /// Seconds since start.
    pub uptime: u64,
    /// The compact target the tip block satisfied. Not the next target — see
    /// `Node::status`.
    pub tip_nbits: Option<u32>,
    /// That target expanded to 256 bits, hex.
    pub tip_target: Option<String>,
    /// Whether the node is configured to mine.
    pub mining: bool,
}

impl From<&NodeStatus> for StatusView {
    fn from(s: &NodeStatus) -> StatusView {
        StatusView {
            network: s.network.to_string(),
            height: s.height,
            tip: s.tip.clone(),
            issuance: s.issuance,
            mempool: s.mempool,
            wallet_confirmed: s.wallet_confirmed,
            wallet_available: s.wallet_available,
            indexed_height: s.indexed_height,
            peers: s.peers,
            connections: s.connections,
            uptime: s.uptime,
            tip_nbits: s.tip_nbits,
            tip_target: s.tip_target.clone(),
            mining: s.mining,
        }
    }
}

/// What this node knows about one transaction.
///
/// "THIS NODE". Nothing here is a statement about the network. `send` is local
/// admission plus a relay offer, not a broadcast, and a transaction confirmed
/// on a chain this node has not synced is not confirmed as far as this node
/// can tell. [`TxView::indexed_height`] is reported with every answer so the
/// asker can see how far this node has actually looked.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TxView {
    /// The transaction asked about, echoed back.
    pub txid: String,
    /// What this node found.
    pub state: TxState,
    /// The height of the block holding it, when it is confirmed.
    pub height: Option<u64>,
    /// Its depth at the indexed tip, when it is confirmed: 1 means it is in
    /// the tip block.
    pub confirmations: Option<u64>,
    /// How far this node's index has reached. Reported for EVERY state,
    /// including `NotFound`, because "not found" at height 3 and "not found"
    /// at height 300000 are different answers.
    pub indexed_height: u64,
}

/// What a node found when asked about a transaction.
///
/// There is no `Unknown`. A node that cannot look does not answer with a
/// state at all — it refuses, through [`QueryResultFile::error`]. See
/// `Node::answer_transaction`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxState {
    /// Admitted to this node's mempool and not yet in a block.
    InMempool,
    /// In a block this node's index has.
    Confirmed,
    /// This node's index runs, and has neither it nor a mempool entry.
    NotFound,
}

/// What the node answers.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryResultFile {
    /// [`QUERY_VERSION`].
    pub version: u32,
    /// The request id.
    pub id: String,
    /// The status, when that was the subject and the request was answered.
    pub status: Option<StatusView>,
    /// The transaction, when that was the subject and the node could look.
    pub transaction: Option<TxView>,
    /// The wallet's receiving address — what `address` prints.
    pub wallet_address: Option<String>,
    /// Where this node's mining pays.
    pub payout_address: Option<String>,
    /// Why the request was refused, when it was.
    pub error: Option<String>,
    /// When the node answered (Unix seconds).
    pub answered_unix: u64,
}

/// The query directory of a data directory.
pub fn query_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(QUERY_DIR)
}

/// Why a query could not be asked or answered, from the CLI's side.
#[derive(Debug, PartialEq, Eq)]
pub enum QueryError {
    /// The query directory is not a real directory, or cannot be created.
    UnsafeDir(String),
    /// This process does not run as the account that owns the wallet, so the
    /// node could not read what it would write — and a directory created now
    /// would lock that account out of later queries.
    WrongAccount {
        /// The account (uid) that owns the wallet, and so runs the node.
        owner: u32,
    },
    /// [`MAX_QUERIES_QUEUED`] queries are already waiting.
    QueueFull,
    /// A file for this id already exists.
    DuplicateId,
    /// The request could not be written.
    Io(String),
}

impl core::fmt::Display for QueryError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            QueryError::UnsafeDir(d) => write!(
                f,
                "could not use the query directory ({d}). Run this as the account that \
                 runs the node"
            ),
            QueryError::WrongAccount { owner } => write!(
                f,
                "this directory's wallet belongs to uid {owner}, and this command runs as \
                 another account. Run it as the account that runs the node (for a service: \
                 `sudo -u <service user> veltris-node ...`)"
            ),
            QueryError::QueueFull => write!(
                f,
                "{MAX_QUERIES_QUEUED} queries are already waiting for the node; it is not \
                 answering them"
            ),
            QueryError::DuplicateId => write!(f, "a query with this id already exists"),
            QueryError::Io(e) => write!(
                f,
                "could not write the query ({e}). Run this as the account that runs the node"
            ),
        }
    }
}

/// Queue `request` in `data_dir`'s query directory, atomically and exclusively.
pub fn queue_query(data_dir: &Path, request: &QueryRequestFile) -> Result<(), QueryError> {
    check_account(data_dir)?;
    let dir = query_dir(data_dir);
    ensure_query_dir(&dir).map_err(|e| QueryError::UnsafeDir(e.to_string()))?;
    // ONE VERIFIED OBJECT FOR THE WHOLE OPERATION (cycle 17). This namespace
    // had the same shape as the send queue's producer -- four separate
    // resolutions of one name, each able to land somewhere else than the
    // last -- and it ended in the same `fs::hard_link`.
    let queue = Queue::open(&dir).map_err(QueryError::UnsafeDir)?;
    // A QUEUE THAT CANNOT BE COUNTED IS NOT AN EMPTY ONE -- the same cycle-18
    // correction as the send queue's. Refusing is the fail-closed direction.
    if queue
        .ids_of_kind("request")
        .map_err(|e| QueryError::Io(e.to_string()))?
        .len()
        >= MAX_QUERIES_QUEUED
    {
        return Err(QueryError::QueueFull);
    }
    if ["request", "result"]
        .iter()
        .any(|k| queue.holds(&leaf_for(&request.id, k)))
    {
        return Err(QueryError::DuplicateId);
    }
    let bytes = serde_json::to_vec_pretty(request).map_err(|e| QueryError::Io(e.to_string()))?;
    match queue.publish(&leaf_for(&request.id, "request"), &bytes) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(QueryError::DuplicateId),
        Err(e) => Err(QueryError::Io(e.to_string())),
    }
}

/// Refuse to ask on behalf of an account other than the wallet's owner: the
/// node runs as that owner and reads only what it can.
#[cfg(unix)]
fn check_account(data_dir: &Path) -> Result<(), QueryError> {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = fs::symlink_metadata(data_dir.join("wallet.vwlt")) else {
        return Ok(());
    };
    match super::migrate::effective_uid() {
        Some(me) if me != meta.uid() => Err(QueryError::WrongAccount { owner: meta.uid() }),
        _ => Ok(()),
    }
}

#[cfg(not(unix))]
fn check_account(_data_dir: &Path) -> Result<(), QueryError> {
    Ok(())
}

/// The node's answer to query `id`, once there is one.
pub fn read_query_result(data_dir: &Path, id: &str) -> QueryReply {
    if !is_request_id(id) {
        return QueryReply::Unusable("the request id is not a well-formed one".to_string());
    }
    // THROUGH THE VERIFIED DIRECTORY, NOT A PATH (cycle 14). The directory is
    // opened once, its owner and protection are read from that handle, and the
    // answer is opened relative to it -- so the namespace the reply is trusted
    // from is the namespace it was read from.
    // BOUND, NOT JUDGED HERE. `Queue::bind_for_reading` says why: judging the
    // directory before looking for the answer turns "the node has not
    // answered yet" into an error, which `qr604` and `qr606` caught within
    // minutes of it being written. A directory that cannot be opened at all
    // is the `ReadError::Io` this caller has always polled through.
    let Ok(queue) = Queue::bind_for_reading(&query_dir(data_dir)) else {
        return QueryReply::NotYet;
    };
    let bytes = match queue.read(&leaf_for(id, "result"), MAX_QUERY_RESULT_BYTES) {
        Ok(b) => b,
        // NOT YET IS THE ORDINARY CASE and the caller polls. `ReadError::Io`
        // means "gone, or unreadable" -- the reader cannot tell the two apart,
        // and the overwhelming majority of them are a node that has not
        // answered, so this keeps the existing behaviour deliberately rather
        // than reclassifying a normal wait as a fault.
        Err(ReadError::Io) => return QueryReply::NotYet,
        // THE OTHER TWO ARE NOT SILENCE, and used to be. A symlink or a
        // directory where the answer belongs is something that was PUT there:
        // `read_bounded` refuses to follow it, and the old `.ok()?` turned that
        // refusal into `None`, which the caller polled through and then
        // reported as a timeout. An over-long file is the same story.
        Err(ReadError::Unsafe) => {
            return QueryReply::Unusable(
                "the answer's path is not a regular file -- something is there that was put \
                 there, and it was not followed"
                    .to_string(),
            );
        }
        Err(ReadError::TooLarge) => {
            return QueryReply::Unusable(
                "the answer is larger than any answer this protocol produces".to_string(),
            );
        }
        // NOT SILENCE EITHER, AND THIS ONE IS NEW (cycle 14). The answer is
        // there and readable and this account did not write it -- which is the
        // case a legacy installation produces: a reply file left in the
        // directory while it was still writable by others. Narrowing the
        // directory afterwards does not make that file trustworthy, and an ID
        // and a version matching says nothing about who wrote it.
        Err(ReadError::Untrusted) => {
            return QueryReply::Unusable(
                "the answer was written by another account, so it is not this node's \
                 answer. Nothing was parsed. Remove the stale files in the query \
                 directory and ask again."
                    .to_string(),
            );
        }
    };
    // THE VERSION IS READ FIRST, FROM A PROBE THAT REQUIRES NOTHING ELSE.
    // A full parse of a version-1 answer by a version-2 build fails on the
    // missing required field, and the error names that field rather than the
    // version -- which makes a protocol mismatch look like corruption. Cycle 11
    // learned this on the request side and the two-step parse is there
    // (`answer_query`); the ANSWER side never had one.
    let probe: VersionProbe = match serde_json::from_slice(&bytes) {
        Ok(p) => p,
        Err(e) => {
            return QueryReply::Unusable(format!(
                "it is not a query answer at all (no readable `version`): {e}"
            ));
        }
    };
    if probe.version != QUERY_VERSION {
        return QueryReply::Unusable(format!(
            "it has version {}, and this build reads {QUERY_VERSION}",
            probe.version
        ));
    }
    let r: QueryResultFile = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(e) => return QueryReply::Unusable(format!("it did not parse: {e}")),
    };
    // AND IT MUST BE AN ANSWER TO *THIS* REQUEST.
    //
    // WHY THIS MATTERS MORE THAN IT LOOKS (Codex Cycle 12: "accepts it without
    // verifying its embedded ID and version or establishing the writer's
    // identity"). The answer is a file in the data directory, and the request
    // file sits beside it, so the id is not a secret from anyone who can read
    // that directory. `veltris-node address` prints `wallet_address` straight
    // out of this structure. A local writer who could place a file here could
    // therefore make the operator's own client print an address the operator
    // does not own -- and a participant who pays into it has paid someone else.
    //
    // This check does not establish WHO wrote the answer; nothing in a
    // filesystem rendezvous can. It establishes that the answer is for the
    // question, which removes the case where any file dropped into the
    // directory is read as the node's reply. The directory's access-control
    // list is the other half, in `send::restrict_dir`.
    if r.id != id {
        return QueryReply::Unusable(format!(
            "it answers request {:?}, not the one that was asked",
            r.id
        ));
    }
    QueryReply::Answer(r)
}

/// Just enough of an answer to read its version, for the first of the two
/// parses in [`read_query_result`].
#[derive(serde::Deserialize)]
struct VersionProbe {
    version: u32,
}

/// What was found where a running node's answer would be.
///
/// THREE OUTCOMES, NOT TWO. `read_query_result` returned
/// `Option<QueryResultFile>`, so "nothing there yet" and "something there that
/// is not an answer to this question" were the same value -- and the caller
/// polled until its deadline either way, then reported a timeout. A forged or
/// mismatched answer was therefore indistinguishable from a slow node, and an
/// ACCEPTED one was indistinguishable from a real one.
#[derive(Debug)]
pub enum QueryReply {
    /// No answer file yet. Keep waiting.
    NotYet,
    /// A file is there and it is not this request's answer: unreadable, of
    /// another protocol version, or carrying another request's id. Never
    /// treated as an answer and never treated as silence.
    Unusable(String),
    /// An answer whose version and id are this request's.
    Answer(QueryResultFile),
}

impl QueryReply {
    /// The answer, if there is a usable one. For callers -- tests, mostly --
    /// that only need the happy path.
    pub fn answer(self) -> Option<QueryResultFile> {
        match self {
            QueryReply::Answer(r) => Some(r),
            _ => None,
        }
    }
}

/// Remove query `id`'s files: once its answer is read, or when the asker gives
/// up. Never follows a symlink: removing a link removes the link.
pub fn forget_query(data_dir: &Path, id: &str) {
    if !is_request_id(id) {
        return;
    }
    // NOTHING IS REMOVED FROM A NAMESPACE THAT CANNOT BE SHOWN TO BE THIS
    // ACCOUNT'S. Leaving the files is the safe direction: every read of them
    // goes through the verified reader, which refuses them, whereas a delete
    // addressed at a name that now resolves elsewhere removes somebody
    // else's file.
    let Ok(queue) = Queue::open(&query_dir(data_dir)) else {
        return;
    };
    for kind in ["request", "result"] {
        let _ = queue.remove(&leaf_for(id, kind));
    }
}

impl Node {
    /// Answer waiting status queries: at most [`QUERIES_PER_ROUND`], oldest
    /// first, then tidy up. Read-only towards the chain and the wallet. Called
    /// by the run loop every iteration; returns how many were answered.
    pub fn process_status_queries(&mut self, now_unix: u64) -> usize {
        let dir = query_dir(&self.config.data_dir);
        if !is_real_dir(&dir) {
            return 0;
        }
        // THE BOUNDARY IS TAKEN HERE TOO, AND IT WAS NOT BEFORE (cycle 17).
        // The send consumer established its queue before reading anything;
        // this one went straight to `fs::read_dir` on a name. The per-read
        // check inside `read_bounded_verified` meant an untrustworthy
        // directory could not produce an ANSWERABLE request -- but the
        // enumeration, the result write and the cleanup were all still
        // addressed at a name nothing had checked. A namespace that cannot be
        // established is not answered from: nothing is read and nothing is
        // written.
        let Ok(queue) = Queue::open(&dir) else {
            return 0;
        };
        let mut answered = 0;
        // A SCAN THAT FAILED ANSWERS NOTHING THIS ROUND, rather than reading
        // as "no queries are waiting". Nothing is signed on this path, so the
        // cost of the cycle-17 defect here was a round that silently did no
        // work; the shape is the same one and it is corrected the same way.
        let Ok(pending) = queue.ids_of_kind("request") else {
            return 0;
        };
        for id in pending.into_iter().take(QUERIES_PER_ROUND) {
            let result = self.answer_query(&queue, &id, now_unix);
            // An answer that cannot be written leaves the request for the next
            // round; one already written (a duplicate) means it was answered.
            match queue.publish(&leaf_for(&id, "result"), &result) {
                Ok(()) => answered += 1,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => continue,
            }
            let _ = queue.remove(&leaf_for(&id, "request"));
        }
        prune_query_dir(&queue);
        answered
    }

    /// The serialized answer to request `id`.
    fn answer_query(&self, queue: &Queue, id: &str, now: u64) -> Vec<u8> {
        let mut result = QueryResultFile {
            version: QUERY_VERSION,
            id: id.to_string(),
            status: None,
            transaction: None,
            wallet_address: None,
            payout_address: None,
            error: None,
            answered_unix: now,
        };
        match self.check_query(queue, id, now) {
            Ok(QuerySubject::Status) => match self.status() {
                Ok(s) => {
                    result.status = Some(StatusView::from(&s));
                    result.wallet_address = self.wallet.addresses().first().map(|a| a.encode());
                    result.payout_address = Some(self.payout.encode());
                }
                Err(e) => result.error = Some(format!("{e}")),
            },
            Ok(QuerySubject::Transaction { txid }) => match self.answer_transaction(&txid) {
                Ok(v) => result.transaction = Some(v),
                Err(why) => result.error = Some(why),
            },
            Err(why) => result.error = Some(why),
        }
        serde_json::to_vec_pretty(&result).unwrap_or_default()
    }

    /// What this node knows about `txid`, or why it cannot say.
    ///
    /// THE ORDER OF THE TWO LOOKUPS IS LOAD-BEARING. The mempool is checked
    /// first because that is the state `send` leaves a transaction in: it is
    /// admitted locally and offered to relay peers, and it is in no block yet.
    /// Checking the index first would report `NotFound` for a transaction this
    /// node is holding, which is the one answer most likely to be acted on
    /// wrongly.
    ///
    /// AND A NODE WITHOUT AN INDEX REFUSES RATHER THAN SAYING `NotFound`.
    /// `explorer` is an `Option`, so a node can run without one. "Not found"
    /// from a node that cannot look is indistinguishable from "mined
    /// nowhere", and a participant who has just sent coins would read it as
    /// their money having vanished. This is the same rule the `status` verb
    /// follows when it refuses to call an unknown state "running": a node
    /// that cannot answer says so.
    fn answer_transaction(&self, txid: &str) -> Result<TxView, String> {
        let raw = decode_txid(txid)?;
        let in_mempool = match self.mempool.lock() {
            Ok(m) => m.contains(&raw) || m.contains_orphan(&raw),
            Err(_) => return Err("this node's mempool could not be read".to_string()),
        };
        let Some(explorer) = self.explorer.as_ref() else {
            if in_mempool {
                // It is in the mempool, which needs no index, so that much can
                // still be said -- and it is the more useful half.
                return Ok(TxView {
                    txid: txid.to_string(),
                    state: TxState::InMempool,
                    height: None,
                    confirmations: None,
                    indexed_height: 0,
                });
            }
            return Err(
                "this node runs without a transaction index, so it cannot say whether a \
                 transaction was mined. NOTHING IS WRONG WITH THE TRANSACTION: this node \
                 simply has nowhere to look. Start the node with its explorer index enabled \
                 and ask again."
                    .to_string(),
            );
        };
        let indexed_height = explorer.tip_height();
        if in_mempool {
            return Ok(TxView {
                txid: txid.to_string(),
                state: TxState::InMempool,
                height: None,
                confirmations: None,
                indexed_height,
            });
        }
        match explorer.transaction(&raw) {
            Ok(record) => Ok(TxView {
                txid: txid.to_string(),
                state: TxState::Confirmed,
                height: Some(record.height),
                confirmations: Some(explorer.confirmations(&raw)),
                indexed_height,
            }),
            Err(_) => Ok(TxView {
                txid: txid.to_string(),
                state: TxState::NotFound,
                height: None,
                confirmations: None,
                indexed_height,
            }),
        }
    }

    /// The subject of request `id` when this node answers it; the reason when
    /// it does not.
    fn check_query(&self, queue: &Queue, id: &str, now: u64) -> Result<QuerySubject, String> {
        // THROUGH THE VERIFIED DIRECTORY, NOT A PATH (cycle 16, Priority 2).
        //
        // This was `read_bounded(&file_for(dir, id, "request"), ..)` -- a
        // pathname resolved afresh, through an object nothing had checked. The
        // asker's side of this channel was bound to a verified handle in cycle
        // 14 and the NODE'S side was left as it was, so the directory that the
        // reply is trusted from was not the directory the request was read
        // from. The directive's words are "eliminate legacy pathname-based
        // reads through unverified objects"; this was one of them.
        //
        // `Untrusted` is reported as its own refusal rather than folded into
        // the generic message, because "this account did not write it" is a
        // different fact from "it is not readable" and only one of the two is
        // alarming.
        let bytes = queue
            .read(&leaf_for(id, "request"), MAX_QUERY_REQUEST_BYTES)
            .map_err(|e| match e {
                ReadError::Untrusted => "the request is in this node's query directory but                      this account did not write it, so it is not this node's to answer"
                    .to_string(),
                _ => "the request is not a readable regular file of bounded size".to_string(),
            })?;
        // THE VERSION IS READ BEFORE THE REST, and that ordering is the whole
        // point of this two-step parse.
        //
        // `QueryRequestFile` gained a required `subject` in version 2, so a
        // version-1 request fails to deserialize ENTIRELY -- and the message
        // was "the request is not a valid query", which tells an operator with
        // an older CLI nothing about what is actually wrong. A test written
        // for this cycle asserted the version check would name both numbers;
        // it failed, because deserialization never got that far.
        //
        // So the version is taken from a shape that only has a version in it.
        // No `deny_unknown_fields` here, deliberately: this parse must succeed
        // for ANY version, including ones this build has never heard of, or it
        // cannot report the mismatch it exists to report.
        #[derive(Deserialize)]
        struct VersionOnly {
            version: u32,
        }
        let probe: VersionOnly = serde_json::from_slice(&bytes)
            .map_err(|_| "the request is not a valid query".to_string())?;
        if probe.version != QUERY_VERSION {
            return Err(format!(
                "the request has version {}, this node reads {QUERY_VERSION}",
                probe.version
            ));
        }
        let request: QueryRequestFile = serde_json::from_slice(&bytes)
            .map_err(|_| "the request is not a valid query".to_string())?;
        if request.version != QUERY_VERSION {
            return Err(format!(
                "the request has version {}, this node reads {QUERY_VERSION}",
                request.version
            ));
        }
        if request.id != id {
            return Err("the request's id does not match its file name".to_string());
        }
        if request.network != self.profile.id {
            return Err(format!(
                "the request is for network `{}`, this node runs `{}`",
                request.network, self.profile.id
            ));
        }
        if now.saturating_sub(request.created_unix) > QUERY_TTL_SECS {
            return Err("the request is older than the asker waits".to_string());
        }
        Ok(request.subject)
    }
}

/// A txid as 64 lowercase hex characters, or the reason it is not one.
///
/// CHECKED HERE AS WELL AS IN THE CLI. The CLI validates before the node is
/// asked, so an operator's typo costs nothing; this check is because a request
/// file can be written by anything that can write the query directory, and
/// this function's caller is inside a running node.
///
/// Uppercase is refused rather than accepted and lowered, for the same reason
/// the mainnet genesis verifier refuses an uppercase hash: two spellings of
/// one value are two things to compare, and a check that accepts both is a
/// check that has to be right twice.
fn decode_txid(txid: &str) -> Result<[u8; 32], String> {
    if txid.len() != 64 {
        return Err(format!(
            "a txid is 64 hex characters; this one is {}",
            txid.len()
        ));
    }
    if !txid
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("a txid is 64 LOWERCASE hex characters (0-9, a-f)".to_string());
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&txid[i * 2..i * 2 + 2], 16)
            .map_err(|_| "a txid is 64 lowercase hex characters (0-9, a-f)".to_string())?;
    }
    Ok(out)
}

/// Remove results nobody collected and temporary files left by a crash.
fn prune_query_dir(queue: &Queue) {
    queue.drop_aged(|name| {
        let (stem, keep) = match name.strip_suffix(".tmp") {
            Some(stem) => (stem, STALE_TMP_SECS),
            None => (name, RESULT_KEEP_SECS),
        };
        // THE STAGING NAMES THIS BUILD WRITES ARE TEMPORARIES TOO. They are
        // not `<id>.<kind>.tmp` -- two producers staging the same id used to
        // meet on that name -- so a sweep that only knew the old shape would
        // leave every crashed publication behind for ever.
        let ours = (name.starts_with(STAGING_PREFIX) && name.ends_with(".tmp"))
            || stem.split_once('.').is_some_and(|(id, kind)| {
                is_request_id(id)
                    && (kind == "result" || (keep == STALE_TMP_SECS && kind == "request"))
            });
        ours.then(|| Duration::from_secs(keep))
    });
}
