//! P2P: local block sync and transaction relay between nodes over TCP.
//!
//! Protocol: newline-delimited JSON messages on a plain TCP stream.
//! A client asks `{"type":"get_tip"}`, `{"type":"get_blocks",...}` or
//! `{"type":"submit_tx",...}`; the server answers `{"type":"tip",...}`,
//! `{"type":"blocks",...}`, `{"type":"tx_accepted",...}` or
//! `{"type":"tx_rejected",...}`.
//!
//! Sync is pull-based: the client compares the peer's tip height with its
//! own, requests the missing range in batches, and appends it with
//! [`Chain::apply_blocks`] - so every synced block passes full validation.
//! Relayed transactions go through the peer's full [`Mempool::add_tx`]
//! validation, so a peer cannot be used to bypass any admission rule.
//!
//! Fresh blocks and transactions also propagate immediately by gossip: a node
//! announces `inv` (type + hash) to its peers, each peer requests only the
//! items it is missing with `get_data`, and the announcer answers with `data`.
//! Received data is validated through [`Chain::submit_block`] /
//! [`Mempool::add_tx`], re-announced onward, and de-duplicated against a
//! recently-seen inventory cache so gossip cannot loop.
//!
//! Peer announcement makes the network bidirectional: after booting from a
//! peer, a node sends `announce_peer` with its own listen address, and the
//! boot peer records it in its [`PeerBook`] (validated, deduplicated, and
//! never its own address).

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::chain::{Chain, ChainError};
use crate::mempool::Mempool;
use crate::network::NetworkIdentity;
use crate::types::{Block, Header, MerkleProof, Tx};

/// How many blocks a syncing client requests per round trip.
pub const SYNC_BATCH: usize = 100;

/// File name of the persisted peer list inside the data directory.
pub const PEERS_FILE: &str = "peers.json";

/// Default misbehavior score at which a peer is temporarily banned.
pub const DEFAULT_BAN_THRESHOLD: u32 = 100;

/// Default temporary-ban duration in seconds (one hour).
pub const DEFAULT_BAN_DURATION_SECS: u64 = 3_600;

/// Default cap on simultaneous inbound P2P connections. Sized for a consumer
/// beta node: comfortably above the handful of peers a small private network
/// needs, while bounding the thread/socket/RSS footprint a flood can force.
pub const DEFAULT_MAX_INBOUND: usize = 128;

/// Default cap on simultaneous inbound P2P connections from a single remote IP,
/// so one host cannot consume the whole inbound allowance (connection-slot
/// exhaustion). Hitting it closes the excess connection but is *not* a ban.
pub const DEFAULT_MAX_INBOUND_PER_IP: usize = 8;

/// Current unix time in whole seconds (0 if the clock predates the epoch).
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A kind of peer misbehavior. Each kind carries a point weight; a peer whose
/// accumulated score reaches the ban threshold is temporarily banned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Misbehavior {
    /// The peer failed the network-identity handshake (wrong network,
    /// protocol version, or genesis).
    BadIdentity,
    /// The peer served a block that failed chain validation.
    InvalidBlock,
    /// The peer submitted / relayed a transaction the mempool rejected.
    InvalidTx,
    /// The peer answered a mempool request with the wrong message.
    BadMempoolSync,
    /// The peer sent an unexpected or unparseable protocol message.
    MalformedMessage,
    /// Connecting to or talking with the peer failed at the socket level.
    ConnectionError,
}

impl Misbehavior {
    /// Score points this misbehavior adds. An invalid block is an unambiguous
    /// protocol break and alone reaches the default threshold; lighter
    /// offenses need to repeat.
    pub fn points(self) -> u32 {
        match self {
            Misbehavior::BadIdentity => 50,
            Misbehavior::InvalidBlock => 100,
            Misbehavior::InvalidTx => 34,
            Misbehavior::BadMempoolSync => 34,
            Misbehavior::MalformedMessage => 20,
            Misbehavior::ConnectionError => 10,
        }
    }

    /// A short, stable label for logging and RPC.
    pub fn label(self) -> &'static str {
        match self {
            Misbehavior::BadIdentity => "bad_identity",
            Misbehavior::InvalidBlock => "invalid_block",
            Misbehavior::InvalidTx => "invalid_tx",
            Misbehavior::BadMempoolSync => "bad_mempool_sync",
            Misbehavior::MalformedMessage => "malformed_message",
            Misbehavior::ConnectionError => "connection_error",
        }
    }

    /// Classify a failed outbound sync into the misbehavior it represents,
    /// so the caller can score the peer it was talking to.
    pub fn from_sync_error(err: &P2pError) -> Self {
        match err {
            P2pError::IdentityMismatch(_) => Misbehavior::BadIdentity,
            P2pError::Chain(_) => Misbehavior::InvalidBlock,
            P2pError::BadMempool(_) => Misbehavior::BadMempoolSync,
            P2pError::Protocol(_) => Misbehavior::MalformedMessage,
            P2pError::Io(_) => Misbehavior::ConnectionError,
            P2pError::Rejected(_) => Misbehavior::MalformedMessage,
        }
    }
}

/// A peer's reputation: accumulated misbehavior score and, if banned, the
/// unix time the ban lifts. Kept in memory only - reputation is runtime
/// state, separate from the persisted address list.
#[derive(Debug, Clone, Default)]
struct PeerRep {
    score: u32,
    banned_until: Option<u64>,
}

/// A snapshot of a peer's status for RPC, the explorer, and the CLI.
#[derive(Debug, Clone)]
pub struct PeerStatus {
    pub address: String,
    pub score: u32,
    /// `Some(unix_secs)` while the peer is banned, else `None`.
    pub banned_until: Option<u64>,
}

/// Known peers (persisted as a JSON array of "host:port" strings at
/// `data_dir/peers.json`) plus in-memory misbehavior reputation and bans.
#[derive(Debug)]
pub struct PeerBook {
    peers: Vec<String>,
    reputation: HashMap<String, PeerRep>,
    path: PathBuf,
    ban_threshold: u32,
    ban_duration_secs: u64,
}

impl PeerBook {
    /// Load the peer list from `data_dir/peers.json`; a missing file means
    /// an empty book. The data directory is created if needed.
    pub fn load(data_dir: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        let path = data_dir.join(PEERS_FILE);
        let peers = if path.exists() {
            let contents = std::fs::read_to_string(&path)?;
            serde_json::from_str(&contents)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?
        } else {
            Vec::new()
        };
        Ok(PeerBook {
            peers,
            reputation: HashMap::new(),
            path,
            ban_threshold: DEFAULT_BAN_THRESHOLD,
            ban_duration_secs: DEFAULT_BAN_DURATION_SECS,
        })
    }

    /// Set the ban policy (score threshold and ban duration). The node calls
    /// this after loading with its configured values; the defaults otherwise.
    pub fn set_ban_policy(&mut self, threshold: u32, duration_secs: u64) {
        self.ban_threshold = threshold;
        self.ban_duration_secs = duration_secs;
    }

    fn save(&self) -> io::Result<()> {
        let json = serde_json::to_string_pretty(&self.peers).expect("strings always serialize");
        std::fs::write(&self.path, json + "\n")
    }

    /// All known peer addresses, in insertion order.
    pub fn list(&self) -> &[String] {
        &self.peers
    }

    /// Number of known peers.
    pub fn len(&self) -> usize {
        self.peers.len()
    }

    /// True if no peers are known.
    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    /// Add a peer address and persist the book. Returns `Ok(false)` if the
    /// peer was already known, `Err` for a malformed address or save failure.
    pub fn add(&mut self, addr: &str) -> Result<bool, String> {
        let addr = addr.trim();
        if !valid_peer_addr(addr) {
            return Err(format!("invalid peer address: {addr} (expected host:port)"));
        }
        if self.peers.iter().any(|p| p == addr) {
            return Ok(false);
        }
        self.peers.push(addr.to_string());
        self.save()
            .map_err(|err| format!("failed to save peers.json: {err}"))?;
        Ok(true)
    }

    /// Remove a peer address and persist the book. Returns `Ok(false)` if
    /// the peer was not in the book.
    pub fn remove(&mut self, addr: &str) -> Result<bool, String> {
        let addr = addr.trim();
        let before = self.peers.len();
        self.peers.retain(|p| p != addr);
        if self.peers.len() == before {
            return Ok(false);
        }
        self.save()
            .map_err(|err| format!("failed to save peers.json: {err}"))?;
        Ok(true)
    }

    /// Record a misbehavior event against `addr`, adding its points to the
    /// peer's score. If the score reaches the ban threshold the peer is
    /// temporarily banned. Returns whether the peer is banned as a result.
    /// A lapsed ban is cleared first, giving the peer a clean slate.
    pub fn record_misbehavior(&mut self, addr: &str, event: Misbehavior) -> bool {
        let now = now_secs();
        let (threshold, duration) = (self.ban_threshold, self.ban_duration_secs);
        let rep = self.reputation.entry(addr.to_string()).or_default();
        if let Some(until) = rep.banned_until {
            if now >= until {
                rep.score = 0;
                rep.banned_until = None;
            }
        }
        rep.score = rep.score.saturating_add(event.points());
        if rep.score >= threshold {
            rep.banned_until = Some(now.saturating_add(duration));
            true
        } else {
            false
        }
    }

    /// Manually ban `addr` for the configured duration, forcing its score to
    /// at least the threshold.
    pub fn ban(&mut self, addr: &str) {
        let now = now_secs();
        let (threshold, duration) = (self.ban_threshold, self.ban_duration_secs);
        let rep = self.reputation.entry(addr.to_string()).or_default();
        rep.score = rep.score.max(threshold);
        rep.banned_until = Some(now.saturating_add(duration));
    }

    /// Manually lift any ban on `addr` and reset its score.
    pub fn unban(&mut self, addr: &str) {
        if let Some(rep) = self.reputation.get_mut(addr) {
            rep.score = 0;
            rep.banned_until = None;
        }
    }

    /// Whether `addr` is banned at time `now` (unix seconds).
    fn banned_at(&self, addr: &str, now: u64) -> bool {
        self.reputation
            .get(addr)
            .and_then(|rep| rep.banned_until)
            .is_some_and(|until| now < until)
    }

    /// Whether `addr` is currently banned.
    pub fn is_banned(&self, addr: &str) -> bool {
        self.banned_at(addr, now_secs())
    }

    /// The current misbehavior score of `addr` (0 if never seen).
    pub fn score(&self, addr: &str) -> u32 {
        self.reputation.get(addr).map(|rep| rep.score).unwrap_or(0)
    }

    /// The unix time `addr`'s ban lifts, or `None` if it is not banned.
    pub fn banned_until(&self, addr: &str) -> Option<u64> {
        let now = now_secs();
        self.reputation
            .get(addr)
            .and_then(|rep| rep.banned_until)
            .filter(|&until| now < until)
    }

    /// Status of every known peer (and any address that has a reputation),
    /// for RPC, the explorer, and the CLI.
    pub fn statuses(&self) -> Vec<PeerStatus> {
        let now = now_secs();
        let mut addrs: Vec<String> = self.peers.clone();
        for addr in self.reputation.keys() {
            if !addrs.iter().any(|a| a == addr) {
                addrs.push(addr.clone());
            }
        }
        addrs
            .into_iter()
            .map(|address| {
                let rep = self.reputation.get(&address);
                let score = rep.map(|r| r.score).unwrap_or(0);
                let banned_until = rep
                    .and_then(|r| r.banned_until)
                    .filter(|&until| now < until);
                PeerStatus {
                    address,
                    score,
                    banned_until,
                }
            })
            .collect()
    }
}

/// True if `addr` is a well-formed peer address: `host:port` with a nonzero
/// port. This is the single source of truth for peer-address syntax — the node
/// reuses it to validate configured seeds/peers before startup, so a config
/// check can never reject an address that [`PeerBook::add`] would accept.
pub fn valid_peer_addr(addr: &str) -> bool {
    match addr.rsplit_once(':') {
        Some((host, port)) => !host.is_empty() && port.parse::<u16>().is_ok_and(|p| p != 0),
        None => false,
    }
}

/// Upper bound on blocks served per request, whatever the client asks for.
pub const MAX_SERVED_BATCH: usize = 500;

/// Byte budget for one served batch, leaving headroom under
/// [`MAX_MESSAGE_BYTES`] for the JSON envelope and the newline terminator.
const SERVED_BATCH_BUDGET_BYTES: usize = MAX_MESSAGE_BYTES - 64 * 1024;

/// Shorten a batch so the encoded message cannot exceed what the peer's reader
/// will accept (Phase 82 finding B-2).
///
/// `send` applies no size limit of its own, while `recv` refuses any line over
/// [`MAX_MESSAGE_BYTES`], so a node could otherwise emit a `Blocks` response
/// that every peer is obliged to reject — `MAX_SERVED_BATCH` is a *count*, and
/// 500 blocks averaging more than ~134 KiB exceed the cap. Serving fewer blocks
/// is always valid: the requester simply asks again from the next height.
///
/// At least one block is always returned, even if that single block is over
/// budget, so a legitimate request can never be answered with an empty batch
/// that would stall a syncing peer. A block that large cannot be stored by this
/// node in the first place — see `Chain::MAX_OPERATIONAL_BLOCK_BYTES`.
fn fit_to_message_budget(blocks: Vec<Block>) -> Vec<Block> {
    let mut used = 0usize;
    let mut kept = 0usize;
    for b in &blocks {
        let size = serde_json::to_vec(b).map(|v| v.len()).unwrap_or(0) + 2;
        if kept > 0 && used + size > SERVED_BATCH_BUDGET_BYTES {
            break;
        }
        used += size;
        kept += 1;
    }
    if kept < blocks.len() {
        crate::metrics::inc(&crate::metrics::BATCHES_TRIMMED_FOR_SIZE);
        crate::logging::debug(&format!(
            "trimmed a served batch from {} to {kept} block(s) to stay within the \
             {SERVED_BATCH_BUDGET_BYTES}-byte message budget",
            blocks.len()
        ));
        let mut out = blocks;
        out.truncate(kept);
        return out;
    }
    blocks
}

/// Hard cap on a single newline-delimited message, in bytes. Without this a
/// peer could send an endless line and force unbounded allocation (a
/// memory-exhaustion DoS). 64 MiB comfortably fits the largest legitimate
/// message — a batch of full blocks (`SYNC_BATCH` blocks, each up to
/// `DEFAULT_MAX_BLOCK_TXS` transactions) — while bounding a hostile peer's
/// per-message footprint. Exceeding it is scored as a malformed message.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// Read/write timeout for client connections.
const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// How many recently-seen inventory hashes to remember, to damp gossip
/// rebroadcast loops.
const SEEN_INVENTORY_CAP: usize = 4_096;

/// An advertised inventory item: the type and hash of a block or transaction
/// a peer has, offered so others can request only what they are missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvItem {
    Block(String),
    Tx(String),
}

impl InvItem {
    /// The item's hash (block hash or txid).
    pub fn hash(&self) -> &str {
        match self {
            InvItem::Block(hash) | InvItem::Tx(hash) => hash,
        }
    }
}

/// The full payload for a requested inventory item.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvData {
    Block(Block),
    Tx(Tx),
}

/// A bounded set of recently-seen inventory hashes (FIFO eviction). Used to
/// avoid re-requesting and re-broadcasting the same block/tx repeatedly, so
/// gossip cannot loop forever.
#[derive(Debug, Default)]
pub struct SeenInventory {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl SeenInventory {
    /// Record `hash` as seen. Returns `true` if it was newly inserted,
    /// `false` if it was already present.
    pub fn mark(&mut self, hash: &str) -> bool {
        if self.set.contains(hash) {
            return false;
        }
        self.set.insert(hash.to_string());
        self.order.push_back(hash.to_string());
        if self.order.len() > SEEN_INVENTORY_CAP {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        true
    }

    /// Whether `hash` was seen recently.
    pub fn contains(&self, hash: &str) -> bool {
        self.set.contains(hash)
    }
}

/// Wire messages, JSON-encoded one per line.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    /// Client -> server: what is your tip height?
    GetTip,
    /// Server -> client: my tip height and cumulative chain work (decimal
    /// string, since the u128 value does not fit safely in a JSON number).
    Tip { height: u64, work: String },
    /// Client -> server: send blocks starting at this height.
    GetBlocks { start_height: u64, limit: usize },
    /// Server -> client: the requested blocks, in order.
    Blocks { blocks: Vec<Block> },
    /// Client -> server: send headers starting at this height.
    GetHeaders { start_height: u64, limit: usize },
    /// Server -> client: the requested headers, in order.
    Headers { headers: Vec<Header> },
    /// Client -> server: send the full block with this hash.
    GetBlock { hash: String },
    /// Server -> client: the requested block, or `None` if unknown.
    Block { block: Option<Block> },
    /// Client -> server: a Merkle proof for this transaction (SPV).
    GetTxProof { txid: String },
    /// Server -> client: the proof, or `None` if the tx is not confirmed.
    TxProof { proof: Option<MerkleProof> },
    /// Client -> server: send all pending mempool transactions.
    GetMempool,
    /// Server -> client: the peer's current pending transactions.
    Mempool { txs: Vec<Tx> },
    /// Client -> server: "I have these blocks/txs" (inventory announcement).
    /// `from` is the announcer's self-reported listen address, used for ban
    /// enforcement and misbehavior scoring.
    Inv {
        #[serde(default)]
        from: Option<String>,
        items: Vec<InvItem>,
    },
    /// Server -> client: "send me the full data for these items" (only the
    /// subset the receiver was actually missing).
    GetData { items: Vec<InvItem> },
    /// Client -> server: the requested full blocks/transactions.
    Data { items: Vec<InvData> },
    /// Server -> client: how many of the delivered items were newly accepted.
    DataAck { accepted: usize },
    /// Client -> server: a signed transaction for the peer's mempool. `from`
    /// is the sender's self-reported listen address, used for ban enforcement
    /// and misbehavior scoring; omitted by anonymous relayers.
    SubmitTx {
        tx: Tx,
        #[serde(default)]
        from: Option<String>,
    },
    /// Server -> client: the transaction entered the peer's mempool.
    TxAccepted { txid: String },
    /// Server -> client: the transaction was rejected, with the reason.
    TxRejected { txid: String, reason: String },
    /// Client -> server: "I am reachable at this host:port" - sent after a
    /// successful boot sync so the boot peer learns about the new node.
    AnnouncePeer { addr: String },
    /// Server -> client: whether the announced address was newly registered
    /// (false for duplicates, invalid addresses, and the peer's own address).
    AnnounceAck { registered: bool },
    /// Client -> server: what network are you on? (handshake)
    GetIdentity,
    /// Server -> client: my network identity (protocol version and supported
    /// range, chain id, magic, genesis hash).
    Identity { identity: NetworkIdentity },
}

/// Errors produced by P2P operations.
#[derive(Debug)]
pub enum P2pError {
    /// Connecting, reading, or writing failed.
    Io(io::Error),
    /// The peer sent something that is not part of the protocol.
    Protocol(String),
    /// A received block failed chain validation.
    Chain(ChainError),
    /// The peer rejected a relayed transaction, with its reason.
    Rejected(String),
    /// The peer is on a different network or genesis, or shares no protocol
    /// version with us.
    IdentityMismatch(String),
    /// The peer answered a mempool request with the wrong message.
    BadMempool(String),
}

impl fmt::Display for P2pError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            P2pError::Io(err) => write!(f, "network error: {err}"),
            P2pError::Protocol(msg) => write!(f, "protocol error: {msg}"),
            P2pError::Chain(err) => write!(f, "peer sent an invalid block: {err}"),
            P2pError::Rejected(reason) => write!(f, "peer rejected transaction: {reason}"),
            P2pError::IdentityMismatch(msg) => write!(f, "network identity mismatch: {msg}"),
            P2pError::BadMempool(msg) => write!(f, "bad mempool response: {msg}"),
        }
    }
}

impl std::error::Error for P2pError {}

impl From<io::Error> for P2pError {
    fn from(err: io::Error) -> Self {
        P2pError::Io(err)
    }
}

/// Check a peer's handshake identity against ours and choose the protocol
/// version to speak. Chain id, network magic, and genesis hash must match
/// exactly; each side's supported range must be well formed (`min <= max`);
/// and the two ranges must overlap. Returns the highest version both support.
fn negotiate_protocol(local: &NetworkIdentity, remote: &NetworkIdentity) -> Result<u32, P2pError> {
    if remote.chain_id != local.chain_id
        || remote.network_magic != local.network_magic
        || remote.genesis_hash != local.genesis_hash
    {
        return Err(P2pError::IdentityMismatch(format!(
            "peer is {} (magic {:#010x}, genesis {}); we are {} (magic {:#010x}, genesis {})",
            remote.chain_id,
            remote.network_magic,
            short_hash(&remote.genesis_hash),
            local.chain_id,
            local.network_magic,
            short_hash(&local.genesis_hash),
        )));
    }
    let (local_min, local_max) = (local.min_supported_protocol, local.max_supported_protocol);
    let (remote_min, remote_max) = (remote.min_supported_protocol, remote.max_supported_protocol);
    if local_min > local_max {
        return Err(P2pError::IdentityMismatch(format!(
            "our supported protocol range {local_min}..={local_max} is malformed"
        )));
    }
    if remote_min > remote_max {
        return Err(P2pError::IdentityMismatch(format!(
            "peer advertised a malformed protocol range {remote_min}..={remote_max}"
        )));
    }
    let overlap_min = local_min.max(remote_min);
    let overlap_max = local_max.min(remote_max);
    if overlap_min > overlap_max {
        return Err(P2pError::IdentityMismatch(format!(
            "protocol range mismatch: peer supports {remote_min}..={remote_max}, \
             we support {local_min}..={local_max}"
        )));
    }
    Ok(overlap_max)
}

/// First 12 characters of a hash, for compact mismatch messages.
fn short_hash(hash: &str) -> String {
    hash.chars().take(12).collect()
}

fn send(writer: &mut impl Write, msg: &Message) -> Result<(), P2pError> {
    let mut json = serde_json::to_string(msg).map_err(|err| P2pError::Protocol(err.to_string()))?;
    json.push('\n');
    writer.write_all(json.as_bytes())?;
    writer.flush()?;
    crate::metrics::add(&crate::metrics::NET_BYTES_OUT, json.len() as u64);
    Ok(())
}

/// Read one newline-delimited message, refusing any line longer than `max`
/// bytes so a hostile peer cannot force unbounded allocation. Returns `None`
/// at end of stream. Copies in buffered chunks and stops the moment the cap is
/// crossed — it never buffers more than `max` (+ one fill) bytes.
fn read_line_capped(reader: &mut impl BufRead, max: usize) -> Result<Option<String>, P2pError> {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let mut found_newline = false;
        let consumed;
        {
            let available = reader.fill_buf().map_err(P2pError::Io)?;
            if available.is_empty() {
                break; // EOF
            }
            match available.iter().position(|&b| b == b'\n') {
                Some(pos) => {
                    if buf.len() + pos > max {
                        return Err(P2pError::Protocol(format!(
                            "message exceeds the {max}-byte limit"
                        )));
                    }
                    buf.extend_from_slice(&available[..pos]);
                    consumed = pos + 1; // discard the newline
                    found_newline = true;
                }
                None => {
                    if buf.len() + available.len() > max {
                        return Err(P2pError::Protocol(format!(
                            "message exceeds the {max}-byte limit"
                        )));
                    }
                    buf.extend_from_slice(available);
                    consumed = available.len();
                }
            }
        }
        reader.consume(consumed);
        if found_newline {
            let line = String::from_utf8(buf)
                .map_err(|_| P2pError::Protocol("message is not valid UTF-8".into()))?;
            return Ok(Some(line));
        }
    }
    if buf.is_empty() {
        Ok(None)
    } else {
        // Trailing line with no final newline (peer closed after sending it).
        String::from_utf8(buf)
            .map(Some)
            .map_err(|_| P2pError::Protocol("message is not valid UTF-8".into()))
    }
}

fn recv(reader: &mut impl BufRead) -> Result<Message, P2pError> {
    match read_line_capped(reader, MAX_MESSAGE_BYTES)? {
        None => Err(P2pError::Protocol("peer closed the connection".into())),
        Some(line) => {
            crate::metrics::add(&crate::metrics::NET_BYTES_IN, line.len() as u64 + 1);
            serde_json::from_str(&line)
                .map_err(|err| P2pError::Protocol(format!("bad message: {err}")))
        }
    }
}

/// Fuzz hook (Phase 52): drive the real message framing + parsing over
/// arbitrary bytes, proving it never panics and honours the size cap. Returns
/// how many messages parsed. Not used in production code paths.
#[doc(hidden)]
pub fn fuzz_frames(data: &[u8]) -> usize {
    use std::io::Cursor;
    let mut reader = BufReader::new(Cursor::new(data));
    let mut parsed = 0usize;
    // Bounded so a stream of tiny lines cannot spin forever.
    for _ in 0..10_000 {
        match recv(&mut reader) {
            Ok(_) => parsed += 1,
            Err(_) => break,
        }
    }
    parsed
}

/// Whether the node already holds the block/tx an inventory item refers to.
fn have_item(chain: &Mutex<Chain>, mempool: &Mutex<Mempool>, item: &InvItem) -> bool {
    match item {
        InvItem::Block(hash) => chain.lock().unwrap().has_block(hash),
        // Locks are taken sequentially (chain, then mempool) - never held
        // together - so this respects the global chain-before-mempool order.
        InvItem::Tx(hash) => {
            chain.lock().unwrap().tx_location(hash).is_some()
                || mempool.lock().unwrap().contains(hash)
        }
    }
}

/// Look up the full payloads for the requested inventory items from the local
/// chain (blocks) and mempool (pending txs). Items we cannot serve are simply
/// omitted.
fn collect_data(items: &[InvItem], chain: &Mutex<Chain>, mempool: &Mutex<Mempool>) -> Vec<InvData> {
    let mut out = Vec::new();
    for item in items {
        match item {
            InvItem::Block(hash) => {
                if let Some(block) = chain.lock().unwrap().block_by_hash(hash) {
                    out.push(InvData::Block(block));
                }
            }
            InvItem::Tx(hash) => {
                if let Some(tx) = mempool.lock().unwrap().get(hash).cloned() {
                    out.push(InvData::Tx(tx));
                }
            }
        }
    }
    out
}

/// Outcome of feeding a gossiped block to the chain.
enum GossipedBlock {
    /// Connected to the active chain (worth re-announcing).
    Connected,
    /// Valid but stored as a side/orphan block (not re-announced here).
    Stored,
    /// Failed validation (the sender is scored for it).
    Invalid,
}

/// Caps on how many peers may be connected at once. Inbound connections are
/// bounded so a flood cannot spawn unbounded threads/sockets (audit finding
/// M-1); outbound connections are governed separately (counted, not capped by
/// these values).
#[derive(Debug, Clone, Copy)]
pub struct ConnLimits {
    /// Maximum simultaneous inbound connections across all peers.
    pub max_inbound: usize,
    /// Maximum simultaneous inbound connections from any single remote IP.
    pub max_inbound_per_ip: usize,
}

impl Default for ConnLimits {
    fn default() -> Self {
        ConnLimits {
            max_inbound: DEFAULT_MAX_INBOUND,
            max_inbound_per_ip: DEFAULT_MAX_INBOUND_PER_IP,
        }
    }
}

impl ConnLimits {
    /// Reject nonsensical limits with a clear, operator-facing message: both
    /// caps must be nonzero, and a per-IP cap above the total is meaningless.
    pub fn validate(&self) -> Result<(), String> {
        if self.max_inbound == 0 {
            return Err("max inbound connections must be at least 1".to_string());
        }
        if self.max_inbound_per_ip == 0 {
            return Err("max inbound connections per IP must be at least 1".to_string());
        }
        if self.max_inbound_per_ip > self.max_inbound {
            return Err(format!(
                "max inbound connections per IP ({}) cannot exceed the total inbound cap ({})",
                self.max_inbound_per_ip, self.max_inbound
            ));
        }
        Ok(())
    }
}

/// A privacy-safe aggregate view of the inbound/outbound connection accounting,
/// for `/metrics` and `/health`. Deliberately carries no peer addresses — only
/// counts — so diagnostics never expose who is connected.
#[derive(Debug, Clone, Copy)]
pub struct ConnSnapshot {
    pub inbound_current: usize,
    pub inbound_peak: usize,
    pub inbound_rejected: u64,
    pub outbound_current: usize,
    /// Distinct remote IPs currently holding at least one inbound slot.
    pub distinct_inbound_ips: usize,
    /// The largest number of inbound slots any single IP currently holds.
    pub max_inbound_per_ip_current: usize,
    pub max_inbound: usize,
    pub max_inbound_per_ip: usize,
}

/// Mutable inbound accounting behind a single lock.
#[derive(Debug, Default)]
struct ConnCounts {
    inbound_current: usize,
    inbound_peak: usize,
    inbound_rejected: u64,
    per_ip: HashMap<IpAddr, usize>,
}

/// Enforces and accounts for inbound connection limits. One per listener; the
/// accept loop consults it before deciding whether to serve a new connection.
#[derive(Debug)]
pub struct ConnTracker {
    limits: ConnLimits,
    counts: Mutex<ConnCounts>,
}

impl ConnTracker {
    pub fn new(limits: ConnLimits) -> Self {
        ConnTracker {
            limits,
            counts: Mutex::new(ConnCounts::default()),
        }
    }

    /// Try to reserve one inbound slot for `ip`. Returns an [`InboundGuard`]
    /// that releases the slot on drop, or `None` when a cap (total or per-IP)
    /// is already reached — in which case the attempt is counted as rejected.
    fn try_admit(self: &Arc<Self>, ip: IpAddr) -> Option<InboundGuard> {
        let mut c = self.counts.lock().unwrap();
        if c.inbound_current >= self.limits.max_inbound {
            c.inbound_rejected += 1;
            return None;
        }
        if c.per_ip.get(&ip).copied().unwrap_or(0) >= self.limits.max_inbound_per_ip {
            c.inbound_rejected += 1;
            return None;
        }
        c.inbound_current += 1;
        *c.per_ip.entry(ip).or_insert(0) += 1;
        if c.inbound_current > c.inbound_peak {
            c.inbound_peak = c.inbound_current;
        }
        Some(InboundGuard {
            tracker: Arc::clone(self),
            ip,
        })
    }

    /// Release one inbound slot for `ip`. Idempotent-safe via saturating math so
    /// a double release (which the guard prevents) can never underflow.
    fn release(&self, ip: IpAddr) {
        let mut c = self.counts.lock().unwrap();
        c.inbound_current = c.inbound_current.saturating_sub(1);
        if let Some(n) = c.per_ip.get_mut(&ip) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                c.per_ip.remove(&ip);
            }
        }
    }

    /// A privacy-safe aggregate snapshot for diagnostics.
    pub fn snapshot(&self) -> ConnSnapshot {
        let c = self.counts.lock().unwrap();
        ConnSnapshot {
            inbound_current: c.inbound_current,
            inbound_peak: c.inbound_peak,
            inbound_rejected: c.inbound_rejected,
            outbound_current: outbound_current(),
            distinct_inbound_ips: c.per_ip.len(),
            max_inbound_per_ip_current: c.per_ip.values().copied().max().unwrap_or(0),
            max_inbound: self.limits.max_inbound,
            max_inbound_per_ip: self.limits.max_inbound_per_ip,
        }
    }
}

/// Holds one inbound connection slot. Dropping it — on normal return, an early
/// `return` from a rejected handshake or malformed message, a timeout, *or a
/// panic while serving* (the worker thread unwinds) — releases the slot and the
/// per-IP count. RAII guarantees the release cannot be skipped on any path.
pub struct InboundGuard {
    tracker: Arc<ConnTracker>,
    ip: IpAddr,
}

impl Drop for InboundGuard {
    fn drop(&mut self) {
        self.tracker.release(self.ip);
    }
}

/// Process-wide count of in-flight outbound dials. Outbound connections are
/// short-lived request/response exchanges; each is counted for its lifetime by
/// an [`OutboundGuard`] so `/metrics` can report concurrency without a cap.
static OUTBOUND_CURRENT: AtomicUsize = AtomicUsize::new(0);

fn outbound_current() -> usize {
    OUTBOUND_CURRENT.load(Ordering::Relaxed)
}

/// Counts one outbound dial for its lifetime; decrements on drop (including on
/// panic/unwind), so the gauge cannot leak.
struct OutboundGuard;

impl OutboundGuard {
    fn new() -> Self {
        OUTBOUND_CURRENT.fetch_add(1, Ordering::Relaxed);
        OutboundGuard
    }
}

impl Drop for OutboundGuard {
    fn drop(&mut self) {
        OUTBOUND_CURRENT.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Dial an outbound peer with the standard read/write timeouts, counting it
/// against the outbound gauge for the lifetime of the returned guard. Callers
/// must keep the guard alive for the duration of the exchange.
fn dial(addr: &str) -> io::Result<(TcpStream, OutboundGuard)> {
    let stream = TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok((stream, OutboundGuard::new()))
}

/// Normalize a remote IP so per-IP accounting treats IPv4 and its IPv4-mapped
/// IPv6 form (`::ffff:a.b.c.d`) as the same host.
fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
        v4 => v4,
    }
}

/// The listener's inbound connection tracker, registered so `/metrics` and
/// `/health` can read privacy-safe aggregates without threading it through
/// every call site. A node has one listener, so last-writer-wins is correct;
/// tests that assert exact counts use a [`ConnTracker`] directly.
static CONN_TRACKER: Mutex<Option<Arc<ConnTracker>>> = Mutex::new(None);

fn register_conn_tracker(tracker: &Arc<ConnTracker>) {
    *CONN_TRACKER.lock().unwrap() = Some(Arc::clone(tracker));
}

/// A privacy-safe snapshot of the node's inbound/outbound connection counts, or
/// `None` if no P2P listener has started in this process.
pub fn conn_tracker_snapshot() -> Option<ConnSnapshot> {
    CONN_TRACKER.lock().unwrap().as_ref().map(|t| t.snapshot())
}

/// Start a listener on `127.0.0.1:port` with the default connection limits.
/// See [`start_server_with_limits`].
pub fn start_server(
    port: u16,
    chain: Arc<Mutex<Chain>>,
    mempool: Arc<Mutex<Mempool>>,
    peers: Arc<Mutex<PeerBook>>,
) -> io::Result<SocketAddr> {
    start_server_with_limits(port, chain, mempool, peers, ConnLimits::default())
}

/// Start a listener on `127.0.0.1:port` serving tip/block requests,
/// transaction relay, and peer announcements against the shared node state.
/// Port 0 lets the OS pick one. Returns the bound address; the accept loop
/// runs on a background thread for the life of the process.
///
/// Inbound connections are bounded by `limits`: when the total or per-IP cap is
/// reached the excess connection is closed immediately **without** spawning a
/// worker thread (audit finding M-1). Hitting a cap is not misbehavior and does
/// not ban the peer.
pub fn start_server_with_limits(
    port: u16,
    chain: Arc<Mutex<Chain>>,
    mempool: Arc<Mutex<Mempool>>,
    peers: Arc<Mutex<PeerBook>>,
    limits: ConnLimits,
) -> io::Result<SocketAddr> {
    limits
        .validate()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let addr = listener.local_addr()?;
    // Node-wide inventory memory, shared by every connection, so gossip
    // dedupes across peers and cannot loop.
    let seen = Arc::new(Mutex::new(SeenInventory::default()));
    let tracker = Arc::new(ConnTracker::new(limits));
    register_conn_tracker(&tracker);
    thread::spawn(move || {
        let self_addr = addr.to_string();
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            // Identify the peer before committing any resources. A socket whose
            // peer address is unreadable is dropped without accounting.
            let Ok(peer) = stream.peer_addr() else {
                continue;
            };
            let ip = normalize_ip(peer.ip());
            // Enforce the caps here, before spawning: at capacity we close the
            // connection immediately and never create a worker thread.
            let Some(guard) = tracker.try_admit(ip) else {
                drop(stream);
                continue;
            };
            let chain = Arc::clone(&chain);
            let mempool = Arc::clone(&mempool);
            let peers = Arc::clone(&peers);
            let seen = Arc::clone(&seen);
            let self_addr = self_addr.clone();
            thread::spawn(move || {
                // The guard lives for the whole connection and releases the
                // inbound slot on return or panic (RAII).
                let _guard = guard;
                handle_connection(stream, &chain, &mempool, &peers, &seen, &self_addr)
            });
        }
    });
    Ok(addr)
}

/// Serve one client connection until it closes or misbehaves.
fn handle_connection(
    stream: TcpStream,
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
    peers: &Mutex<PeerBook>,
    seen: &Mutex<SeenInventory>,
    self_addr: &str,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_half);
    let mut writer = stream;
    // The address the current peer advertised in its `inv`, remembered so a
    // later `data` on the same connection can be ban-checked and scored.
    let mut announced_from: Option<String> = None;
    loop {
        let Ok(request) = recv(&mut reader) else {
            return; // disconnect or garbage: drop the connection
        };
        let reply = match request {
            Message::GetTip => {
                let chain = chain.lock().unwrap();
                Message::Tip {
                    height: chain.height(),
                    work: chain.total_work().to_string(),
                }
            }
            Message::GetBlocks {
                start_height,
                limit,
            } => Message::Blocks {
                blocks: fit_to_message_budget(
                    chain
                        .lock()
                        .unwrap()
                        .blocks_from(start_height, limit.min(MAX_SERVED_BATCH)),
                ),
            },
            Message::SubmitTx { tx, from } => {
                let txid = tx.id();
                // A banned peer (that self-identifies) may not submit at all.
                if let Some(addr) = from.as_deref() {
                    if peers.lock().unwrap().is_banned(addr) {
                        if send(
                            &mut writer,
                            &Message::TxRejected {
                                txid,
                                reason: "peer is banned".to_string(),
                            },
                        )
                        .is_err()
                        {
                            return;
                        }
                        continue;
                    }
                }
                // Lock order everywhere: chain before mempool.
                let result = {
                    let chain = chain.lock().unwrap();
                    let mut pool = mempool.lock().unwrap();
                    pool.add_tx(tx, &chain)
                };
                match result {
                    Ok(()) => Message::TxAccepted { txid },
                    Err(err) => {
                        // Score a self-identified peer for the bad submission.
                        if let Some(addr) = from.as_deref() {
                            peers
                                .lock()
                                .unwrap()
                                .record_misbehavior(addr, Misbehavior::InvalidTx);
                        }
                        Message::TxRejected {
                            txid,
                            reason: err.to_string(),
                        }
                    }
                }
            }
            Message::AnnouncePeer { addr } => {
                let addr = addr.trim().to_string();
                // Never record our own listen address, and never register a
                // banned peer; otherwise the book validates, deduplicates,
                // and persists.
                let registered = addr != self_addr && {
                    let mut book = peers.lock().unwrap();
                    !book.is_banned(&addr) && book.add(&addr).unwrap_or(false)
                };
                if registered {
                    println!("[p2p] registered peer {addr}");
                    let _ = io::stdout().flush();
                }
                Message::AnnounceAck { registered }
            }
            Message::GetIdentity => Message::Identity {
                identity: chain.lock().unwrap().identity(),
            },
            Message::GetHeaders {
                start_height,
                limit,
            } => Message::Headers {
                headers: chain
                    .lock()
                    .unwrap()
                    .headers_from(start_height, limit.min(MAX_SERVED_BATCH)),
            },
            Message::GetBlock { hash } => Message::Block {
                block: chain.lock().unwrap().block_by_hash(&hash),
            },
            Message::GetTxProof { txid } => Message::TxProof {
                proof: chain.lock().unwrap().tx_proof(&txid),
            },
            Message::GetMempool => Message::Mempool {
                txs: mempool
                    .lock()
                    .unwrap()
                    .pending_txs()
                    .into_iter()
                    .cloned()
                    .collect(),
            },
            Message::Inv { from, items } => {
                announced_from = from;
                // Ignore inventory from a banned peer entirely.
                let banned = announced_from
                    .as_deref()
                    .is_some_and(|addr| peers.lock().unwrap().is_banned(addr));
                let wanted = if banned {
                    Vec::new()
                } else {
                    // Request only items we have neither seen nor already hold,
                    // marking them seen so a duplicate inv is ignored and gossip
                    // cannot loop.
                    let mut wanted = Vec::new();
                    for item in items {
                        let hash = item.hash().to_string();
                        if seen.lock().unwrap().contains(&hash) {
                            continue;
                        }
                        if have_item(chain, mempool, &item) {
                            continue;
                        }
                        seen.lock().unwrap().mark(&hash);
                        wanted.push(item);
                    }
                    wanted
                };
                Message::GetData { items: wanted }
            }
            Message::Data { items } => {
                let banned = announced_from
                    .as_deref()
                    .is_some_and(|addr| peers.lock().unwrap().is_banned(addr));
                let mut accepted: Vec<InvItem> = Vec::new();
                if !banned {
                    for datum in items {
                        match datum {
                            InvData::Block(block) => {
                                let hash = block.hash.clone();
                                let outcome = {
                                    let mut chain = chain.lock().unwrap();
                                    let mut pool = mempool.lock().unwrap();
                                    match chain.submit_block(block) {
                                        Ok(o) => {
                                            let connected = !o.connected.is_empty();
                                            for c in &o.connected {
                                                pool.remove_confirmed(c);
                                            }
                                            for dtx in o.disconnected_txs {
                                                let _ = pool.add_tx(dtx, &chain);
                                            }
                                            if connected {
                                                GossipedBlock::Connected
                                            } else {
                                                GossipedBlock::Stored
                                            }
                                        }
                                        Err(_) => GossipedBlock::Invalid,
                                    }
                                };
                                match outcome {
                                    GossipedBlock::Connected => {
                                        accepted.push(InvItem::Block(hash));
                                    }
                                    GossipedBlock::Stored => {}
                                    GossipedBlock::Invalid => {
                                        if let Some(addr) = announced_from.as_deref() {
                                            peers.lock().unwrap().record_misbehavior(
                                                addr,
                                                Misbehavior::InvalidBlock,
                                            );
                                        }
                                    }
                                }
                            }
                            InvData::Tx(tx) => {
                                let txid = tx.id();
                                let result = {
                                    let chain = chain.lock().unwrap();
                                    let mut pool = mempool.lock().unwrap();
                                    pool.add_tx(tx, &chain)
                                };
                                match result {
                                    Ok(()) => accepted.push(InvItem::Tx(txid)),
                                    Err(_) => {
                                        if let Some(addr) = announced_from.as_deref() {
                                            peers
                                                .lock()
                                                .unwrap()
                                                .record_misbehavior(addr, Misbehavior::InvalidTx);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                // Propagate what we newly accepted to our own peers (never
                // straight back to the sender). Locks are already released.
                if !accepted.is_empty() {
                    broadcast_inv(
                        peers,
                        announced_from.as_deref(),
                        Some(self_addr),
                        accepted.clone(),
                        chain,
                        mempool,
                    );
                }
                Message::DataAck {
                    accepted: accepted.len(),
                }
            }
            // Clients never send server replies.
            Message::Tip { .. }
            | Message::Blocks { .. }
            | Message::TxAccepted { .. }
            | Message::TxRejected { .. }
            | Message::AnnounceAck { .. }
            | Message::Identity { .. }
            | Message::Headers { .. }
            | Message::Block { .. }
            | Message::TxProof { .. }
            | Message::Mempool { .. }
            | Message::GetData { .. }
            | Message::DataAck { .. } => {
                return;
            }
        };
        if send(&mut writer, &reply).is_err() {
            return;
        }
    }
}

/// Sync from every known peer in order. Each sync only adopts a chain with
/// more cumulative work than the local one, so after trying all peers the
/// node sits on the best-work chain any of them offered. Unreachable or
/// misbehaving peers produce an error entry and never abort the rest.
pub fn sync_with_known_peers(
    peers: &[String],
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
) -> Vec<(String, Result<usize, P2pError>)> {
    peers
        .iter()
        .map(|peer| (peer.clone(), sync_with_peer(peer, chain, mempool)))
        .collect()
}

/// Sync from the book's known peers, skipping any that are currently banned
/// and scoring misbehavior. A failed sync classifies its error (see
/// [`Misbehavior::from_sync_error`]) and adds points to the offending peer,
/// which may itself trigger a ban. Returns the per-peer outcomes for the
/// peers that were actually contacted.
pub fn sync_and_score(
    book: &Mutex<PeerBook>,
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
) -> Vec<(String, Result<usize, P2pError>)> {
    // Snapshot the non-banned peers, then release the lock for network I/O.
    let peers: Vec<String> = {
        let book = book.lock().unwrap();
        book.list()
            .iter()
            .filter(|p| !book.is_banned(p))
            .cloned()
            .collect()
    };
    let results = sync_with_known_peers(&peers, chain, mempool);
    let mut book = book.lock().unwrap();
    for (peer, result) in &results {
        if let Err(err) = result {
            book.record_misbehavior(peer, Misbehavior::from_sync_error(err));
        }
    }
    results
}

/// Tell the peer at `peer_addr` that we are reachable at `own_addr`.
/// Returns whether the peer newly registered us (false when it already
/// knew us, or rejected the address).
pub fn announce_to_peer(peer_addr: &str, own_addr: &str) -> Result<bool, P2pError> {
    let (stream, _outbound) = dial(peer_addr)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;

    send(
        &mut writer,
        &Message::AnnouncePeer {
            addr: own_addr.to_string(),
        },
    )?;
    match recv(&mut reader)? {
        Message::AnnounceAck { registered } => Ok(registered),
        other => Err(P2pError::Protocol(format!(
            "expected announce_ack, got {other:?}"
        ))),
    }
}

/// Ask the peer at `addr` for a Merkle proof that `txid` is confirmed.
/// Returns the proof (which the caller should verify with
/// [`verify_merkle_proof`](crate::types::verify_merkle_proof) and check
/// against a trusted header), or `None` if the peer has no such confirmed
/// transaction.
pub fn request_tx_proof(addr: &str, txid: &str) -> Result<Option<MerkleProof>, P2pError> {
    let (stream, _outbound) = dial(addr)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;

    send(
        &mut writer,
        &Message::GetTxProof {
            txid: txid.to_string(),
        },
    )?;
    match recv(&mut reader)? {
        Message::TxProof { proof } => Ok(proof),
        other => Err(P2pError::Protocol(format!(
            "expected tx_proof, got {other:?}"
        ))),
    }
}

/// Send a signed transaction to the peer at `addr` for its mempool, without
/// self-identifying. Returns the accepted txid, or [`P2pError::Rejected`]
/// with the peer's reason.
pub fn submit_tx_to_peer(addr: &str, tx: &Tx) -> Result<String, P2pError> {
    submit_tx_to_peer_from(addr, tx, None)
}

/// Like [`submit_tx_to_peer`], but self-reporting the sender's listen address
/// `from` so the peer can enforce bans and score repeated bad submissions.
pub fn submit_tx_to_peer_from(addr: &str, tx: &Tx, from: Option<&str>) -> Result<String, P2pError> {
    let (stream, _outbound) = dial(addr)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;

    send(
        &mut writer,
        &Message::SubmitTx {
            tx: tx.clone(),
            from: from.map(|s| s.to_string()),
        },
    )?;
    match recv(&mut reader)? {
        Message::TxAccepted { txid } => Ok(txid),
        Message::TxRejected { reason, .. } => Err(P2pError::Rejected(reason)),
        other => Err(P2pError::Protocol(format!(
            "expected tx_accepted or tx_rejected, got {other:?}"
        ))),
    }
}

/// Announce inventory to a single peer and serve whatever it requests.
/// Sends `inv`, receives the peer's `get_data` (the subset it is missing),
/// answers with the full `data`, and returns how many items the peer newly
/// accepted (from its `data_ack`). `from` is our self-reported listen address
/// so the peer can enforce bans and score us for any invalid data.
pub fn announce_to_peer_inv(
    addr: &str,
    from: Option<&str>,
    items: &[InvItem],
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
) -> Result<usize, P2pError> {
    let (stream, _outbound) = dial(addr)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;

    send(
        &mut writer,
        &Message::Inv {
            from: from.map(str::to_string),
            items: items.to_vec(),
        },
    )?;
    let wanted = match recv(&mut reader)? {
        Message::GetData { items } => items,
        other => {
            return Err(P2pError::Protocol(format!(
                "expected get_data, got {other:?}"
            )));
        }
    };
    let data = collect_data(&wanted, chain, mempool);
    send(&mut writer, &Message::Data { items: data })?;
    match recv(&mut reader)? {
        Message::DataAck { accepted } => Ok(accepted),
        other => Err(P2pError::Protocol(format!(
            "expected data_ack, got {other:?}"
        ))),
    }
}

/// Announce inventory to every known, non-banned peer (skipping `exclude`,
/// typically the peer we just received the item from). Best-effort: peers
/// that are unreachable or reject the dialogue are skipped. Returns the peers
/// the announcement reached (the dialogue completed).
pub fn broadcast_inv(
    book: &Mutex<PeerBook>,
    exclude: Option<&str>,
    from: Option<&str>,
    items: Vec<InvItem>,
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
) -> Vec<String> {
    if items.is_empty() {
        return Vec::new();
    }
    let peers: Vec<String> = {
        let book = book.lock().unwrap();
        book.list()
            .iter()
            .filter(|p| !book.is_banned(p) && exclude != Some(p.as_str()))
            .cloned()
            .collect()
    };
    let mut announced = Vec::new();
    for peer in peers {
        if announce_to_peer_inv(&peer, from, &items, chain, mempool).is_ok() {
            announced.push(peer);
        }
    }
    announced
}

/// Offer `txs` (a peer's pending transactions) to the local mempool through
/// the full [`Mempool::add_tx`] validation. Duplicates, invalid, and
/// already-confirmed transactions are silently rejected. Returns how many
/// were newly accepted.
///
/// A peer serves its pending txs in arbitrary (hash-map) order, so a sender's
/// nonce-1 tx can arrive before its nonce-0 tx. Rather than depend on order,
/// this retries the leftovers until a full pass admits nothing new, so any
/// admissible chain of transactions is accepted regardless of arrival order.
pub fn merge_mempool_txs(chain: &Mutex<Chain>, mempool: &Mutex<Mempool>, txs: Vec<Tx>) -> usize {
    let chain = chain.lock().unwrap();
    let mut pool = mempool.lock().unwrap();
    let mut pending = txs;
    let mut accepted = 0;
    loop {
        let before = accepted;
        let mut leftover = Vec::new();
        for tx in pending {
            if pool.add_tx(tx.clone(), &chain).is_ok() {
                accepted += 1;
            } else {
                leftover.push(tx);
            }
        }
        pending = leftover;
        // Stop once a whole pass over the leftovers admits nothing new.
        if accepted == before {
            break;
        }
    }
    accepted
}

/// The headers in `headers` whose full blocks the chain does not already
/// have, in order. Header-first sync downloads exactly these, so blocks
/// already present (the shared prefix of a fork, or a partially-completed
/// prior sync) are never redownloaded.
pub fn missing_blocks(chain: &Chain, headers: &[Header]) -> Vec<Header> {
    headers
        .iter()
        .filter(|h| !chain.has_block(&h.hash))
        .cloned()
        .collect()
}

/// Pull the peer's chain if it has more cumulative work than ours, using
/// header-first synchronization: exchange identity, download headers,
/// compare work, then request only the full blocks we are missing. Adoption
/// goes through [`Chain::submit_block`], which handles plain extension,
/// competing branches, orphans, and reorgs; on a fork only the divergent
/// branch is downloaded (the shared prefix is already present). The shared
/// mempool is kept consistent: transactions confirmed by newly connected
/// blocks are evicted, and transactions knocked off by a reorg are
/// re-admitted where still valid. Returns how many blocks were newly
/// connected to the active chain.
pub fn sync_with_peer(
    addr: &str,
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
) -> Result<usize, P2pError> {
    let (stream, _outbound) = dial(addr)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;

    // Handshake first: never exchange blocks with a peer on a different
    // network or genesis, or with no protocol version in common.
    let local_identity = chain.lock().unwrap().identity();
    send(&mut writer, &Message::GetIdentity)?;
    let protocol = match recv(&mut reader)? {
        Message::Identity { identity } => negotiate_protocol(&local_identity, &identity)?,
        other => {
            return Err(P2pError::Protocol(format!(
                "expected identity, got {other:?}"
            )));
        }
    };
    crate::logging::debug(&format!("[p2p] {addr}: negotiated protocol {protocol}"));

    let mut connected_total = 0;
    let mut full_resync = false;
    loop {
        send(&mut writer, &Message::GetTip)?;
        let (peer_height, peer_work) = match recv(&mut reader)? {
            Message::Tip { height, work } => {
                let work: u128 = work
                    .parse()
                    .map_err(|_| P2pError::Protocol(format!("bad tip work: {work}")))?;
                (height, work)
            }
            other => return Err(P2pError::Protocol(format!("expected tip, got {other:?}"))),
        };

        let (local_height, local_work) = {
            let chain = chain.lock().unwrap();
            (chain.height(), chain.total_work())
        };
        if local_work >= peer_work {
            break;
        }

        // Normally continue from our own tip; if the peer is on a different
        // branch that did not connect last round, refetch from height 1 so
        // the orphan/side-block machinery can assemble the competing branch.
        let start = if full_resync { 1 } else { local_height + 1 };
        let mut cursor = start;
        let mut connected_this_round = 0;
        while cursor <= peer_height {
            // 1. Download a batch of headers.
            send(
                &mut writer,
                &Message::GetHeaders {
                    start_height: cursor,
                    limit: SYNC_BATCH,
                },
            )?;
            let headers = match recv(&mut reader)? {
                Message::Headers { headers } => headers,
                other => {
                    return Err(P2pError::Protocol(format!(
                        "expected headers, got {other:?}"
                    )));
                }
            };
            if headers.is_empty() {
                break;
            }
            cursor += headers.len() as u64;

            // 2. Keep only headers whose blocks we don't already have, so a
            // shared fork prefix or an interrupted prior sync is never
            // redownloaded.
            let wanted = {
                let chain = chain.lock().unwrap();
                missing_blocks(&chain, &headers)
            };

            // 3. Fetch and apply exactly those blocks.
            for header in wanted {
                send(
                    &mut writer,
                    &Message::GetBlock {
                        hash: header.hash.clone(),
                    },
                )?;
                let block = match recv(&mut reader)? {
                    Message::Block { block: Some(block) } => block,
                    Message::Block { block: None } => {
                        return Err(P2pError::Protocol(format!(
                            "peer advertised header {} but has no block",
                            short_hash(&header.hash)
                        )));
                    }
                    other => {
                        return Err(P2pError::Protocol(format!("expected block, got {other:?}")));
                    }
                };

                let mut chain = chain.lock().unwrap();
                let mut pool = mempool.lock().unwrap();
                let outcome = chain.submit_block(block).map_err(P2pError::Chain)?;
                connected_this_round += outcome.connected.len();
                for connected in &outcome.connected {
                    pool.remove_confirmed(connected);
                }
                for dropped in outcome.disconnected_txs {
                    // Re-validate against the post-reorg chain; txs already
                    // confirmed on the new branch fail their nonce check.
                    let _ = pool.add_tx(dropped, &chain);
                }
            }
        }
        connected_total += connected_this_round;

        if connected_this_round == 0 {
            if full_resync {
                // Even the full branch did not beat our chain; stop.
                break;
            }
            full_resync = true;
        } else {
            full_resync = false;
        }
    }

    // 4. Mempool sync: pull the peer's pending transactions so a freshly
    // connected node (and its auto-miner) sees them before the next block.
    // Runs regardless of whether any blocks were downloaded.
    send(&mut writer, &Message::GetMempool)?;
    match recv(&mut reader)? {
        Message::Mempool { txs } => {
            merge_mempool_txs(chain, mempool, txs);
        }
        other => {
            return Err(P2pError::BadMempool(format!(
                "expected mempool, got {other:?}"
            )));
        }
    }

    Ok(connected_total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::STARDUST_PER_VLTR;
    use crate::mempool::Mempool;
    use crate::miner::{DEFAULT_MAX_BLOCK_TXS, mine_next_block};
    use crate::types::Tx;
    use crate::wallet::Wallet;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_data_dir() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_p2p_test_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn sync_pulls_blocks_and_wallet2_sees_wallet1_tx() {
        let (dir1, dir2) = (temp_data_dir(), temp_data_dir());
        let wallet1 = Wallet::generate();
        let wallet2 = Wallet::generate();

        // Node 1: mine funds, send 5 VLTR to wallet2, mine it into a block.
        let chain1 = Arc::new(Mutex::new(Chain::load(&dir1).unwrap()));
        {
            let chain = &mut *chain1.lock().unwrap();
            let mut pool = Mempool::new();
            mine_next_block(chain, &mut pool, &wallet1.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
            let mut tx = Tx::new_unsigned(
                wallet1.address(),
                wallet2.address(),
                5 * STARDUST_PER_VLTR,
                10,
                0,
            );
            tx.sign(&wallet1);
            pool.add_tx(tx, chain).unwrap();
            mine_next_block(chain, &mut pool, &wallet1.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
        }
        let server = start_server(
            0,
            Arc::clone(&chain1),
            Arc::new(Mutex::new(Mempool::new())),
            Arc::new(Mutex::new(PeerBook::load(&dir1).unwrap())),
        )
        .unwrap();

        // Node 2: fresh chain, sync from node 1.
        let chain2 = Mutex::new(Chain::load(&dir2).unwrap());
        let pool2 = Mutex::new(Mempool::new());
        let applied = sync_with_peer(&server.to_string(), &chain2, &pool2).unwrap();
        assert_eq!(applied, 2);

        let synced = chain2.lock().unwrap();
        let source = chain1.lock().unwrap();
        assert_eq!(synced.height(), source.height());
        assert_eq!(synced.tip(), source.tip());
        assert_eq!(
            synced.balance(&wallet2.address()),
            5 * STARDUST_PER_VLTR,
            "wallet2 sees wallet1's transaction after sync"
        );

        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn sync_is_idempotent_and_noop_when_ahead() {
        let (dir1, dir2) = (temp_data_dir(), temp_data_dir());
        let miner = Wallet::generate();

        let chain1 = Arc::new(Mutex::new(Chain::load(&dir1).unwrap()));
        {
            let chain = &mut *chain1.lock().unwrap();
            let mut pool = Mempool::new();
            mine_next_block(chain, &mut pool, &miner.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
        }
        let server = start_server(
            0,
            Arc::clone(&chain1),
            Arc::new(Mutex::new(Mempool::new())),
            Arc::new(Mutex::new(PeerBook::load(&dir1).unwrap())),
        )
        .unwrap();

        let chain2 = Mutex::new(Chain::load(&dir2).unwrap());
        let pool2 = Mutex::new(Mempool::new());
        assert_eq!(
            sync_with_peer(&server.to_string(), &chain2, &pool2).unwrap(),
            1
        );
        // Second sync: nothing new.
        assert_eq!(
            sync_with_peer(&server.to_string(), &chain2, &pool2).unwrap(),
            0
        );

        // Now node 2 pulls ahead; syncing from the lighter peer is a no-op.
        {
            let chain = &mut *chain2.lock().unwrap();
            let mut pool = Mempool::new();
            mine_next_block(chain, &mut pool, &miner.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
            mine_next_block(chain, &mut pool, &miner.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
        }
        assert_eq!(
            sync_with_peer(&server.to_string(), &chain2, &pool2).unwrap(),
            0
        );
        assert_eq!(chain2.lock().unwrap().height(), 3);

        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// A peer node: funded chain (miner holds 100 VLTR) + shared mempool +
    /// peer book, with its P2P server running.
    fn peer_node(
        miner: &Wallet,
    ) -> (
        Arc<Mutex<Chain>>,
        Arc<Mutex<Mempool>>,
        Arc<Mutex<PeerBook>>,
        SocketAddr,
        PathBuf,
    ) {
        let dir = temp_data_dir();
        let chain = Arc::new(Mutex::new(Chain::load(&dir).unwrap()));
        let pool = Arc::new(Mutex::new(Mempool::new()));
        let book = Arc::new(Mutex::new(PeerBook::load(&dir).unwrap()));
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let addr =
            start_server(0, Arc::clone(&chain), Arc::clone(&pool), Arc::clone(&book)).unwrap();
        (chain, pool, book, addr, dir)
    }

    fn signed_transfer(from: &Wallet, to: &str, stardust: u64, fee: u64, nonce: u64) -> Tx {
        let mut tx = Tx::new_unsigned(from.address(), to.to_string(), stardust, fee, nonce);
        tx.sign(from);
        tx
    }

    #[test]
    fn peer_book_saves_and_loads() {
        let dir = temp_data_dir();
        // Missing file: empty book.
        let mut book = PeerBook::load(&dir).unwrap();
        assert!(book.is_empty());

        // The exact operation the node performs for --boot: add + persist.
        assert_eq!(book.add("127.0.0.1:9333"), Ok(true));
        assert_eq!(book.add("127.0.0.1:9444"), Ok(true));

        let reloaded = PeerBook::load(&dir).unwrap();
        assert_eq!(reloaded.list(), &["127.0.0.1:9333", "127.0.0.1:9444"]);
        assert_eq!(reloaded.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peer_book_add_remove_and_validation() {
        let dir = temp_data_dir();
        let mut book = PeerBook::load(&dir).unwrap();

        assert_eq!(book.add("127.0.0.1:9333"), Ok(true));
        assert_eq!(book.add("127.0.0.1:9333"), Ok(false), "duplicate ignored");
        assert_eq!(book.add(" 127.0.0.1:9333 "), Ok(false), "trimmed duplicate");
        assert!(book.add("no-port-here").is_err());
        assert!(book.add("host:notaport").is_err());
        assert!(book.add(":9333").is_err());
        assert!(book.add("host:0").is_err());
        assert_eq!(book.len(), 1);

        assert_eq!(book.remove("127.0.0.1:9333"), Ok(true));
        assert_eq!(book.remove("127.0.0.1:9333"), Ok(false), "already gone");
        assert!(book.is_empty());
        // Removal persisted too.
        assert!(PeerBook::load(&dir).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_chooses_best_work_peer() {
        let (miner_a, miner_b) = (Wallet::generate(), Wallet::generate());
        // Peer A: 1 block. Peer B: 3 blocks (more work).
        let (chain_a, pool_a, _, addr_a, dir_a) = peer_node(&miner_a);
        let (chain_b, pool_b, _, addr_b, dir_b) = peer_node(&miner_b);
        for _ in 0..2 {
            mine_next_block(
                &mut chain_b.lock().unwrap(),
                &mut pool_b.lock().unwrap(),
                &miner_b.address(),
                DEFAULT_MAX_BLOCK_TXS,
            )
            .unwrap();
        }
        let _ = (&chain_a, &pool_a);

        // Fresh node syncs from both, lighter peer first.
        let dir = temp_data_dir();
        let chain = Mutex::new(Chain::load(&dir).unwrap());
        let pool = Mutex::new(Mempool::new());
        let peers = vec![addr_a.to_string(), addr_b.to_string()];
        let results = sync_with_known_peers(&peers, &chain, &pool);
        assert!(results.iter().all(|(_, r)| r.is_ok()));

        // Ends on peer B's heavier chain, not peer A's first-seen branch.
        let synced = chain.lock().unwrap();
        assert_eq!(synced.tip(), chain_b.lock().unwrap().tip());
        assert_eq!(synced.height(), 3);
        for d in [dir_a, dir_b, dir] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn bad_peer_does_not_abort_sync() {
        let miner = Wallet::generate();
        let (chain_good, _pool_good, _, addr_good, dir_good) = peer_node(&miner);

        let dir = temp_data_dir();
        let chain = Mutex::new(Chain::load(&dir).unwrap());
        let pool = Mutex::new(Mempool::new());
        // First peer: nothing listening there. Second: the real one.
        let peers = vec!["127.0.0.1:1".to_string(), addr_good.to_string()];
        let results = sync_with_known_peers(&peers, &chain, &pool);

        assert!(results[0].1.is_err(), "dead peer reports an error");
        assert_eq!(*results[1].1.as_ref().unwrap(), 1, "good peer still syncs");
        assert_eq!(
            chain.lock().unwrap().tip(),
            chain_good.lock().unwrap().tip()
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir_good);
    }

    #[test]
    fn sync_reorgs_to_heavier_peer_branch() {
        let (dir1, dir2) = (temp_data_dir(), temp_data_dir());
        let (miner_a, miner_b) = (Wallet::generate(), Wallet::generate());

        // Node 1: two blocks on its own branch.
        let chain1 = Mutex::new(Chain::load(&dir1).unwrap());
        let pool1 = Mutex::new(Mempool::new());
        for _ in 0..2 {
            mine_next_block(
                &mut chain1.lock().unwrap(),
                &mut pool1.lock().unwrap(),
                &miner_a.address(),
                DEFAULT_MAX_BLOCK_TXS,
            )
            .unwrap();
        }

        // Node 2: three blocks on a competing branch (more work).
        let chain2 = Arc::new(Mutex::new(Chain::load(&dir2).unwrap()));
        let pool2 = Arc::new(Mutex::new(Mempool::new()));
        for _ in 0..3 {
            mine_next_block(
                &mut chain2.lock().unwrap(),
                &mut pool2.lock().unwrap(),
                &miner_b.address(),
                DEFAULT_MAX_BLOCK_TXS,
            )
            .unwrap();
        }
        let server = start_server(
            0,
            Arc::clone(&chain2),
            Arc::clone(&pool2),
            Arc::new(Mutex::new(PeerBook::load(&dir2).unwrap())),
        )
        .unwrap();

        // Node 1 syncs: its branch loses, it reorgs onto node 2's chain.
        let connected = sync_with_peer(&server.to_string(), &chain1, &pool1).unwrap();
        assert_eq!(connected, 3, "all three peer blocks joined the chain");
        let c1 = chain1.lock().unwrap();
        let c2 = chain2.lock().unwrap();
        assert_eq!(c1.tip(), c2.tip());
        assert_eq!(c1.height(), 3);
        assert_eq!(c1.balance(&miner_a.address()), 0, "old branch abandoned");
        assert_eq!(
            c1.balance(&miner_b.address()),
            c2.balance(&miner_b.address())
        );

        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn announce_valid_peer_adds_to_book_and_logs() {
        let wallet = Wallet::generate();
        let (_, _, book, addr, dir) = peer_node(&wallet);

        let registered = announce_to_peer(&addr.to_string(), "127.0.0.1:9444").unwrap();
        assert!(registered);
        assert_eq!(book.lock().unwrap().list(), &["127.0.0.1:9444"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_announcement_ignored() {
        let wallet = Wallet::generate();
        let (_, _, book, addr, dir) = peer_node(&wallet);

        assert!(announce_to_peer(&addr.to_string(), "127.0.0.1:9444").unwrap());
        assert!(!announce_to_peer(&addr.to_string(), "127.0.0.1:9444").unwrap());
        assert_eq!(book.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_announcement_rejected() {
        let wallet = Wallet::generate();
        let (_, _, book, addr, dir) = peer_node(&wallet);

        assert!(!announce_to_peer(&addr.to_string(), "not-an-address").unwrap());
        assert!(!announce_to_peer(&addr.to_string(), "host:0").unwrap());
        assert!(book.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn self_announcement_ignored() {
        let wallet = Wallet::generate();
        let (_, _, book, addr, dir) = peer_node(&wallet);

        // Announcing the server's own address must never register.
        assert!(!announce_to_peer(&addr.to_string(), &addr.to_string()).unwrap());
        assert!(book.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn devnet_style_boot_registers_follower_with_miner() {
        // "Miner" node with its own server + book.
        let miner_wallet = Wallet::generate();
        let (_, _, miner_book, miner_addr, miner_dir) = peer_node(&miner_wallet);

        // "Follower" node: own server, syncs from the miner, then announces.
        let follower_dir = temp_data_dir();
        let follower_chain = Arc::new(Mutex::new(Chain::load(&follower_dir).unwrap()));
        let follower_pool = Arc::new(Mutex::new(Mempool::new()));
        let follower_book = Arc::new(Mutex::new(PeerBook::load(&follower_dir).unwrap()));
        let follower_addr = start_server(
            0,
            Arc::clone(&follower_chain),
            Arc::clone(&follower_pool),
            Arc::clone(&follower_book),
        )
        .unwrap();

        // The node boot sequence: add boot peer, sync, announce.
        follower_book
            .lock()
            .unwrap()
            .add(&miner_addr.to_string())
            .unwrap();
        let synced =
            sync_with_peer(&miner_addr.to_string(), &follower_chain, &follower_pool).unwrap();
        assert_eq!(synced, 1);
        assert!(announce_to_peer(&miner_addr.to_string(), &follower_addr.to_string()).unwrap());

        // Bidirectional: the miner now knows the follower.
        assert_eq!(
            miner_book.lock().unwrap().list(),
            &[follower_addr.to_string()]
        );
        let _ = std::fs::remove_dir_all(&miner_dir);
        let _ = std::fs::remove_dir_all(&follower_dir);
    }

    #[test]
    fn mismatched_networks_reject_sync() {
        use crate::network::Network;
        // Testnet server with one block.
        let miner = Wallet::generate();
        let tdir = temp_data_dir();
        let tchain = Arc::new(Mutex::new(
            Chain::load_on_network(&tdir, Network::Testnet).unwrap(),
        ));
        let tpool = Arc::new(Mutex::new(Mempool::new()));
        let tbook = Arc::new(Mutex::new(PeerBook::load(&tdir).unwrap()));
        mine_next_block(
            &mut tchain.lock().unwrap(),
            &mut tpool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let taddr = start_server(
            0,
            Arc::clone(&tchain),
            Arc::clone(&tpool),
            Arc::clone(&tbook),
        )
        .unwrap();

        // A devnet node must refuse to sync from the testnet server.
        let ddir = temp_data_dir();
        let dchain = Mutex::new(Chain::load(&ddir).unwrap());
        let dpool = Mutex::new(Mempool::new());
        match sync_with_peer(&taddr.to_string(), &dchain, &dpool) {
            Err(P2pError::IdentityMismatch(msg)) => {
                assert!(msg.contains("veltris-testnet"));
                assert!(msg.contains("veltris-devnet"));
            }
            other => panic!("expected identity mismatch, got {other:?}"),
        }
        assert_eq!(
            dchain.lock().unwrap().height(),
            0,
            "no cross-network blocks"
        );
        let _ = std::fs::remove_dir_all(&tdir);
        let _ = std::fs::remove_dir_all(&ddir);
    }

    #[test]
    fn mismatched_genesis_rejected() {
        use crate::network::Network;
        let ddir = temp_data_dir();
        let tdir = temp_data_dir();
        let devnet = Chain::load(&ddir).unwrap();
        let testnet = Chain::load_on_network(&tdir, Network::Testnet).unwrap();

        // Different networks derive different genesis blocks, so their
        // identities (and genesis hashes) never match.
        assert_ne!(devnet.genesis_hash(), testnet.genesis_hash());
        assert_ne!(devnet.identity(), testnet.identity());
        assert_eq!(devnet.identity().genesis_hash, devnet.genesis_hash());
        assert_ne!(
            devnet.identity().network_magic,
            testnet.identity().network_magic
        );
        let _ = std::fs::remove_dir_all(&ddir);
        let _ = std::fs::remove_dir_all(&tdir);
    }

    /// An identity advertising `min..=max`, on an arbitrary fixed network.
    /// Negotiation is pure, so these need no chain.
    fn identity_with_range(min: u32, max: u32) -> NetworkIdentity {
        NetworkIdentity {
            protocol_version: max,
            min_supported_protocol: min,
            max_supported_protocol: max,
            chain_id: "veltris-negotiation-test".to_string(),
            network_magic: 0x1234_5678,
            genesis_hash: "ab".repeat(32),
        }
    }

    fn assert_range_rejected(local: &NetworkIdentity, remote: &NetworkIdentity, needle: &str) {
        match negotiate_protocol(local, remote) {
            Err(P2pError::IdentityMismatch(msg)) => assert!(msg.contains(needle), "{msg}"),
            other => panic!("expected an identity mismatch containing `{needle}`, got {other:?}"),
        }
    }

    #[test]
    fn identical_current_ranges_negotiate_the_current_protocol() {
        use crate::network::{MAX_SUPPORTED_PROTOCOL, MIN_SUPPORTED_PROTOCOL, PROTOCOL_VERSION};
        // v2 is the D-16 cutover: the first version with a supported range.
        assert_eq!(PROTOCOL_VERSION, 2);
        assert_eq!(MIN_SUPPORTED_PROTOCOL, 2);
        assert_eq!(MAX_SUPPORTED_PROTOCOL, 2);
        let dir = temp_data_dir();
        let local = Chain::load(&dir).unwrap().identity();
        assert_eq!(local.protocol_version, PROTOCOL_VERSION);
        assert_eq!(local.min_supported_protocol, MIN_SUPPORTED_PROTOCOL);
        assert_eq!(local.max_supported_protocol, MAX_SUPPORTED_PROTOCOL);
        assert_eq!(
            negotiate_protocol(&local, &local.clone()).unwrap(),
            PROTOCOL_VERSION
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlapping_ranges_negotiate_the_highest_common_version() {
        let (a, b) = (identity_with_range(1, 3), identity_with_range(2, 5));
        assert_eq!(negotiate_protocol(&a, &b).unwrap(), 3);
        assert_eq!(negotiate_protocol(&b, &a).unwrap(), 3, "symmetric");

        // A single version inside the other's range.
        let (wide, narrow) = (identity_with_range(1, 5), identity_with_range(2, 2));
        assert_eq!(negotiate_protocol(&wide, &narrow).unwrap(), 2);
        assert_eq!(negotiate_protocol(&narrow, &wide).unwrap(), 2);

        // Ranges that touch at one version.
        let (low, high) = (identity_with_range(1, 2), identity_with_range(2, 4));
        assert_eq!(negotiate_protocol(&low, &high).unwrap(), 2);
    }

    #[test]
    fn non_overlapping_ranges_are_rejected() {
        let (old, new) = (identity_with_range(1, 2), identity_with_range(3, 4));
        assert_range_rejected(&old, &new, "protocol range mismatch");
        assert_range_rejected(&new, &old, "protocol range mismatch");
    }

    #[test]
    fn malformed_ranges_are_rejected() {
        let good = identity_with_range(1, 5);
        let bad = identity_with_range(4, 2);
        assert_range_rejected(&good, &bad, "peer advertised a malformed protocol range");
        assert_range_rejected(&bad, &good, "our supported protocol range");
    }

    #[test]
    fn differing_network_identity_is_rejected_even_with_overlapping_ranges() {
        let local = identity_with_range(1, 3);

        let mut other = local.clone();
        other.chain_id = "veltris-elsewhere".to_string();
        assert_range_rejected(&local, &other, "peer is veltris-elsewhere");

        let mut other = local.clone();
        other.network_magic ^= 1;
        assert_range_rejected(&local, &other, "magic");

        let mut other = local.clone();
        other.genesis_hash = "cd".repeat(32);
        assert_range_rejected(&local, &other, "genesis");
    }

    #[test]
    fn an_identity_without_a_protocol_range_does_not_deserialize() {
        // The current identity round-trips with both bounds present.
        let current = identity_with_range(1, 1);
        let json = serde_json::to_value(&current).unwrap();
        assert_eq!(
            serde_json::from_value::<NetworkIdentity>(json).unwrap(),
            current
        );

        // A pre-negotiation identity carries no range and is refused: D-16
        // introduces negotiation with one synchronized upgrade.
        let old_style = serde_json::json!({
            "protocol_version": 1,
            "chain_id": "veltris-negotiation-test",
            "network_magic": 0x1234_5678,
            "genesis_hash": "ab".repeat(32),
        });
        let err = serde_json::from_value::<NetworkIdentity>(old_style)
            .expect_err("both range bounds are required");
        assert!(
            err.to_string()
                .contains("missing field `min_supported_protocol`"),
            "{err}"
        );

        // Either bound alone is not enough.
        let min_only = serde_json::json!({
            "protocol_version": 1,
            "min_supported_protocol": 1,
            "chain_id": "veltris-negotiation-test",
            "network_magic": 0x1234_5678,
            "genesis_hash": "ab".repeat(32),
        });
        let err = serde_json::from_value::<NetworkIdentity>(min_only)
            .expect_err("both range bounds are required");
        assert!(
            err.to_string()
                .contains("missing field `max_supported_protocol`"),
            "{err}"
        );
    }

    /// Mine `n` extra blocks onto a running peer node's shared chain.
    fn grow_peer(chain: &Arc<Mutex<Chain>>, pool: &Arc<Mutex<Mempool>>, miner: &Wallet, n: usize) {
        for _ in 0..n {
            mine_next_block(
                &mut chain.lock().unwrap(),
                &mut pool.lock().unwrap(),
                &miner.address(),
                DEFAULT_MAX_BLOCK_TXS,
            )
            .unwrap();
        }
    }

    #[test]
    fn header_first_sync_matches_peer() {
        let miner = Wallet::generate();
        let (pchain, ppool, _, paddr, pdir) = peer_node(&miner); // 1 block
        grow_peer(&pchain, &ppool, &miner, 2); // 3 total

        let dir = temp_data_dir();
        let chain = Mutex::new(Chain::load(&dir).unwrap());
        let pool = Mutex::new(Mempool::new());
        let connected = sync_with_peer(&paddr.to_string(), &chain, &pool).unwrap();
        assert_eq!(connected, 3);
        assert_eq!(chain.lock().unwrap().height(), 3);
        assert_eq!(chain.lock().unwrap().tip(), pchain.lock().unwrap().tip());
        let _ = std::fs::remove_dir_all(&pdir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_sync_downloads_only_missing() {
        let miner = Wallet::generate();
        let (pchain, ppool, _, paddr, pdir) = peer_node(&miner); // 1 block
        grow_peer(&pchain, &ppool, &miner, 3); // 4 total

        // Follower already holds the peer's first 2 blocks.
        let dir = temp_data_dir();
        let mut follower = Chain::load(&dir).unwrap();
        follower
            .apply_blocks(pchain.lock().unwrap().blocks_from(1, 2))
            .unwrap();
        assert_eq!(follower.height(), 2);
        let chain = Mutex::new(follower);
        let pool = Mutex::new(Mempool::new());

        let connected = sync_with_peer(&paddr.to_string(), &chain, &pool).unwrap();
        assert_eq!(connected, 2, "only the 2 missing blocks were connected");
        assert_eq!(chain.lock().unwrap().height(), 4);
        assert_eq!(chain.lock().unwrap().tip(), pchain.lock().unwrap().tip());
        let _ = std::fs::remove_dir_all(&pdir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_duplicate_downloads() {
        let miner = Wallet::generate();
        let (pchain, ppool, _, paddr, pdir) = peer_node(&miner);
        grow_peer(&pchain, &ppool, &miner, 2); // 3 total

        let dir = temp_data_dir();
        let chain = Mutex::new(Chain::load(&dir).unwrap());
        let pool = Mutex::new(Mempool::new());
        assert_eq!(
            sync_with_peer(&paddr.to_string(), &chain, &pool).unwrap(),
            3
        );
        // Re-syncing downloads nothing: every block is already present.
        assert_eq!(
            sync_with_peer(&paddr.to_string(), &chain, &pool).unwrap(),
            0
        );
        let headers = pchain.lock().unwrap().headers_from(1, 100);
        assert!(
            missing_blocks(&chain.lock().unwrap(), &headers).is_empty(),
            "selection skips all present blocks"
        );
        let _ = std::fs::remove_dir_all(&pdir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fork_branch_download_selects_only_divergent() {
        let miner = Wallet::generate();
        // Peer chain: genesis + 3 blocks.
        let pdir = temp_data_dir();
        let mut peer = Chain::load(&pdir).unwrap();
        let mut ppool = Mempool::new();
        for _ in 0..3 {
            mine_next_block(
                &mut peer,
                &mut ppool,
                &miner.address(),
                DEFAULT_MAX_BLOCK_TXS,
            )
            .unwrap();
        }

        // Follower shares the peer's first 2 blocks, then diverges at height 3.
        let fdir = temp_data_dir();
        let mut follower = Chain::load(&fdir).unwrap();
        follower.apply_blocks(peer.blocks_from(1, 2)).unwrap();
        let height = follower.height() + 1;
        let own = Block::mine_with_pow(
            height,
            follower.tip().hash.clone(),
            vec![Tx::coinbase(Wallet::generate().address(), height, 0)],
            follower.next_difficulty(),
            follower.network().pow_algorithm(),
        );
        follower.add_block(own).unwrap();

        // Over the peer's headers, only the peer's divergent block 3 is
        // missing; the shared prefix (blocks 1-2) is skipped.
        let headers = peer.headers_from(1, 100);
        let wanted = missing_blocks(&follower, &headers);
        assert_eq!(wanted.len(), 1, "only the divergent branch tip is missing");
        assert_eq!(wanted[0].hash, peer.blocks()[3].hash);
        let _ = std::fs::remove_dir_all(&pdir);
        let _ = std::fs::remove_dir_all(&fdir);
    }

    #[test]
    fn restart_resume_continues_from_persisted_height() {
        let miner = Wallet::generate();
        let (pchain, ppool, _, paddr, pdir) = peer_node(&miner); // 1 block
        let ddir = temp_data_dir();

        // First sync grabs the single block, then the node "shuts down".
        {
            let chain = Mutex::new(Chain::load(&ddir).unwrap());
            let pool = Mutex::new(Mempool::new());
            assert_eq!(
                sync_with_peer(&paddr.to_string(), &chain, &pool).unwrap(),
                1
            );
        }
        // Peer grows while we are offline.
        grow_peer(&pchain, &ppool, &miner, 2); // 3 total

        // Restart from disk and resume: only the 2 new blocks download.
        let chain = Mutex::new(Chain::load(&ddir).unwrap());
        assert_eq!(chain.lock().unwrap().height(), 1, "resumed from disk");
        let pool = Mutex::new(Mempool::new());
        assert_eq!(
            sync_with_peer(&paddr.to_string(), &chain, &pool).unwrap(),
            2
        );
        assert_eq!(chain.lock().unwrap().height(), 3);
        assert_eq!(chain.lock().unwrap().tip(), pchain.lock().unwrap().tip());
        let _ = std::fs::remove_dir_all(&pdir);
        let _ = std::fs::remove_dir_all(&ddir);
    }

    #[test]
    fn p2p_tx_proof_works() {
        use crate::types::verify_merkle_proof;
        let miner = Wallet::generate();
        let (pchain, ppool, _, paddr, pdir) = peer_node(&miner); // block 1, coinbase

        // Send a payment and mine it so the peer has a confirmable tx.
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(miner.address(), recipient, 5 * STARDUST_PER_VLTR, 10, 0);
        tx.sign(&miner);
        ppool
            .lock()
            .unwrap()
            .add_tx(tx.clone(), &pchain.lock().unwrap())
            .unwrap();
        mine_next_block(
            &mut pchain.lock().unwrap(),
            &mut ppool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();

        // A light client fetches and verifies the proof over the wire.
        let proof = request_tx_proof(&paddr.to_string(), &tx.id())
            .unwrap()
            .expect("tx is confirmed");
        assert_eq!(proof.txid, tx.id());
        assert_eq!(proof.block_height, 2);
        assert!(verify_merkle_proof(&proof));
        // The proof's root matches the block's committed tx_root.
        let block2 = pchain.lock().unwrap().blocks()[2].clone();
        assert_eq!(proof.root, block2.tx_root());
        assert_eq!(proof.block_hash, block2.hash);

        // An unknown / unconfirmed tx yields no proof.
        assert!(
            request_tx_proof(&paddr.to_string(), &"ab".repeat(32))
                .unwrap()
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&pdir);
    }

    #[test]
    fn mempool_sync_pulls_pending_txs() {
        let miner = Wallet::generate();
        let (pchain, ppool, _, paddr, pdir) = peer_node(&miner); // block 1, miner 100
        let (r1, r2) = (Wallet::generate().address(), Wallet::generate().address());
        let tx1 = signed_transfer(&miner, &r1, 5 * STARDUST_PER_VLTR, 0, 0);
        let tx2 = signed_transfer(&miner, &r2, 5 * STARDUST_PER_VLTR, 0, 1);
        ppool
            .lock()
            .unwrap()
            .add_tx(tx1.clone(), &pchain.lock().unwrap())
            .unwrap();
        ppool
            .lock()
            .unwrap()
            .add_tx(tx2.clone(), &pchain.lock().unwrap())
            .unwrap();

        // A fresh node syncs blocks (step 3) then mempool (step 4).
        let dir = temp_data_dir();
        let chain = Mutex::new(Chain::load(&dir).unwrap());
        let pool = Mutex::new(Mempool::new());
        sync_with_peer(&paddr.to_string(), &chain, &pool).unwrap();
        assert_eq!(chain.lock().unwrap().height(), 1);
        assert_eq!(pool.lock().unwrap().pending_count(), 2);
        assert!(pool.lock().unwrap().contains(&tx1.id()));
        assert!(pool.lock().unwrap().contains(&tx2.id()));

        // Duplicate sync: nothing added twice.
        sync_with_peer(&paddr.to_string(), &chain, &pool).unwrap();
        assert_eq!(pool.lock().unwrap().pending_count(), 2);
        let _ = std::fs::remove_dir_all(&pdir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_rejects_duplicate_invalid_and_confirmed() {
        let dir = temp_data_dir();
        let miner = Wallet::generate();
        let chain = Mutex::new(Chain::load(&dir).unwrap());
        let pool = Mutex::new(Mempool::new());
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap(); // block 1: miner 100

        // Confirm a payment (miner nonce 0) into block 2.
        let x = Wallet::generate().address();
        let confirmed = signed_transfer(&miner, &x, 3 * STARDUST_PER_VLTR, 0, 0);
        pool.lock()
            .unwrap()
            .add_tx(confirmed.clone(), &chain.lock().unwrap())
            .unwrap();
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        assert_eq!(pool.lock().unwrap().pending_count(), 0);

        // Feed a merge: valid new (nonce 1), its duplicate, a broken-signature
        // tx, and the already-confirmed tx.
        let y = Wallet::generate().address();
        let valid = signed_transfer(&miner, &y, 2 * STARDUST_PER_VLTR, 0, 1);
        let mut bad = signed_transfer(&miner, &y, 2 * STARDUST_PER_VLTR, 0, 1);
        bad.amount += 1; // invalidates the signature

        let accepted = merge_mempool_txs(
            &chain,
            &pool,
            vec![valid.clone(), valid.clone(), bad, confirmed.clone()],
        );
        assert_eq!(accepted, 1, "only the one valid new tx");
        assert_eq!(pool.lock().unwrap().pending_count(), 1);
        assert!(pool.lock().unwrap().contains(&valid.id()));
        assert!(
            !pool.lock().unwrap().contains(&confirmed.id()),
            "an already-confirmed tx must not enter the mempool"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restart_node_syncs_pending_after_reload() {
        let miner = Wallet::generate();
        let (pchain, ppool, _, paddr, pdir) = peer_node(&miner); // block 1
        let ddir = temp_data_dir();

        // First run: sync blocks; no pending yet.
        {
            let chain = Mutex::new(Chain::load(&ddir).unwrap());
            let pool = Mutex::new(Mempool::new());
            sync_with_peer(&paddr.to_string(), &chain, &pool).unwrap();
            assert_eq!(pool.lock().unwrap().pending_count(), 0);
        }
        // Peer receives a pending tx while we are offline.
        let r = Wallet::generate().address();
        let tx = signed_transfer(&miner, &r, 5 * STARDUST_PER_VLTR, 0, 0);
        ppool
            .lock()
            .unwrap()
            .add_tx(tx.clone(), &pchain.lock().unwrap())
            .unwrap();

        // Restart: fresh mempool (not persisted), reload chain, re-sync.
        let chain = Mutex::new(Chain::load(&ddir).unwrap());
        let pool = Mutex::new(Mempool::new());
        sync_with_peer(&paddr.to_string(), &chain, &pool).unwrap();
        assert!(
            pool.lock().unwrap().contains(&tx.id()),
            "pending tx synced after restart"
        );
        let _ = std::fs::remove_dir_all(&pdir);
        let _ = std::fs::remove_dir_all(&ddir);
    }

    #[test]
    fn miner_mines_synced_mempool_txs() {
        let miner = Wallet::generate();
        let (pchain, ppool, _, paddr, pdir) = peer_node(&miner);
        let r = Wallet::generate().address();
        let tx = signed_transfer(&miner, &r, 5 * STARDUST_PER_VLTR, 10, 0);
        ppool
            .lock()
            .unwrap()
            .add_tx(tx.clone(), &pchain.lock().unwrap())
            .unwrap();

        let dir = temp_data_dir();
        let chain = Mutex::new(Chain::load(&dir).unwrap());
        let pool = Mutex::new(Mempool::new());
        sync_with_peer(&paddr.to_string(), &chain, &pool).unwrap();
        assert!(pool.lock().unwrap().contains(&tx.id()));

        // The follower's miner immediately includes the synced tx.
        let block = mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &Wallet::generate().address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        assert!(
            block.txs.iter().any(|t| t.id() == tx.id()),
            "synced tx mined"
        );
        assert_eq!(pool.lock().unwrap().pending_count(), 0);
        let _ = std::fs::remove_dir_all(&pdir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peer_accepts_valid_relayed_tx() {
        let wallet1 = Wallet::generate();
        let (_, pool, _, addr, dir) = peer_node(&wallet1);
        let recipient = Wallet::generate().address();

        let tx = signed_transfer(&wallet1, &recipient, 5 * STARDUST_PER_VLTR, 10, 0);
        let txid = submit_tx_to_peer(&addr.to_string(), &tx).unwrap();
        assert_eq!(txid, tx.id());
        assert!(pool.lock().unwrap().contains(&txid));
        assert_eq!(pool.lock().unwrap().pending_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peer_rejects_invalid_tx() {
        let wallet1 = Wallet::generate();
        let (_, pool, _, addr, dir) = peer_node(&wallet1);
        let recipient = Wallet::generate().address();

        let mut tx = signed_transfer(&wallet1, &recipient, STARDUST_PER_VLTR, 0, 0);
        tx.amount += 1; // break the signature
        match submit_tx_to_peer(&addr.to_string(), &tx) {
            Err(P2pError::Rejected(reason)) => assert!(reason.contains("signature")),
            other => panic!("expected rejection, got {other:?}"),
        }
        assert_eq!(pool.lock().unwrap().pending_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peer_rejects_duplicate_tx() {
        let wallet1 = Wallet::generate();
        let (_, pool, _, addr, dir) = peer_node(&wallet1);
        let recipient = Wallet::generate().address();

        let tx = signed_transfer(&wallet1, &recipient, STARDUST_PER_VLTR, 0, 0);
        submit_tx_to_peer(&addr.to_string(), &tx).unwrap();
        match submit_tx_to_peer(&addr.to_string(), &tx) {
            Err(P2pError::Rejected(reason)) => assert!(reason.contains("already pending")),
            other => panic!("expected duplicate rejection, got {other:?}"),
        }
        assert_eq!(pool.lock().unwrap().pending_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relay_respects_min_relay_fee_policy() {
        use crate::mempool::MempoolPolicy;
        // A peer whose mempool enforces a minimum relay fee.
        let miner = Wallet::generate();
        let dir = temp_data_dir();
        let chain = Arc::new(Mutex::new(Chain::load(&dir).unwrap()));
        let pool = Arc::new(Mutex::new(Mempool::with_policy(MempoolPolicy {
            min_relay_fee: 1_000,
            ..MempoolPolicy::unlimited()
        })));
        let book = Arc::new(Mutex::new(PeerBook::load(&dir).unwrap()));
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let addr =
            start_server(0, Arc::clone(&chain), Arc::clone(&pool), Arc::clone(&book)).unwrap();
        let recipient = Wallet::generate().address();

        // A below-floor fee is rejected over relay; the peer's pool stays empty.
        let cheap = signed_transfer(&miner, &recipient, STARDUST_PER_VLTR, 999, 0);
        match submit_tx_to_peer(&addr.to_string(), &cheap) {
            Err(P2pError::Rejected(reason)) => {
                assert!(reason.contains("minimum relay fee"), "got: {reason}")
            }
            other => panic!("expected fee rejection, got {other:?}"),
        }
        assert_eq!(pool.lock().unwrap().pending_count(), 0);

        // At the floor it is accepted (nonce still 0 after the rejection).
        let ok = signed_transfer(&miner, &recipient, STARDUST_PER_VLTR, 1_000, 0);
        submit_tx_to_peer(&addr.to_string(), &ok).unwrap();
        assert_eq!(pool.lock().unwrap().pending_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn miner_includes_relayed_tx_in_next_block() {
        let wallet1 = Wallet::generate();
        let (chain, pool, _, addr, dir) = peer_node(&wallet1);
        let recipient = Wallet::generate().address();

        let tx = signed_transfer(&wallet1, &recipient, 5 * STARDUST_PER_VLTR, 10, 0);
        submit_tx_to_peer(&addr.to_string(), &tx).unwrap();

        // The peer's miner drains its mempool, relayed tx included.
        let block = mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &wallet1.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        assert!(block.txs.iter().any(|t| t.id() == tx.id()));
        assert_eq!(
            chain.lock().unwrap().balance(&recipient),
            5 * STARDUST_PER_VLTR
        );
        assert_eq!(pool.lock().unwrap().pending_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn server_survives_garbage_and_keeps_serving() {
        let dir = temp_data_dir();
        let chain = Arc::new(Mutex::new(Chain::load(&dir).unwrap()));
        let server = start_server(
            0,
            Arc::clone(&chain),
            Arc::new(Mutex::new(Mempool::new())),
            Arc::new(Mutex::new(PeerBook::load(&dir).unwrap())),
        )
        .unwrap();

        // A client that speaks garbage gets dropped...
        {
            let mut bad = TcpStream::connect(server).unwrap();
            bad.write_all(b"not json at all\n").unwrap();
        }

        // ...and the server still answers the next well-behaved client.
        let stream = TcpStream::connect(server).unwrap();
        stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        send(&mut writer, &Message::GetTip).unwrap();
        match recv(&mut reader).unwrap() {
            Message::Tip { height, work } => {
                assert_eq!(height, 0);
                assert_eq!(work, chain.lock().unwrap().total_work().to_string());
            }
            other => panic!("expected tip, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- Phase 31: misbehavior scoring and temporary bans ----

    #[test]
    fn misbehavior_points_accumulate_and_ban() {
        let dir = temp_data_dir();
        let mut book = PeerBook::load(&dir).unwrap();
        let addr = "127.0.0.1:9333";
        book.add(addr).unwrap();

        // Below threshold: scores add up but no ban yet.
        assert!(!book.record_misbehavior(addr, Misbehavior::MalformedMessage)); // 20
        assert!(!book.record_misbehavior(addr, Misbehavior::ConnectionError)); // +10 = 30
        assert_eq!(book.score(addr), 30);
        assert!(!book.is_banned(addr));

        // Crossing the threshold (default 100) bans the peer.
        assert!(book.record_misbehavior(addr, Misbehavior::InvalidBlock)); // +100 = 130
        assert!(book.is_banned(addr));
        assert!(book.banned_until(addr).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manual_ban_and_unban() {
        let dir = temp_data_dir();
        let mut book = PeerBook::load(&dir).unwrap();
        let addr = "127.0.0.1:9333";
        book.add(addr).unwrap();
        assert!(!book.is_banned(addr));

        book.ban(addr);
        assert!(book.is_banned(addr));
        assert!(book.score(addr) >= 100);
        assert!(book.banned_until(addr).is_some());

        book.unban(addr);
        assert!(!book.is_banned(addr));
        assert_eq!(book.score(addr), 0);
        assert!(book.banned_until(addr).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expired_ban_allows_peer_again() {
        let dir = temp_data_dir();
        let mut book = PeerBook::load(&dir).unwrap();
        book.set_ban_policy(100, 3_600);
        let addr = "127.0.0.1:9333";

        // One invalid block reaches the threshold and bans the peer.
        assert!(book.record_misbehavior(addr, Misbehavior::InvalidBlock));
        assert!(book.is_banned(addr));

        // Once the ban duration lapses the peer is allowed again.
        let until = book.banned_until(addr).expect("banned");
        assert!(book.banned_at(addr, until - 1), "banned before it lapses");
        assert!(
            !book.banned_at(addr, until),
            "no longer banned at lapse time"
        );
        assert!(!book.banned_at(addr, until + 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_identity_increases_peer_score() {
        use crate::network::Network;
        // A testnet server.
        let miner = Wallet::generate();
        let tdir = temp_data_dir();
        let tchain = Arc::new(Mutex::new(
            Chain::load_on_network(&tdir, Network::Testnet).unwrap(),
        ));
        let tpool = Arc::new(Mutex::new(Mempool::new()));
        let tbook = Arc::new(Mutex::new(PeerBook::load(&tdir).unwrap()));
        mine_next_block(
            &mut tchain.lock().unwrap(),
            &mut tpool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let taddr = start_server(
            0,
            Arc::clone(&tchain),
            Arc::clone(&tpool),
            Arc::clone(&tbook),
        )
        .unwrap();

        // A devnet node with the testnet peer in its book scores it for the
        // failed handshake.
        let ddir = temp_data_dir();
        let dchain = Mutex::new(Chain::load(&ddir).unwrap());
        let dpool = Mutex::new(Mempool::new());
        let dbook = Mutex::new(PeerBook::load(&ddir).unwrap());
        dbook.lock().unwrap().add(&taddr.to_string()).unwrap();

        let results = sync_and_score(&dbook, &dchain, &dpool);
        assert!(matches!(results[0].1, Err(P2pError::IdentityMismatch(_))));
        let book = dbook.lock().unwrap();
        assert_eq!(
            book.score(&taddr.to_string()),
            Misbehavior::BadIdentity.points()
        );
        assert!(
            !book.is_banned(&taddr.to_string()),
            "one bad handshake is below threshold"
        );
        let _ = std::fs::remove_dir_all(&tdir);
        let _ = std::fs::remove_dir_all(&ddir);
    }

    #[test]
    fn repeated_invalid_tx_bans_the_peer() {
        let miner = Wallet::generate();
        let (_, pool, book, addr, dir) = peer_node(&miner);
        let recipient = Wallet::generate().address();
        let liar = "127.0.0.1:9999";

        // Three invalid (bad-signature) submissions from the same self-
        // identified peer push its score (3 * 34 = 102) past the threshold.
        for _ in 0..3 {
            let mut tx = signed_transfer(&miner, &recipient, STARDUST_PER_VLTR, 10, 0);
            tx.amount += 1; // break the signature
            let _ = submit_tx_to_peer_from(&addr.to_string(), &tx, Some(liar));
        }
        assert!(
            book.lock().unwrap().is_banned(liar),
            "peer banned after repeated invalid txs"
        );

        // A now-banned peer cannot submit even a valid transaction.
        let good = signed_transfer(&miner, &recipient, STARDUST_PER_VLTR, 10, 0);
        match submit_tx_to_peer_from(&addr.to_string(), &good, Some(liar)) {
            Err(P2pError::Rejected(reason)) => assert!(reason.contains("banned"), "got: {reason}"),
            other => panic!("expected ban rejection, got {other:?}"),
        }
        assert_eq!(pool.lock().unwrap().pending_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn banned_peer_skipped_during_sync() {
        let (miner_a, miner_b) = (Wallet::generate(), Wallet::generate());
        let (chain_a, _pool_a, _, addr_a, dir_a) = peer_node(&miner_a); // 1 block
        let (chain_b, pool_b, _, addr_b, dir_b) = peer_node(&miner_b);
        grow_peer(&chain_b, &pool_b, &miner_b, 2); // B is heavier: 3 blocks

        let dir = temp_data_dir();
        let chain = Mutex::new(Chain::load(&dir).unwrap());
        let pool = Mutex::new(Mempool::new());
        let book = Mutex::new(PeerBook::load(&dir).unwrap());
        book.lock().unwrap().add(&addr_a.to_string()).unwrap();
        book.lock().unwrap().add(&addr_b.to_string()).unwrap();
        // Ban the heavier peer B: sync must ignore it entirely.
        book.lock().unwrap().ban(&addr_b.to_string());

        let results = sync_and_score(&book, &chain, &pool);
        assert_eq!(results.len(), 1, "only the un-banned peer is contacted");
        assert_eq!(results[0].0, addr_a.to_string());
        assert_eq!(
            chain.lock().unwrap().tip(),
            chain_a.lock().unwrap().tip(),
            "adopted A's chain, not banned B's heavier one"
        );
        assert_eq!(chain.lock().unwrap().height(), 1);
        for d in [dir_a, dir_b, dir] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn banned_peer_cannot_announce() {
        let wallet = Wallet::generate();
        let (_, _, book, addr, dir) = peer_node(&wallet);
        book.lock().unwrap().ban("127.0.0.1:9444");

        // The banned address is refused registration.
        assert!(!announce_to_peer(&addr.to_string(), "127.0.0.1:9444").unwrap());
        assert!(
            !book
                .lock()
                .unwrap()
                .list()
                .iter()
                .any(|p| p == "127.0.0.1:9444")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- Phase 32: inventory-based propagation ----

    /// A follower node sharing `source`'s current chain, with its P2P server
    /// running. Returns (chain, mempool, book, addr, dir).
    fn follower_from(
        source: &Arc<Mutex<Chain>>,
    ) -> (
        Arc<Mutex<Chain>>,
        Arc<Mutex<Mempool>>,
        Arc<Mutex<PeerBook>>,
        SocketAddr,
        PathBuf,
    ) {
        let dir = temp_data_dir();
        let chain = Arc::new(Mutex::new(Chain::load(&dir).unwrap()));
        let blocks = source.lock().unwrap().blocks_from(1, 1_000);
        chain.lock().unwrap().apply_blocks(blocks).unwrap();
        let pool = Arc::new(Mutex::new(Mempool::new()));
        let book = Arc::new(Mutex::new(PeerBook::load(&dir).unwrap()));
        let addr =
            start_server(0, Arc::clone(&chain), Arc::clone(&pool), Arc::clone(&book)).unwrap();
        (chain, pool, book, addr, dir)
    }

    #[test]
    fn block_inv_causes_peer_to_request_and_accept() {
        let miner = Wallet::generate();
        let (a_chain, a_pool, _, _, a_dir) = peer_node(&miner); // height 1
        let (b_chain, _b_pool, _, b_addr, b_dir) = follower_from(&a_chain); // shares block 1

        // A mines a block extending the shared chain, then announces its hash.
        mine_next_block(
            &mut a_chain.lock().unwrap(),
            &mut a_pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let tip = a_chain.lock().unwrap().tip().hash.clone();

        let accepted = announce_to_peer_inv(
            &b_addr.to_string(),
            None,
            &[InvItem::Block(tip.clone())],
            &a_chain,
            &a_pool,
        )
        .unwrap();
        assert_eq!(accepted, 1, "peer requested and accepted the block");
        assert_eq!(b_chain.lock().unwrap().height(), 2);
        assert_eq!(b_chain.lock().unwrap().tip().hash, tip);
        for d in [a_dir, b_dir] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn tx_inv_causes_peer_to_request_and_accept() {
        let miner = Wallet::generate();
        let (a_chain, a_pool, _, _, a_dir) = peer_node(&miner); // miner holds 100
        let (_b_chain, b_pool, _, b_addr, b_dir) = follower_from(&a_chain);

        // A accepts a tx locally, then announces its txid.
        let recipient = Wallet::generate().address();
        let tx = signed_transfer(&miner, &recipient, 5 * STARDUST_PER_VLTR, 10, 0);
        a_pool
            .lock()
            .unwrap()
            .add_tx(tx.clone(), &a_chain.lock().unwrap())
            .unwrap();

        let accepted = announce_to_peer_inv(
            &b_addr.to_string(),
            None,
            &[InvItem::Tx(tx.id())],
            &a_chain,
            &a_pool,
        )
        .unwrap();
        assert_eq!(accepted, 1);
        assert!(b_pool.lock().unwrap().contains(&tx.id()));
        for d in [a_dir, b_dir] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn duplicate_inv_is_ignored() {
        let miner = Wallet::generate();
        let (a_chain, a_pool, _, _, a_dir) = peer_node(&miner);
        let (_b_chain, b_pool, _, b_addr, b_dir) = follower_from(&a_chain);
        let recipient = Wallet::generate().address();
        let tx = signed_transfer(&miner, &recipient, 5 * STARDUST_PER_VLTR, 10, 0);
        a_pool
            .lock()
            .unwrap()
            .add_tx(tx.clone(), &a_chain.lock().unwrap())
            .unwrap();

        let item = [InvItem::Tx(tx.id())];
        assert_eq!(
            announce_to_peer_inv(&b_addr.to_string(), None, &item, &a_chain, &a_pool).unwrap(),
            1
        );
        // The second, identical announcement requests and accepts nothing.
        assert_eq!(
            announce_to_peer_inv(&b_addr.to_string(), None, &item, &a_chain, &a_pool).unwrap(),
            0
        );
        assert_eq!(b_pool.lock().unwrap().pending_count(), 1);
        for d in [a_dir, b_dir] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn banned_peer_inv_is_ignored() {
        let miner = Wallet::generate();
        let (a_chain, a_pool, _, _, a_dir) = peer_node(&miner);
        let (b_chain, _b_pool, b_book, b_addr, b_dir) = follower_from(&a_chain);
        mine_next_block(
            &mut a_chain.lock().unwrap(),
            &mut a_pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let tip = a_chain.lock().unwrap().tip().hash.clone();

        // B bans the announcer's self-reported address.
        let liar = "127.0.0.1:9999";
        b_book.lock().unwrap().ban(liar);

        let accepted = announce_to_peer_inv(
            &b_addr.to_string(),
            Some(liar),
            &[InvItem::Block(tip)],
            &a_chain,
            &a_pool,
        )
        .unwrap();
        assert_eq!(accepted, 0, "a banned peer's inventory is ignored");
        assert_eq!(b_chain.lock().unwrap().height(), 1, "block not adopted");
        for d in [a_dir, b_dir] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn invalid_gossiped_data_is_scored() {
        let miner = Wallet::generate();
        let (_, _pool, book, addr, dir) = peer_node(&miner);
        let recipient = Wallet::generate().address();
        let liar = "127.0.0.1:9999";

        // A bad-signature tx: it has a stable id but the mempool rejects it.
        let mut bad = signed_transfer(&miner, &recipient, STARDUST_PER_VLTR, 10, 0);
        bad.amount += 1; // break the signature
        let badid = bad.id();

        // Raw inv / get_data / data dialogue delivering the invalid tx.
        let stream = TcpStream::connect(addr).unwrap();
        stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(IO_TIMEOUT)).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        send(
            &mut writer,
            &Message::Inv {
                from: Some(liar.to_string()),
                items: vec![InvItem::Tx(badid.clone())],
            },
        )
        .unwrap();
        match recv(&mut reader).unwrap() {
            Message::GetData { items } => assert_eq!(items, vec![InvItem::Tx(badid.clone())]),
            other => panic!("expected get_data, got {other:?}"),
        }
        send(
            &mut writer,
            &Message::Data {
                items: vec![InvData::Tx(bad)],
            },
        )
        .unwrap();
        match recv(&mut reader).unwrap() {
            Message::DataAck { accepted } => assert_eq!(accepted, 0),
            other => panic!("expected data_ack, got {other:?}"),
        }

        // The liar was scored for the invalid transaction.
        assert_eq!(
            book.lock().unwrap().score(liar),
            Misbehavior::InvalidTx.points()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gossip_does_not_loop_forever() {
        let miner = Wallet::generate();
        let (a_chain, a_pool, a_book, a_addr, a_dir) = peer_node(&miner); // height 1
        let (b_chain, _b_pool, b_book, b_addr, b_dir) = follower_from(&a_chain);
        let (c_chain, _c_pool, c_book, c_addr, c_dir) = follower_from(&a_chain);

        // Fully-connected triangle: every node peers with the other two.
        a_book.lock().unwrap().add(&b_addr.to_string()).unwrap();
        a_book.lock().unwrap().add(&c_addr.to_string()).unwrap();
        b_book.lock().unwrap().add(&a_addr.to_string()).unwrap();
        b_book.lock().unwrap().add(&c_addr.to_string()).unwrap();
        c_book.lock().unwrap().add(&a_addr.to_string()).unwrap();
        c_book.lock().unwrap().add(&b_addr.to_string()).unwrap();

        // A mines a block and gossips it. It re-propagates B -> C -> A, but the
        // seen-inventory cache and existing-block checks stop it re-circulating,
        // so this call returns (a loop would hang the test).
        mine_next_block(
            &mut a_chain.lock().unwrap(),
            &mut a_pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let tip = a_chain.lock().unwrap().tip().hash.clone();
        broadcast_inv(
            &a_book,
            None,
            Some(&a_addr.to_string()),
            vec![InvItem::Block(tip.clone())],
            &a_chain,
            &a_pool,
        );

        // The block reached every node exactly once, and propagation terminated.
        assert_eq!(a_chain.lock().unwrap().height(), 2);
        assert_eq!(b_chain.lock().unwrap().tip().hash, tip);
        assert_eq!(c_chain.lock().unwrap().tip().hash, tip);
        for d in [a_dir, b_dir, c_dir] {
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// Regression (Phase 51, finding P51-01): the message reader must refuse an
    /// over-long line instead of buffering it unboundedly (memory-exhaustion
    /// DoS), while still reading normal newline-delimited messages.
    #[test]
    fn read_line_capped_rejects_oversized_line() {
        use std::io::Cursor;
        let mut r = BufReader::new(Cursor::new(b"hello\nworld\n".to_vec()));
        assert_eq!(
            read_line_capped(&mut r, 1024).unwrap().as_deref(),
            Some("hello")
        );
        assert_eq!(
            read_line_capped(&mut r, 1024).unwrap().as_deref(),
            Some("world")
        );
        assert_eq!(read_line_capped(&mut r, 1024).unwrap(), None); // clean EOF

        // A line past the cap is refused (Protocol error), not accumulated.
        let oversized = vec![b'a'; 5000];
        let mut r = BufReader::new(Cursor::new(oversized));
        assert!(matches!(
            read_line_capped(&mut r, 1024),
            Err(P2pError::Protocol(_))
        ));

        // A message exactly the length of a real one still parses through recv.
        let msg = serde_json::to_string(&Message::GetTip).unwrap() + "\n";
        let mut r = BufReader::new(Cursor::new(msg.into_bytes()));
        assert!(matches!(recv(&mut r), Ok(Message::GetTip)));
    }

    // ---- M-1: inbound connection limits (ConnTracker) ----

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn conn_limits_validate_rejects_bad_values() {
        assert!(
            ConnLimits {
                max_inbound: 0,
                max_inbound_per_ip: 1,
            }
            .validate()
            .is_err()
        );
        assert!(
            ConnLimits {
                max_inbound: 8,
                max_inbound_per_ip: 0,
            }
            .validate()
            .is_err()
        );
        // Per-IP cap above the total inbound cap is nonsensical.
        assert!(
            ConnLimits {
                max_inbound: 4,
                max_inbound_per_ip: 8,
            }
            .validate()
            .is_err()
        );
        assert!(ConnLimits::default().validate().is_ok());
    }

    #[test]
    fn total_inbound_cap_is_enforced() {
        let t = Arc::new(ConnTracker::new(ConnLimits {
            max_inbound: 3,
            max_inbound_per_ip: 3,
        }));
        // Three distinct IPs fill the total cap.
        let _g1 = t.try_admit(ip("10.0.0.1")).expect("slot 1");
        let _g2 = t.try_admit(ip("10.0.0.2")).expect("slot 2");
        let _g3 = t.try_admit(ip("10.0.0.3")).expect("slot 3");
        // A fourth, even from a brand-new IP, is refused and counted rejected.
        assert!(t.try_admit(ip("10.0.0.4")).is_none());
        let s = t.snapshot();
        assert_eq!(s.inbound_current, 3);
        assert_eq!(s.inbound_peak, 3);
        assert_eq!(s.inbound_rejected, 1);
        assert_eq!(s.distinct_inbound_ips, 3);
    }

    #[test]
    fn per_ip_cap_is_enforced_independently() {
        let t = Arc::new(ConnTracker::new(ConnLimits {
            max_inbound: 100,
            max_inbound_per_ip: 2,
        }));
        let one = ip("192.168.1.5");
        let _a = t.try_admit(one).expect("first from IP");
        let _b = t.try_admit(one).expect("second from IP");
        // A third from the same IP is refused even though the total cap is far
        // from reached — one host cannot monopolize the allowance.
        assert!(t.try_admit(one).is_none());
        // A different IP is still admitted.
        let _c = t.try_admit(ip("192.168.1.6")).expect("other IP admitted");
        let s = t.snapshot();
        assert_eq!(s.inbound_current, 3);
        assert_eq!(s.inbound_rejected, 1);
        assert_eq!(s.max_inbound_per_ip_current, 2);
    }

    #[test]
    fn counters_release_on_disconnect() {
        let t = Arc::new(ConnTracker::new(ConnLimits {
            max_inbound: 4,
            max_inbound_per_ip: 4,
        }));
        {
            let _g = t.try_admit(ip("10.1.1.1")).expect("admit");
            assert_eq!(t.snapshot().inbound_current, 1);
        } // guard dropped here (normal disconnect)
        let s = t.snapshot();
        assert_eq!(s.inbound_current, 0);
        assert_eq!(s.distinct_inbound_ips, 0, "per-IP entry removed at zero");
        // The freed slot is immediately reusable.
        let _g = t.try_admit(ip("10.1.1.1")).expect("slot reusable");
        assert_eq!(t.snapshot().inbound_current, 1);
    }

    #[test]
    fn counters_release_after_failed_handshake() {
        // A rejected handshake / malformed message returns early from the
        // worker; the guard drops on that path exactly as on a clean close.
        let t = Arc::new(ConnTracker::new(ConnLimits {
            max_inbound: 2,
            max_inbound_per_ip: 2,
        }));
        let addr = ip("10.2.2.2");
        {
            let guard = t.try_admit(addr).expect("admit");
            // Simulate the worker returning early without serving anything.
            drop(guard);
        }
        assert_eq!(t.snapshot().inbound_current, 0);
        // Repeated failed handshakes never leak a slot.
        for _ in 0..50 {
            let g = t.try_admit(addr).expect("admit");
            drop(g);
        }
        let s = t.snapshot();
        assert_eq!(s.inbound_current, 0);
        assert_eq!(s.distinct_inbound_ips, 0);
    }

    #[test]
    fn flood_never_exceeds_cap_or_leaks_slots() {
        // A flood of admission attempts can never push the live count past the
        // cap (so worker threads/sockets stay bounded); every excess attempt is
        // counted rejected, and nothing is left held once guards drop.
        let t = Arc::new(ConnTracker::new(ConnLimits {
            max_inbound: 8,
            max_inbound_per_ip: 8,
        }));
        let mut held = Vec::new();
        let mut rejected = 0u64;
        for n in 0..1000u32 {
            // Many distinct source IPs, as in a real many-host flood.
            let src = ip(&format!(
                "10.{}.{}.{}",
                (n >> 16) & 0xff,
                (n >> 8) & 0xff,
                n & 0xff
            ));
            match t.try_admit(src) {
                Some(g) => held.push(g),
                None => rejected += 1,
            }
            assert!(
                t.snapshot().inbound_current <= 8,
                "live count must never exceed the cap"
            );
        }
        let s = t.snapshot();
        assert_eq!(s.inbound_current, 8);
        assert_eq!(s.inbound_peak, 8);
        assert_eq!(rejected, 992);
        assert_eq!(s.inbound_rejected, 992);
        // Mass disconnect (e.g. process shutdown) releases every slot.
        drop(held);
        let s = t.snapshot();
        assert_eq!(s.inbound_current, 0);
        assert_eq!(s.distinct_inbound_ips, 0);
    }

    #[test]
    fn legit_peer_admitted_after_a_slot_frees() {
        let t = Arc::new(ConnTracker::new(ConnLimits {
            max_inbound: 2,
            max_inbound_per_ip: 2,
        }));
        let g1 = t.try_admit(ip("10.3.3.1")).expect("slot 1");
        let _g2 = t.try_admit(ip("10.3.3.2")).expect("slot 2");
        // At capacity: a legitimate new peer is turned away for now.
        assert!(t.try_admit(ip("10.3.3.3")).is_none());
        // One peer leaves...
        drop(g1);
        // ...and the waiting peer is now admitted.
        let _g3 = t
            .try_admit(ip("10.3.3.3"))
            .expect("admitted after slot frees");
        assert_eq!(t.snapshot().inbound_current, 2);
    }

    #[test]
    fn ipv4_and_mapped_ipv6_normalize_to_same_host() {
        // The IPv4-mapped IPv6 form of an address must share the per-IP budget
        // with its plain IPv4 form, or the cap is trivially bypassed.
        let v4 = ip("127.0.0.1");
        let mapped = normalize_ip(ip("::ffff:127.0.0.1"));
        assert_eq!(mapped, v4);

        let t = Arc::new(ConnTracker::new(ConnLimits {
            max_inbound: 10,
            max_inbound_per_ip: 2,
        }));
        let _a = t.try_admit(normalize_ip(ip("127.0.0.1"))).expect("v4");
        let _b = t
            .try_admit(normalize_ip(ip("::ffff:127.0.0.1")))
            .expect("mapped v6 counts as same host");
        // Third from either form is refused: they share the budget.
        assert!(t.try_admit(normalize_ip(ip("::ffff:127.0.0.1"))).is_none());
        assert_eq!(t.snapshot().distinct_inbound_ips, 1);

        // A genuine (non-mapped) IPv6 address is its own distinct host.
        let real_v6 = normalize_ip(ip("2001:db8::1"));
        assert!(matches!(real_v6, IpAddr::V6(_)));
        let _c = t.try_admit(real_v6).expect("distinct v6 host");
        assert_eq!(t.snapshot().distinct_inbound_ips, 2);
    }

    #[test]
    fn server_closes_capped_connections_and_recovers() {
        // End-to-end: a live listener with a tiny cap admits up to the limit,
        // closes the excess connection without serving it, and admits fresh
        // peers again once the held ones disconnect.
        let dir = temp_data_dir();
        let chain = Arc::new(Mutex::new(Chain::load(&dir).unwrap()));
        let server = start_server_with_limits(
            0,
            Arc::clone(&chain),
            Arc::new(Mutex::new(Mempool::new())),
            Arc::new(Mutex::new(PeerBook::load(&dir).unwrap())),
            ConnLimits {
                max_inbound: 2,
                max_inbound_per_ip: 2,
            },
        )
        .unwrap();

        // Open two connections and keep them alive (each completes a round trip,
        // proving its worker is running and holding a slot).
        let held1 = hold_open(server);
        let held2 = hold_open(server);

        // A third connection is over the cap: the server closes it without
        // answering, so recv sees EOF/reset rather than a Tip.
        {
            let third = TcpStream::connect(server).unwrap();
            third
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(third.try_clone().unwrap());
            let mut writer = third;
            // The send may buffer before the close is observed; the read is the
            // real assertion.
            let _ = send(&mut writer, &Message::GetTip);
            assert!(
                recv(&mut reader).is_err(),
                "a connection over the cap must not be served"
            );
        }

        // Disconnect the two held peers, then a fresh peer is served again once
        // the workers observe EOF and release their slots.
        drop(held1);
        drop(held2);
        let mut served = false;
        for _ in 0..50 {
            let stream = TcpStream::connect(server).unwrap();
            stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            if send(&mut writer, &Message::GetTip).is_ok() {
                if let Ok(Message::Tip { .. }) = recv(&mut reader) {
                    served = true;
                    break;
                }
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(served, "listener must admit new peers after slots free");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Open a connection, complete one request/response so its server-side
    /// worker is running and holding an inbound slot, and return the live
    /// stream (keeping the slot occupied until the caller drops it).
    fn hold_open(server: SocketAddr) -> TcpStream {
        let stream = TcpStream::connect(server).unwrap();
        stream.set_read_timeout(Some(IO_TIMEOUT)).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream.try_clone().unwrap();
        send(&mut writer, &Message::GetTip).unwrap();
        assert!(matches!(recv(&mut reader).unwrap(), Message::Tip { .. }));
        stream
    }

    #[test]
    fn outbound_guard_counts_and_releases() {
        // The outbound gauge is a process-wide static shared with any concurrent
        // dial, so this test asserts the guard's own *net* effect rather than an
        // absolute value: a guard raises the count while held and lowers it by
        // the same amount on drop. Sampling the delta across our own guard is
        // robust because our increment and decrement bracket the measurement.
        let held = OutboundGuard::new();
        let with_guard = outbound_current();
        assert!(with_guard >= 1, "a live guard contributes to the gauge");
        drop(held);
        // After releasing, our contribution is gone. Re-taking and releasing a
        // guard must land on the same value both times (self-cancelling).
        let a = {
            let _g = OutboundGuard::new();
            outbound_current()
        };
        let b = {
            let _g = OutboundGuard::new();
            outbound_current()
        };
        assert_eq!(a, b, "each guard contributes exactly one, released on drop");
    }

    #[test]
    fn dial_fails_cleanly_to_dead_address_and_succeeds_to_live_listener() {
        // A dial to a closed port returns an error (no hang, no panic).
        assert!(dial("127.0.0.1:1").is_err());

        // A dial to a live listener yields a working stream and is counted for
        // its lifetime, then released when the guard drops with the stream.
        let dir = temp_data_dir();
        let chain = Arc::new(Mutex::new(Chain::load(&dir).unwrap()));
        let server = start_server(
            0,
            Arc::clone(&chain),
            Arc::new(Mutex::new(Mempool::new())),
            Arc::new(Mutex::new(PeerBook::load(&dir).unwrap())),
        )
        .unwrap();
        {
            let (stream, _guard) = dial(&server.to_string()).unwrap();
            assert!(outbound_current() >= 1, "live dial is counted");
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut writer = stream;
            send(&mut writer, &Message::GetTip).unwrap();
            assert!(matches!(recv(&mut reader).unwrap(), Message::Tip { .. }));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
