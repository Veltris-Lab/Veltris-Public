//! The integrated node for the private economic testnet (Phase 121).
//!
//! **Integration only.** Every rule, format, and algorithm here belongs to a
//! completed phase; this module owns the *wiring* — what starts, what shares
//! what, in which order, and how it all stops.
//!
//! ```text
//!                          NodeConfig (node.toml)
//!                                  │
//!            ┌─────────────────────┼─────────────────────┐
//!            ▼                     ▼                     ▼
//!   Arc<Mutex<EconomicChain>>  Arc<Mutex<Mempool>>     Wallet
//!            │  ▲                  │  ▲                  │
//!  serves ───┘  └── mines/syncs    │  └── relays/admits  │ owns keys
//!            │                     │                     │
//!            ▼                     ▼                     ▼
//!     BodyNetService        TxRelayService          block templates
//!    (headers + bodies)      (transactions)                │
//!            └────────────── net_hardening ────────────────┘
//!                                  │
//!                             Explorer index
//! ```
//!
//! # The shared-chain seam
//!
//! Until now each service took **ownership** of a chain: `BodyNetService::bind`
//! wants `Arc<EconomicChain>` (a chain nobody can advance), while mining and
//! syncing want `&mut EconomicChain`. One process could serve *or* progress, not
//! both. Phase 121 adds [`crate::body_net::ChainSource`] — an ownership seam, not
//! a semantic one — so the node keeps the chain behind its own lock and the
//! *unchanged* responders read it there. What is served, and how, is identical.
//!
//! # Lock order
//!
//! **chain → mempool, always.** Serving takes only one of them (bodies take the
//! chain, relay takes the mempool); the node takes both, in that order, when it
//! builds a template. No path takes them the other way round, so the order
//! cannot invert.
//!
//! # What this node is not
//!
//! It runs the peer-facing services, the miner, the wallet, and the index over
//! one chain. It does **not** embed the Phase-116 JSON-RPC server or the
//! Phase-118 pool: both take ownership of a chain of their own, and only one
//! process may hold a data directory's writer lock. They run as separate roles
//! against their own directory and join the network as ordinary peers — see
//! `docs/testnet/Private-Testnet-Deployment.md`.

#[cfg(feature = "experimental-ap1")]
mod ap1;
pub mod ceremony;
pub mod config;
pub mod credential;
pub mod decrypt;
pub mod mainnet;
pub mod migrate;
pub mod observe;
pub mod profile;
pub mod public_testnet;
pub mod push;
pub mod query;
pub mod send;
pub mod sync;
pub mod testnet;
pub mod wallet_policy;

pub mod peer_transport;
use peer_transport::PeerTarget;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::block_template::{
    BlockTemplateBuilder, MinedBlock, TemplateConfig, mine_template, resync_mempool,
};
use crate::body_net::{BlockInbox, BlockPushLimits, BodyNetConfig, BodyNetService, ChainSource};
use crate::body_p2p::BodySyncReport;
use crate::econ_address::Address;
use crate::econ_chain::{ChainAccess, EconomicChain};
use crate::econ_explorer::rebuild::{rebuild_from_chain, sync_to_chain};
use crate::econ_explorer::{Explorer, ExplorerConfig};
use crate::econ_mempool::{Mempool, MempoolConfig};
use crate::econ_wallet::{SaveOutcome, Wallet, WalletError};
use crate::econ_wallet_store::{Passphrase, WalletStoreError};
use crate::frozen_p2p::FrozenIdentity;
use crate::net_hardening::{Hardening, Offence, ServiceKind, SharedHardening};
use crate::tx_net::{PushInbox, PushLimits, TxRelayConfig, TxRelayService};
use crate::tx_p2p::{RelayOutcome, TxRelayOpts, TxRelayState};

/// Pushed transactions admitted per relay round, so one round's lock hold and
/// verification work stay bounded however many clients delivered at once.
pub const PUSH_ADMIT_PER_ROUND: usize = 256;

/// Pushed blocks judged per synchronization round. Each costs a memory-hard
/// proof-of-work hash, so the bound is small.
pub const PUSHED_BLOCKS_PER_ROUND: usize = 2;

pub use config::{
    ConfigError, HardeningSettings, MiningSettings, NodeConfig, ServiceSettings, Transport,
    WalletEncryption, WalletSettings,
};
pub use profile::NetworkProfile;
pub use sync::LockStats;
pub use wallet_policy::{
    LEGACY_WALLET_WARNING, PassphrasePurpose, WalletAccess, WalletFile, WalletPolicyError,
};

/// The longest one mining round grinds before the run loop gets control back.
pub const MINING_ROUND_SECS: u64 = 2;
/// Hashes ground between checks of [`MINING_ROUND_SECS`]: well under a second
/// on one core.
const MINING_SLICE_HASHES: u64 = 512;

/// Why a node could not start or run.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum NodeError {
    /// The configuration is unusable.
    Config(ConfigError),
    /// The chain could not be opened. The message never carries a path.
    Chain(String),
    /// The wallet could not be opened.
    Wallet(String),
    /// Another process holds the wallet's lock: almost always this directory's
    /// own node, running. Nothing is wrong with the wallet.
    WalletBusy,
    /// The explorer index could not be built.
    Explorer(String),
    /// A listener could not bind.
    Listener(&'static str),
    /// A configuration asked for an EXPERIMENTAL surface that nothing has
    /// reviewed, and it was refused rather than started.
    ///
    /// ADDED 2026-12-02 (Cycle 13, Codex Cycle 12 "Admission-layer security --
    /// NOT VERIFIED"). It is a separate variant from [`NodeError::Listener`]
    /// because the two are different facts and the operator advice is
    /// opposite: a bind failure says "the port is in use, try another", and
    /// this says "nothing is wrong, this is not available".
    ExperimentalRefused(&'static str),
    /// A hardening context refused its limits.
    Hardening(&'static str),
    /// An address in the configuration is not a socket address.
    BadPeer(String),
    /// The payout address is not usable on this network.
    Payout {
        /// Why the address was refused.
        detail: String,
        /// The network it must belong to.
        network: &'static str,
    },
    /// An internal lock was poisoned.
    Unavailable,
    /// The wallet encryption policy and the wallet file do not let the node go
    /// on (M-13 OPEN-2).
    WalletPolicy(WalletPolicyError),
    /// The send queue's directory could not be established as a place only
    /// this account may write to, so no queued request was read and nothing
    /// was signed.
    ///
    /// ADDED 2026-12-03 cycle 15 (Codex Cycle 14, Priority 0A). The consumer
    /// used to read and sign whatever was in that directory, having checked
    /// only that it was a directory and not a symbolic link. This is the
    /// fail-closed half: a queue whose boundary cannot be established is not
    /// consumed.
    SendQueueUnsafe(String),
    /// The send queue could not be LISTED, so what is in it is unknown.
    ///
    /// Distinct from [`SendQueueUnsafe`], which is about who may write to the
    /// directory. This one is the cycle-17 review's finding: `ids_of_kind`
    /// turned a native listing error into an empty vector, and
    /// `process_send_requests` then marked journal recovery complete without
    /// having replayed anything. An unreadable queue is not an empty queue,
    /// and a round that cannot see the queue signs nothing.
    SendQueueUnreadable(String),
    /// A JOURNAL IN THE SEND QUEUE HAS NO VERIFIED TERMINAL DISPOSITION, so
    /// recovery has not completed and this node will sign nothing new.
    ///
    /// CYCLE 19, PRIORITY 1. Distinct from [`SendQueueUnreadable`], which is
    /// about a scan that failed. This one is the case the cycle-18 review
    /// named that cycle 18 had no state for: THE SCAN SUCCEEDED, and a
    /// journal it found could not be read, does not parse, or sits beside an
    /// answer this node cannot read -- so what that signed transaction did,
    /// or what its caller was told, is unknown.
    ///
    /// It is reported once per spell, not once per round, and it clears by
    /// itself the moment a round resolves everything it finds.
    SendRecoveryUnresolved(String),
    /// A temporary left beside the wallet by an interrupted commit could not be
    /// removed, so the node did not start.
    ///
    /// Cycle 18, Priority 3: "Define and implement safe recovery behavior for
    /// the remaining interruption window." `stage_volatile` makes a staged
    /// temporary die with its process, but the delete-on-close mark has to come
    /// off one syscall before the rename, and a kill inside that window leaves
    /// the file behind -- holding PLAINTEXT on the `wallet decrypt` path.
    /// `fs_atomic::remove_stale_temp` removes it at startup. This is what is
    /// reported when it cannot, and the node refuses to run rather than leave
    /// an unexplained object next to the wallet.
    WalletTempNotRemoved(String),
}

impl NodeError {
    /// Whether this is the chain's single-writer lock being held by another
    /// process, rather than anything being wrong with the directory.
    ///
    /// A caller that has somewhere else to get the answer — `status` can ask
    /// the running node over its local query interface — should do that
    /// instead of reporting a failure, because contention is EVIDENCE THAT A
    /// NODE IS RUNNING and not a fault.
    ///
    /// The discriminator is the `Debug` form of
    /// `econ_chain::ChainIntegrationError::LockContention`, which
    /// [`Node::open_with_lock_wait`] flattens into [`NodeError::Chain`]. That
    /// coupling is a string, so it is asserted against a genuinely contended
    /// open rather than trusted: see `lock_contention_is_reported_as_such` in
    /// this module's tests. If the formatting ever changes, that test fails
    /// rather than this predicate quietly returning false for ever.
    pub fn is_lock_contention(&self) -> bool {
        matches!(self, NodeError::Chain(s) if s.starts_with("LockContention"))
    }
}

impl core::fmt::Display for NodeError {
    /// A sentence an operator can act on (Phase 125).
    ///
    /// These messages are the node's whole diagnostic surface for a failure to
    /// start, and they are read by people who have not seen the source. Each one
    /// says what failed and what to do about it; none of them carries a path, a
    /// key, or an unbounded amount of operator input.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            NodeError::Config(e) => write!(f, "{e}"),
            // THE "ANOTHER NODE" HINT IS NOT UNIVERSAL, and attaching it to a
            // failure it cannot explain is the defect cycle 10 measured on the
            // approved binary: LR103, "it blames another node, which is the
            // message the operator sees". `node-lock-race.tests.ps1` LR303
            // forbids this exact phrase for that reason.
            //
            // `Chain` carries more than one condition. The hint is true of
            // contention and FALSE of a read-only refusal, where no other
            // process is involved at all: the chain is simply not there yet, or
            // is mid-recovery. The authoritative run of 2026-12-02T08:48:55Z
            // printed it from a `status` on a data directory whose chain had
            // never been created, sending the operator to stop a node that did
            // not exist. The payload already says what to run.
            // CYCLE 13 adds the third condition, for the same reason the
            // second one is here: a lock that could not be ATTEMPTED is not a
            // lock someone else holds, and telling the operator to stop a node
            // is advice that cannot help a read-only filesystem or a
            // permissions problem (Codex Cycle 12).
            NodeError::Chain(detail) => {
                if let Some(why) = detail.strip_prefix("WouldModifyReadOnly: ") {
                    write!(
                        f,
                        "this command does not change anything, and reporting on the chain in this data directory would have had to: {why}"
                    )
                } else if let Some(why) = detail.strip_prefix("ChainLockUnavailable: ") {
                    write!(
                        f,
                        "this data directory's lock could not be taken, and not because another node holds it: {why}"
                    )
                } else {
                    write!(
                        f,
                        "the chain in this data directory could not be opened ({detail}). If another node is already running on it, stop that one first."
                    )
                }
            }
            NodeError::Wallet(detail) => write!(
                f,
                "the wallet in this data directory could not be opened ({detail}). \
                 Restore wallet.vwlt from a backup if it is damaged."
            ),
            NodeError::WalletBusy => write!(
                f,
                "the wallet in this data directory is in use by another Veltris process — \
                 usually this directory's node, which is running. Nothing is wrong with the \
                 wallet: do not restore it or delete its lock file. Ask the running node \
                 instead (`veltris-node status` and `veltris-node address` do, as the account \
                 that runs it), or stop that process first."
            ),
            NodeError::Explorer(detail) => write!(
                f,
                "the explorer index could not be built ({detail}). Deleting \
                 explorer.vexi costs a rebuild and nothing else."
            ),
            NodeError::Listener(what) => write!(
                f,
                "could not {what}. The port is most likely already in use, or \
                 bind_address is not an address this host owns."
            ),
            NodeError::SendQueueUnsafe(why) => write!(
                f,
                "the send queue in this data directory is not a place only you can write to,                  so no queued request was read and nothing was signed: {why}. Move the data                  directory somewhere only your account may write, or remove the send                  directory and let this node create it."
            ),
            NodeError::SendQueueUnreadable(why) => write!(
                f,
                "the send queue in this data directory could not be listed, so what is \
                 waiting in it is unknown and nothing was signed this round: {why}. An \
                 unreadable queue is not an empty one: journal recovery stays pending \
                 until a complete scan succeeds, and it will be retried."
            ),
            NodeError::SendRecoveryUnresolved(why) => write!(
                f,
                "this node will not sign anything until a journaled send is accounted for, \
                 and one is not: {why} A journal is this node's record that a transaction \
                 was signed; while one of them has no established outcome, signing a new \
                 request could build a second transaction for work that may already be in \
                 flight. Nothing was signed this round and nothing was deleted. Look at \
                 the file named above in the node's send directory."
            ),
            NodeError::WalletTempNotRemoved(why) => write!(
                f,
                "a temporary file beside the wallet could not be removed, so this node did \
                 not start: {why}. A file of that name is what an interrupted wallet write \
                 leaves behind, and on the decrypt path it holds the wallet's PLAINTEXT, so \
                 it is not left in place. The wallet itself is untouched and still the file \
                 it was. Find out what put it there, remove it, and start the node again."
            ),
            NodeError::ExperimentalRefused(what) => write!(
                f,
                "this node.toml asks for {what}, which is EXPERIMENTAL and has not been \
                 reviewed or approved for use. It is refused rather than started: nothing \
                 is wrong with this directory, the port, or the wallet. Remove that section \
                 from node.toml and the node starts normally. A configuration key is not \
                 how an unreviewed network surface gets turned on."
            ),
            NodeError::Hardening(what) => write!(f, "the hardening bounds are unusable: {what}"),
            NodeError::BadPeer(entry) => write!(
                f,
                // The same correction as ConfigError::BadAddress in config.rs, and
                // for the same measured reason: only a literal IP parses here, so
                // "host" sends a reader to try a DNS name and get this message
                // again. Both copies say IP now; if one is ever changed, change
                // the other, because an operator sees whichever fires first.
                "`{entry}` is not a usable peer address. Use `IP:port`, or a bare \
                 IP address to accept this node's own default ports. Names are not \
                 resolved, so `localhost` and DNS hostnames are refused here too, \
                 and a `.onion` address needs a build with Tor support."
            ),
            NodeError::Payout { detail, network } => write!(
                f,
                "payout_address is not usable on this network ({detail}). It must \
                 be a {network} address — run `veltris-node address` to see this node's own."
            ),
            NodeError::Unavailable => write!(
                f,
                "an internal lock was poisoned by an earlier panic; restart the node"
            ),
            NodeError::WalletPolicy(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for NodeError {}

impl From<ConfigError> for NodeError {
    fn from(e: ConfigError) -> NodeError {
        NodeError::Config(e)
    }
}

impl From<WalletPolicyError> for NodeError {
    fn from(e: WalletPolicyError) -> NodeError {
        NodeError::WalletPolicy(e)
    }
}

/// A safe status view. Carries no key material and no path.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NodeStatus {
    /// The network identifier.
    pub network: &'static str,
    /// The genesis identity, hex.
    pub genesis: String,
    /// Active economic height.
    pub height: u64,
    /// Active economic tip, hex.
    pub tip: String,
    /// Coins issued so far, in Stardust.
    pub issuance: u64,
    /// Transactions in the mempool.
    pub mempool: usize,
    /// The node wallet's confirmed balance.
    pub wallet_confirmed: u64,
    /// The node wallet's spendable balance.
    pub wallet_available: u64,
    /// Height the explorer index has reached, if it runs.
    pub indexed_height: Option<u64>,
    /// The header+body listener address, if it runs.
    pub p2p: Option<String>,
    /// The relay listener address, if it runs.
    pub relay: Option<String>,
    /// Configured peers.
    pub peers: usize,
    /// Whether hardening is enabled.
    pub hardened: bool,
    /// Live inbound connections across hardened listeners.
    pub connections: u64,
    /// Seconds since start.
    pub uptime: u64,
    /// The compact target the TIP BLOCK satisfied, as it appears in its
    /// header. `None` only if the tip's header could not be read.
    ///
    /// NOT the next target. See `Node::status`.
    pub tip_nbits: Option<u32>,
    /// The same value expanded to its 256-bit form, hex, for an operator who
    /// wants to compare it with a hash by eye.
    pub tip_target: Option<String>,
    /// Whether this node is configured to mine. Reported because "my hashrate
    /// is zero" and "I am not mining" are different problems with the same
    /// symptom.
    pub mining: bool,
}

/// The chain a node owns and everything reads through.
struct SharedChain(Arc<Mutex<EconomicChain>>);

impl ChainSource for SharedChain {
    fn with_chain(&self, f: &mut dyn FnMut(&EconomicChain) -> Vec<u8>) -> Option<Vec<u8>> {
        let guard = self.0.lock().ok()?;
        Some(f(&guard))
    }
}

/// An integrated node.
pub struct Node {
    config: NodeConfig,
    /// The network this node runs, resolved from `config.network`.
    profile: NetworkProfile,
    chain: Arc<Mutex<EconomicChain>>,
    mempool: Arc<Mutex<Mempool>>,
    wallet: Wallet,
    /// How the wallet was allowed to open (M-13 OPEN-2).
    wallet_access: WalletAccess,
    explorer: Option<Explorer>,
    relay_state: TxRelayState,
    /// Outbound retry scheduling per operation (H-5): a configured peer whose
    /// session failed is skipped by that operation for a cooldown.
    header_peers: sync::PeerSchedule,
    body_peers: sync::PeerSchedule,
    relay_peers: sync::PeerSchedule,
    /// Transactions clients delivered to the relay listener (C-1a), waiting to
    /// be admitted on this node's thread.
    push_inbox: Arc<PushInbox>,
    /// What this node has offered each relay peer (C-1a).
    announce: push::AnnounceLedger,
    /// Blocks clients delivered to the block listener (C-1a, P2P-2), waiting to
    /// be judged on this node's thread.
    block_inbox: Arc<BlockInbox>,
    /// Which blocks this node has offered each block peer (C-1a, P2P-2).
    block_announce: push::AnnounceLedger,
    /// Pushed blocks judged and refused, so a repeat costs no second hash.
    rejected_blocks: push::RejectedBlocks,
    /// When a peer last answered a header request with a real `Headers` reply.
    /// Local operational state for `send` readiness; nothing else reads it.
    last_peer_answered: Option<Instant>,
    /// Live synchronization counters, shared with every `ObserveHandle`.
    ///
    /// The node loop writes them; readers only read. `last_peer_answered`
    /// above stays exactly as it was, so the send path is untouched.
    sync_counters: Arc<observe::SyncCounters>,
    /// Whether journaled sends have been re-admitted since this node opened.
    ///
    /// CYCLE 19, PRIORITY 1: "Block new signing until recovery is
    /// conclusively complete." This is now set ONLY when a scan of the queue
    /// succeeded AND every journal it found reached a verified terminal
    /// disposition. Cycle 18 set it when the send directory was absent, and
    /// again after a journal was merely HANDLED -- including when it was
    /// unreadable, which is the one case where what a signed transaction may
    /// do is least known.
    send_recovered: bool,
    /// THE HIGHEST TOMBSTONE `seq` THIS PROCESS HAS ESTABLISHED, cached.
    ///
    /// ===== CYCLE 24, PRIORITY 5 =====
    ///
    /// `tombstone_operation` opened with `all_tombstones(queue)?`, which
    /// OPENS AND PARSES EVERY `.tomb` FILE on disk, to compute one number:
    /// `max(seq) + 1`. Retirement records are permanent by Cycle 23's
    /// decision, so that read grows with every payment the node has ever
    /// retired. MEASURED on this host before the change: one retirement cost
    /// 47 seconds at 1,259 records and 221 seconds at 5,517, against 36
    /// milliseconds at one. The total cost of N retirements was quadratic in
    /// N, and a payment nobody could retire inside four minutes is a payment
    /// whose caller has given up.
    ///
    /// A `Cell` because `prune_send_dir` takes `&self`, and the alternative
    /// -- making four call sites and their callers `&mut` -- would have
    /// touched far more of this module than the fault does.
    ///
    /// COLD MEANS SCAN. `None` makes the next retirement do the full
    /// authoritative scan exactly as before, and every path that does not
    /// end in a committed tombstone puts it back to `None`. So a process
    /// start, a refused publication, a reconciliation with an existing
    /// occupant and any error all fall back to reading the directory.
    tomb_seq_high: std::cell::Cell<Option<u64>>,
    /// Whether the outstanding-recovery refusal has already been reported, so
    /// the run loop says it once per spell rather than once per iteration.
    /// Cleared the moment recovery completes. CYCLE 19.
    send_recovery_reported: Option<String>,
    /// Why recovery is still outstanding, when it is, so the run loop reports
    /// it once instead of once per iteration.
    ///
    /// CYCLE 19. `Some` means at least one journal has no verified terminal
    /// disposition. Nothing is signed while it is `Some`, and the string is
    /// what an operator is told to look at.
    send_recovery_unresolved: Option<String>,
    /// Whether the send queue's boundary has already been reported as
    /// unestablishable, so the run loop says it once rather than every
    /// iteration.
    send_queue_refused: bool,
    builder: BlockTemplateBuilder,
    payout: Address,
    p2p: Option<BodyNetService>,
    #[cfg(feature = "experimental-ap1")]
    ap1: Option<crate::anonymous_admission::runtime::LocalRuntime>,
    #[cfg(feature = "experimental-ap1")]
    ap1_deferred: Option<Arc<ap1::DeferredInbox>>,
    #[cfg(feature = "experimental-ap1")]
    ap1_ingress: Option<crate::anonymous_admission::ingress::LocalIngress>,
    relay: Option<TxRelayService>,
    /// The read-only operator surface, when it runs (Phase 126).
    observe: Option<observe::ObserveServer>,
    /// Peer listeners only. The operator surface keeps its own context so that
    /// `connections` stays a count of *peers* — folding monitoring traffic into
    /// it would make the number mean nothing.
    hardening: Vec<SharedHardening>,
    started: Instant,
    sync_locks: sync::LockStats,
    relay_locks: sync::LockStats,
    mining_locks: sync::LockStats,
}

impl Node {
    // -- first run ---------------------------------------------------------

    /// Prepare a data directory for first use: create it, generate `node.toml`,
    /// create the wallet with a fresh key, and point mining at that key.
    ///
    /// `wallet` is the explicit wallet encryption choice (M-13 OPEN-2). A new
    /// directory needs one — there is no default — and it is recorded in
    /// `node.toml`. On an initialised directory it may be omitted, or must match
    /// what `node.toml` already says; `init` never changes an existing
    /// directory's policy.
    ///
    /// Idempotent — running it against an initialized directory reports what is
    /// already there rather than overwriting anything.
    pub fn init(
        data_dir: &Path,
        wallet: Option<WalletEncryption>,
    ) -> Result<(NodeConfig, Address, bool), NodeError> {
        Node::init_for(data_dir, &testnet::profile(), wallet)
    }

    /// [`Node::init_for`] with no passphrase: a plaintext wallet only.
    pub fn init_for(
        data_dir: &Path,
        profile: &NetworkProfile,
        wallet: Option<WalletEncryption>,
    ) -> Result<(NodeConfig, Address, bool), NodeError> {
        Node::init_for_with(data_dir, profile, wallet, None)
    }

    /// [`Node::init`] for a chosen network, with the wallet passphrase if the
    /// wallet is encrypted. `profile` decides only what a *new* directory is
    /// created for; an existing one keeps the network its `node.toml` names.
    ///
    /// `passphrase` is consumed by the single wallet open: for a new
    /// `passphrase` directory it is the passphrase being set, and the wallet is
    /// created encrypted directly; for an existing encrypted wallet it unlocks
    /// it. It is refused for a plaintext wallet, and its absence is refused for
    /// an encrypted one — before anything is written.
    pub fn init_for_with(
        data_dir: &Path,
        profile: &NetworkProfile,
        wallet: Option<WalletEncryption>,
        passphrase: Option<Passphrase>,
    ) -> Result<(NodeConfig, Address, bool), NodeError> {
        // Every refusal here happens before anything is written: no directory,
        // no node.toml, no wallet.
        let access = Node::init_access(data_dir, profile, wallet)?;
        check_credential(access, passphrase.is_some())?;
        if access == WalletAccess::CreateEncrypted
            && !passphrase
                .as_ref()
                .is_some_and(Passphrase::meets_setting_minimum)
        {
            return Err(WalletPolicyError::PassphraseLength {
                min: crate::econ_wallet_store::PASSPHRASE_MIN_SET_BYTES,
                max: crate::econ_wallet_store::PASSPHRASE_MAX_BYTES,
            }
            .into());
        }
        let path = NodeConfig::path_in(data_dir);
        if !path.exists() {
            let choice = wallet.ok_or(WalletPolicyError::ChoiceRequired)?;
            let mut config = NodeConfig::for_network(profile, data_dir)?;
            config.wallet = Some(WalletSettings {
                encryption: choice,
                signing: None,
            });
            config.validate()?;
            return Node::init_fresh(data_dir, config, profile, access, passphrase);
        }
        let config = NodeConfig::load(&path)?;
        Node::prepare(data_dir, config, false, true, passphrase)
    }

    /// The fresh half of [`Node::init_for_with`]: the wallet first, then
    /// `node.toml`, written last and only once. `node.toml` is what makes a
    /// directory initialised, so a failure anywhere before it leaves no
    /// `node.toml` — never one that claims a node whose wallet does not exist.
    ///
    /// Nothing that existed before this call is removed. On failure the only
    /// clean-up is `node.toml` if this call created it (it is opened
    /// create-new, so it cannot be someone else's), and the data directory if
    /// this call created it and it is still empty. A wallet file is never
    /// deleted: one created before a later failure holds no address anyone has
    /// been shown, is not an initialised node without `node.toml`, and is used
    /// by the next `init` under the same policy.
    fn init_fresh(
        data_dir: &Path,
        mut config: NodeConfig,
        profile: &NetworkProfile,
        access: WalletAccess,
        passphrase: Option<Passphrase>,
    ) -> Result<(NodeConfig, Address, bool), NodeError> {
        let dir_was_new = !data_dir.exists();
        std::fs::create_dir_all(data_dir).map_err(|_| NodeError::Listener("create data dir"))?;
        // A DATA DIRECTORY WE CREATE IS OURS TO MAKE PRIVATE (first hosted Linux
        // run, 2026-12-20). `create_dir_all` takes the umask, so on a stock Linux
        // host this directory came out 0755: group and other could list the
        // wallet, the chain and the backups beside them. The wallet FILE is 0600,
        // so no key was exposed -- but the project's own backup control reads the
        // directory's mode and refuses to write a backup into one that grants
        // group or other access, which is why five `wallet encrypt`/`decrypt`
        // tests failed on Linux and none on Windows, where the directory is
        // private from the start. The control was right and `init` was wrong.
        //
        // `migrate.rs` and `send.rs` already create their own directories with
        // `DirBuilder::mode(0o700)`; this is the same rule for the directory that
        // holds everything else.
        //
        // Only when WE created it. An existing directory is the operator's, and
        // silently tightening it would be deciding something that is theirs. And
        // the mode is read back rather than assumed, because a `set_permissions`
        // that reports success on a filesystem which ignores modes would leave
        // this claiming a privacy it had not obtained -- the same contract the
        // Windows side keeps in `win_private`.
        #[cfg(unix)]
        if dir_was_new {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| NodeError::Listener("make the data dir private"))?;
            let mode = std::fs::metadata(data_dir)
                .map_err(|_| NodeError::Listener("read back the data dir mode"))?
                .permissions()
                .mode()
                & 0o777;
            if mode & 0o077 != 0 {
                return Err(NodeError::Listener(
                    "the data dir could not be made private to this account",
                ));
            }
        }
        let created = (|| {
            let wallet = open_wallet(&config, profile, access, passphrase, ChainAccess::ReadWrite)?;
            let address = wallet.addresses()[0];
            config.mining.payout_address = address.encode();
            write_new_config(&NodeConfig::path_in(data_dir), &config)?;
            Ok(address)
        })();
        match created {
            Ok(address) => Ok((config, address, true)),
            Err(e) => {
                if dir_was_new {
                    // Removes the directory only if it is empty.
                    let _ = std::fs::remove_dir(data_dir);
                }
                Err(e)
            }
        }
    }

    /// How [`Node::init_for_with`] would use the wallet — and so which
    /// passphrase, if any, it needs — from `node.toml` and the wallet file
    /// alone: no secret, no key derivation, nothing written. Refuses what
    /// `init` would refuse before writing anything.
    pub fn init_access(
        data_dir: &Path,
        profile: &NetworkProfile,
        wallet: Option<WalletEncryption>,
    ) -> Result<WalletAccess, NodeError> {
        // A network that cannot run yet gets no directory, no node.toml, and
        // no key.
        if let Some(reason) = profile.unavailable_reason() {
            return Err(NodeError::Config(ConfigError::NetworkUnavailable {
                network: profile.id,
                reason,
            }));
        }
        let path = NodeConfig::path_in(data_dir);
        if !path.exists() {
            let choice = wallet.ok_or(WalletPolicyError::ChoiceRequired)?;
            let file = wallet_policy::wallet_file(&NodeConfig::for_dir(data_dir).wallet_path())?;
            return Ok(wallet_policy::decide(Some(choice), profile, file, true)?);
        }
        let mut config = NodeConfig::load(&path)?;
        if let Some(asked) = wallet {
            if config.wallet_encryption() != Some(asked) {
                return Err(WalletPolicyError::InitDoesNotChangePolicy {
                    asked,
                    config: config.wallet_encryption(),
                }
                .into());
            }
        }
        config.data_dir = data_dir.to_path_buf();
        Ok(wallet_policy::check(&config, &config.profile()?, true)?)
    }

    /// The configuration and payout address of an **initialised** data
    /// directory, for the commands that use one (`start`, `status`,
    /// `address`). Unlike [`Node::init`] it never creates anything: a directory
    /// without `node.toml`, or without a wallet file, is refused.
    pub fn init_existing(data_dir: &Path) -> Result<(NodeConfig, Address, bool), NodeError> {
        Node::init_existing_with(data_dir, None)
    }

    /// [`Node::init_existing`] with the passphrase of an encrypted wallet,
    /// consumed by its single open.
    pub fn init_existing_with(
        data_dir: &Path,
        passphrase: Option<Passphrase>,
    ) -> Result<(NodeConfig, Address, bool), NodeError> {
        let config = Node::load_initialized(data_dir)?;
        Node::prepare(data_dir, config, false, false, passphrase)
    }

    /// The configuration of an **initialised** data directory, without opening
    /// its wallet: for the commands that then open the node (and so the wallet)
    /// exactly once, and for deciding which passphrase, if any, they need.
    /// Never creates anything.
    pub fn load_initialized(data_dir: &Path) -> Result<NodeConfig, NodeError> {
        let path = NodeConfig::path_in(data_dir);
        if !path.exists() {
            return Err(WalletPolicyError::NotInitialized {
                dir: data_dir.display().to_string(),
            }
            .into());
        }
        let mut config = NodeConfig::load(&path)?;
        config.data_dir = data_dir.to_path_buf();
        Ok(config)
    }

    /// The wallet policy check, the wallet, and the payout address, for
    /// [`Node::init_for`] and [`Node::init_existing`].
    fn prepare(
        data_dir: &Path,
        mut config: NodeConfig,
        created: bool,
        may_create: bool,
        passphrase: Option<Passphrase>,
    ) -> Result<(NodeConfig, Address, bool), NodeError> {
        config.data_dir = data_dir.to_path_buf();
        let network = config.profile()?;
        let access = wallet_policy::check(&config, &network, may_create)?;
        let wallet = open_wallet(
            &config,
            &network,
            access,
            passphrase,
            ChainAccess::ReadWrite,
        )?;
        let address = wallet.addresses()[0];
        if config.mining.payout_address.is_empty() {
            config.mining.payout_address = address.encode();
            config.save(&NodeConfig::path_in(data_dir))?;
        }
        Ok((config, address, created))
    }

    /// How this configuration's wallet may be used, from `node.toml` and the
    /// wallet file alone — no secret, no key derivation, nothing written. For
    /// `check`, and for the legacy warning every command prints.
    pub fn wallet_access_for(config: &NodeConfig) -> Result<WalletAccess, NodeError> {
        let profile = config.profile()?;
        Ok(wallet_policy::check(config, &profile, false)?)
    }

    // -- open --------------------------------------------------------------

    /// Open a node from a validated configuration. Does not bind any listener;
    /// call [`Node::start`] for that. With no passphrase: an encrypted wallet is
    /// refused (use [`Node::open_with`]).
    pub fn open(config: NodeConfig) -> Result<Node, NodeError> {
        Node::open_with(config, None)
    }

    /// [`Node::open`] with the passphrase of an encrypted wallet. The wallet is
    /// opened exactly once — one key derivation — and the passphrase is consumed
    /// by that open. A passphrase for a plaintext wallet is refused, as is a
    /// missing one for an encrypted wallet, before the chain is opened.
    pub fn open_with(
        config: NodeConfig,
        passphrase: Option<Passphrase>,
    ) -> Result<Node, NodeError> {
        Node::open_with_lock_wait(config, passphrase, Duration::ZERO)
    }

    /// [`Node::open_with`], but waiting up to `lock_wait` for the chain's
    /// single-writer lock before refusing.
    ///
    /// Only `start` passes a non-zero budget. Every read-only verb passes
    /// [`Duration::ZERO`], which is the behaviour this method had before the
    /// parameter existed. See [`crate::frozen_runtime::FrozenDirLock::acquire_within`].
    pub fn open_with_lock_wait(
        config: NodeConfig,
        passphrase: Option<Passphrase>,
        lock_wait: Duration,
    ) -> Result<Node, NodeError> {
        Node::open_with_access(config, passphrase, lock_wait, ChainAccess::ReadWrite)
    }

    /// As [`Node::open_with_lock_wait`], stating whether this open may change
    /// what is on disk.
    ///
    /// [`ChainAccess::ReadOnly`] is for the reporting commands. It refuses
    /// rather than initialising a chain, installing a pending reorganisation,
    /// or creating a wallet — see
    /// [`EconomicChain::open_within_with_access`] and the wallet note in
    /// `open_wallet`. Added 2026-12-02; `status` used to reach this function
    /// in read-write mode.
    pub fn open_with_access(
        config: NodeConfig,
        passphrase: Option<Passphrase>,
        lock_wait: Duration,
        access: ChainAccess,
    ) -> Result<Node, NodeError> {
        config.validate()?;
        // Resolved before the chain is opened, so a network that cannot run is
        // refused without creating its chain directory or taking its lock.
        let profile = config.profile()?;
        // The wallet policy against the wallet file, before the chain is opened
        // or anything is created: a mismatch, a missing choice, or an encrypted
        // credential that is missing or not needed stops here (M-13 OPEN-2).
        let wallet_access = wallet_policy::check(&config, &profile, false)?;
        check_credential(wallet_access, passphrase.is_some())?;
        let chain_config = profile
            .chain_config()
            .map_err(|e| NodeError::Chain(e.to_string()))?;
        let chain = EconomicChain::open_within_with_access(
            chain_config,
            &config.chain_dir(),
            lock_wait,
            access,
        )
        .map_err(|e| match e {
            // THE ONE VARIANT WHOSE PAYLOAD IS A SENTENCE FOR THE
            // OPERATOR, not a value for a developer. `{e:?}` would
            // wrap it in the variant name and escape every separator
            // in the two Windows paths it names, turning an
            // instruction into a debug dump. The prefix is kept so
            // the `Display` arm can recognise it.
            crate::econ_chain::ChainIntegrationError::WouldModifyReadOnly(why) => {
                NodeError::Chain(format!("WouldModifyReadOnly: {why}"))
            }
            // THE SECOND VARIANT WHOSE PAYLOAD IS A SENTENCE, and the
            // second whose prefix the `Display` arm recognises. It must
            // NOT fall through to `{other:?}`: that would make it start
            // with `ChainLockUnavailable(` rather than
            // `ChainLockUnavailable: `, so `Display` would not match it
            // and the operator would be told to stop a node again --
            // which is precisely the bug, reintroduced by the fix.
            crate::econ_chain::ChainIntegrationError::ChainLockUnavailable(why) => {
                NodeError::Chain(format!("ChainLockUnavailable: {why}"))
            }
            other => NodeError::Chain(format!("{other:?}")),
        })?;

        let mut mempool = Mempool::new(MempoolConfig::default(), profile.chain_id);
        let tip = chain.economic_tip();
        mempool.update_chain(chain.utxo_set().clone(), tip.height, &[], &[]);

        let mut wallet = open_wallet(&config, &profile, wallet_access, passphrase, access)?;
        // Wallet state is never stored: it is re-derived from the chain, so a
        // stale file can never contradict consensus.
        wallet.sync_from_chain_state(&chain);
        wallet.sync_mempool(&mempool);

        // The same rule `check` applies, through the same function, so a
        // configuration this refuses can never be one `check` called valid.
        let payout = match configured_payout(&config, &profile)? {
            Some(address) => address,
            None => wallet.addresses()[0],
        };
        let builder = BlockTemplateBuilder::new(TemplateConfig {
            payout_pkh: payout.pkh(),
            payout_output_type: payout.output_type(),
            coinbase_tag: config.mining.tag_bytes(),
            ..TemplateConfig::default()
        });

        let explorer = if config.services.explorer_enabled {
            Some(open_index(&config, &chain, &profile)?)
        } else {
            None
        };

        Ok(Node {
            profile,
            chain: Arc::new(Mutex::new(chain)),
            mempool: Arc::new(Mutex::new(mempool)),
            wallet,
            wallet_access,
            explorer,
            relay_state: TxRelayState::new(TxRelayOpts::default()),
            header_peers: sync::PeerSchedule::default(),
            body_peers: sync::PeerSchedule::default(),
            relay_peers: sync::PeerSchedule::default(),
            push_inbox: Arc::new(PushInbox::new(PushLimits::default())),
            announce: push::AnnounceLedger::new(push::AnnounceLimits::default()),
            block_inbox: Arc::new(BlockInbox::new(BlockPushLimits::default())),
            // Catch-up planning already stops once a peer has the tip, so this
            // only keeps a declined block from being re-offered every round —
            // briefly, so a transient decline (a full inbox) does not stall it.
            block_announce: push::AnnounceLedger::new(push::AnnounceLimits {
                per_round: push::BLOCK_OFFERS_PER_ROUND,
                ttl: Duration::from_secs(30),
                no_push_ttl: Duration::from_secs(600),
                max_entries: 4_096,
            }),
            rejected_blocks: push::RejectedBlocks::new(Duration::from_secs(600), 4_096),
            last_peer_answered: None,
            sync_counters: Arc::new(observe::SyncCounters::new()),
            send_recovered: false,
            tomb_seq_high: std::cell::Cell::new(None),
            send_recovery_unresolved: None,
            send_recovery_reported: None,
            send_queue_refused: false,
            builder,
            payout,
            p2p: None,
            #[cfg(feature = "experimental-ap1")]
            ap1: None,
            #[cfg(feature = "experimental-ap1")]
            ap1_deferred: None,
            #[cfg(feature = "experimental-ap1")]
            ap1_ingress: None,
            relay: None,
            observe: None,
            hardening: Vec::new(),
            started: Instant::now(),
            sync_locks: sync::LockStats::default(),
            relay_locks: sync::LockStats::default(),
            mining_locks: sync::LockStats::default(),
            config,
        })
    }

    /// Open a node from an initialised `data_dir`. Never initialises one: a
    /// new directory needs an explicit wallet encryption choice, which only
    /// [`Node::init`] takes.
    ///
    /// The wallet is opened once, by [`Node::open`]; the directory is only
    /// checked and its configuration loaded first.
    pub fn open_dir(data_dir: &Path) -> Result<Node, NodeError> {
        Node::open_dir_with(data_dir, None)
    }

    /// [`Node::open_dir`] with the passphrase of an encrypted wallet.
    pub fn open_dir_with(
        data_dir: &Path,
        passphrase: Option<Passphrase>,
    ) -> Result<Node, NodeError> {
        let config = Node::load_initialized(data_dir)?;
        Node::open_with(config, passphrase)
    }

    // -- services ----------------------------------------------------------

    /// Bind every enabled listener, **always through a hardened constructor**.
    /// Returns the addresses actually bound.
    ///
    /// Turning hardening off does not switch to an unhardened listener: it
    /// widens the bounds to their permissive defaults. There is no code path in
    /// a node that binds a listener with no gate at all.
    pub fn start(&mut self) -> Result<Vec<SocketAddr>, NodeError> {
        // CRASH RECOVERY FOR THE WALLET'S COMMIT WINDOW, BEFORE ANYTHING ELSE
        // (cycle 18, Priority 3).
        //
        // `fs_atomic::stage_volatile` makes a staged wallet temporary die with
        // the process that staged it -- W140 measures a child killed before
        // the commit leaving nothing behind. The delete-on-close mark has to
        // come off one syscall before the rename, though, and W140 measures
        // that window too: a kill there leaves the temporary on disk, and on
        // the `wallet decrypt` path those bytes are the wallet's PLAINTEXT.
        //
        // Until this cycle the only thing that removed such a file was the
        // NEXT wallet save. A participant whose `wallet decrypt` was
        // interrupted and who then simply ran the node left it there
        // indefinitely. This is the recovery the directive asks for, and it
        // runs before any listener binds so that it is not waiting on a
        // successful startup.
        //
        // IT IS NOT A READ-ONLY PATH. `start` binds listeners and takes the
        // writer's role; `status` does not come through here. That distinction
        // is the cycle-12 finding, and it is kept.
        if let Err(e) = crate::fs_atomic::remove_stale_temp(&self.config.wallet_path()) {
            return Err(NodeError::WalletTempNotRemoved(e.to_string()));
        }
        let mut bound = Vec::new();
        let limits = if self.config.hardening.enabled {
            self.config.hardening.limits()
        } else {
            permissive_limits()
        };

        if self.config.services.p2p_enabled {
            let identity = {
                let chain = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
                FrozenIdentity::for_chain(chain.frozen_chain())
            };
            let source: Arc<dyn ChainSource> = Arc::new(SharedChain(Arc::clone(&self.chain)));
            let h = Hardening::shared(ServiceKind::BlockBodies, limits)
                .map_err(NodeError::Hardening)?;
            let svc = BodyNetService::bind_source_with_push(
                source,
                identity,
                self.config.bind(self.config.services.p2p_port),
                BodyNetConfig::default(),
                Some(Arc::clone(&h)),
                Arc::clone(&self.block_inbox),
            )
            .map_err(|_| NodeError::Listener("bind p2p listener"))?;
            bound.push(svc.local_addr());
            self.hardening.push(h);
            self.p2p = Some(svc);
        }

        if self.config.services.relay_enabled {
            let h =
                Hardening::shared(ServiceKind::TxRelay, limits).map_err(NodeError::Hardening)?;
            let svc = TxRelayService::bind_with_push(
                Arc::clone(&self.mempool),
                self.config.bind(self.config.services.relay_port),
                TxRelayConfig::default(),
                Some(Arc::clone(&h)),
                Arc::clone(&self.push_inbox),
            )
            .map_err(|_| NodeError::Listener("bind relay listener"))?;
            bound.push(svc.local_addr());
            self.hardening.push(h);
            self.relay = Some(svc);
        }

        // THE EXPERIMENTAL ANONYMOUS INGRESS IS REFUSED, NOT STARTED
        // (Cycle 13; Codex Cycle 12 recorded this surface as NOT VERIFIED).
        //
        // WHAT WAS HERE AND WHY IT MATTERED. This branch read
        // `config.tor.ingress` and, when present, generated a connector
        // credential and bound the anonymous-admission ingress's TCP
        // listeners. Two things made that an exposure rather than a
        // laboratory switch:
        //
        //   * the gate was a NODE.TOML KEY. Anything a participant can write
        //     into a configuration file is not a deliberate enablement of an
        //     unreviewed network surface; it is a default waiting to be typed.
        //   * the cargo feature was no protection either, because the SHIPPED
        //     CLIENT IS BUILT WITH IT. `.github/workflows/open6-windows.yml`
        //     declares EXPECTED_FEATURES: "experimental-ap1", and
        //     FM503/FM506 measure the consequence in the executable: the
        //     admission code is absent from a default build and present in the
        //     release one. So "it is behind an experimental feature" was true
        //     and irrelevant.
        //
        // Nothing has reviewed this surface. The directive's rule for that is
        // to fail closed, so a configuration that asks for it is refused and
        // told so plainly. `start_ap1_local_ingress` is untouched and remains
        // reachable from a test that calls it deliberately
        // (`ap1_transport_tests.rs`), which is the difference between a
        // surface a laboratory can drive and one a config key turns on.
        // THE REFUSAL MOVED, AND IT IS NO LONGER HERE.
        //
        // Cycle 14, Codex Cycle 13: this check ran AFTER the two binds above
        // and after `Node::open` had opened the chain stores and taken the
        // data-directory lock. It is now the first statement of
        // `NodeConfig::validate`, which every entry point passes through
        // before anything is opened, so a configuration that asks for this
        // surface never reaches a store, a lock or a listener.
        //
        // NOTHING WAS LEFT HERE AS A BACKSTOP, deliberately. A second copy
        // would be unreachable -- `validate` runs first and `config` is this
        // node's own -- and an unreachable refusal is dead code that reads as
        // protection. This project's own rule, learned in cycle 12: a refusal
        // no fixture can reach is one no test can cover. AX601 drives the live
        // one, with the P2P port deliberately occupied so that the error
        // variant says which code ran first.

        // The operator surface goes up last, so it reports the peer listeners'
        // real bound addresses rather than what the configuration asked for —
        // they differ whenever a port was 0.
        if self.config.services.observe_enabled {
            let facts = observe::Facts {
                network: self.profile.id,
                version: crate::BUILD_VERSION,
                genesis: {
                    let chain = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
                    hex::encode(chain.genesis_hash())
                },
                peers_configured: self.config.all_peers().len(),
                p2p: self.p2p.as_ref().map(|s| s.local_addr().to_string()),
                relay: self.relay.as_ref().map(|s| s.local_addr().to_string()),
            };
            let handle = observe::ObserveHandle::new(
                Arc::clone(&self.sync_counters),
                Arc::clone(&self.chain),
                Arc::clone(&self.mempool),
                self.hardening.clone(),
                facts,
                self.started,
            );
            let h =
                Hardening::shared(ServiceKind::JsonRpc, limits).map_err(NodeError::Hardening)?;
            let svc = observe::ObserveServer::bind_hardened(
                handle,
                &format!(
                    "{}:{}",
                    self.config.services.observe_bind, self.config.services.observe_port
                ),
                observe::DEFAULT_WORKERS,
                Arc::clone(&h),
            )
            .map_err(|_| NodeError::Listener("bind operator surface listener"))?;
            bound.push(svc.addr());
            self.observe = Some(svc);
        }
        Ok(bound)
    }

    /// The bound operator-surface address, once started.
    pub fn observe_addr(&self) -> Option<SocketAddr> {
        self.observe.as_ref().map(|s| s.addr())
    }

    /// The bound header+body address, once started.
    pub fn p2p_addr(&self) -> Option<SocketAddr> {
        self.p2p.as_ref().map(|s| s.local_addr())
    }
    /// The bound relay address, once started.
    pub fn relay_addr(&self) -> Option<SocketAddr> {
        self.relay.as_ref().map(|s| s.local_addr())
    }
    /// The configuration in force.
    pub fn config(&self) -> &NodeConfig {
        &self.config
    }
    /// The configuration, mutably (peers are set after binding in a test fleet).
    pub fn config_mut(&mut self) -> &mut NodeConfig {
        &mut self.config
    }
    /// The node wallet.
    pub fn wallet(&self) -> &Wallet {
        &self.wallet
    }
    /// The node wallet, mutably.
    pub fn wallet_mut(&mut self) -> &mut Wallet {
        &mut self.wallet
    }
    /// How the wallet was allowed to open. [`WalletAccess::LegacyPlaintext`]
    /// means every start must print [`LEGACY_WALLET_WARNING`].
    pub fn wallet_access(&self) -> WalletAccess {
        self.wallet_access
    }
    /// The shared chain handle.
    pub fn chain(&self) -> &Arc<Mutex<EconomicChain>> {
        &self.chain
    }
    /// The shared mempool handle.
    pub fn mempool(&self) -> &Arc<Mutex<Mempool>> {
        &self.mempool
    }
    /// The explorer index, if it runs.
    pub fn explorer(&self) -> Option<&Explorer> {
        self.explorer.as_ref()
    }

    /// TEST ONLY. Mutable access to the index, so a test can construct the
    /// stale and wrong-branch states cycle 22's Priority 2 correction
    /// classifies. See [`crate::econ_explorer::Explorer::set_tip_for_tests`].
    #[cfg(test)]
    pub(crate) fn explorer_mut_for_tests(&mut self) -> Option<&mut Explorer> {
        self.explorer.as_mut()
    }
    /// The hardening contexts, one per listener.
    pub fn hardening(&self) -> &[SharedHardening] {
        &self.hardening
    }
    /// Why the block-body listener closed inbound connections without a
    /// reply, when that listener is running.
    ///
    /// CYCLE 19, PRIORITY 4. The Path B fixture's `UnexpectedEof` arrives at
    /// a client whose connection this listener accepted and then closed; this
    /// is how a test in another process can ask which rule did it. See
    /// `body_net::InboundRefusals`.
    pub fn inbound_refusals(&self) -> Option<&std::sync::Arc<crate::body_net::InboundRefusals>> {
        self.p2p.as_ref().map(|s| s.inbound_refusals())
    }

    /// THE SAME, FOR THE TRANSACTION-RELAY LISTENER. CYCLE 22, PRIORITY 5.
    ///
    /// `Node::inbound_refusals` above answers for `self.p2p` ONLY, and that
    /// was the whole of the correlation coverage: a connection that ended at
    /// the relay listener left no record anywhere, so the Path B attribution
    /// could not tell it from a connection that never arrived. Two
    /// listeners, two record sets, one shape.
    pub fn relay_inbound_refusals(
        &self,
    ) -> Option<&std::sync::Arc<crate::body_net::InboundRefusals>> {
        self.relay.as_ref().map(|s| s.inbound_refusals())
    }
    /// Where mining pays.
    pub fn payout_address(&self) -> &Address {
        &self.payout
    }

    // -- work --------------------------------------------------------------

    /// Mine one candidate block and, if a nonce is found, connect it.
    ///
    /// Takes the chain lock, then the mempool lock — the node's fixed order.
    /// Everything economic is the Phase-114 path: the template comes from the
    /// builder, the block is connected through the chain, and the mempool is
    /// resynchronized through the existing API.
    ///
    /// # The grind happens with no lock held (Phase 125A)
    ///
    /// A round used to hold the chain lock from the moment the template was
    /// built until the block was connected — **including the whole nonce
    /// search**. A node's listener answers a peer by taking that same lock, so a
    /// node that mines continuously barely answers anyone: measured over this
    /// host's LAN address, a follower synchronized **0 blocks in 32 seconds**
    /// from a mining node, and 652 blocks in under a second from the same node
    /// with mining off.
    ///
    /// The round is now three steps:
    ///
    /// ```text
    ///   lock ─► build template ─► unlock
    ///                              grind for a nonce        (no lock held)
    ///                                                lock ─► connect ─► unlock
    /// ```
    ///
    /// **Nothing about the block changes.** The template is built from exactly
    /// the same chain and mempool state as before, [`mine_template`] is pure
    /// computation over that template, and the block is connected through the
    /// same `connect_block`. Same inputs, same nonce search, same bytes.
    ///
    /// What is new is that the chain can move while this node grinds. It cannot
    /// move by this node's own hand — mining and synchronizing are both `&mut
    /// self` — but a future caller could, so the tip is re-checked before
    /// connecting and a block built on a superseded parent is **discarded**
    /// rather than connected as a side branch. That keeps the outcome identical
    /// to the old code, which could never produce such a block at all.
    ///
    /// The grind stops after [`MINING_ROUND_SECS`], so the run loop gets control
    /// back. Callers that pass a fixed `now` should use [`Node::mine_block`].
    pub fn mine_once(&mut self, now: u64) -> Result<Option<MinedBlock>, NodeError> {
        self.mine_round(now, Some(Duration::from_secs(MINING_ROUND_SECS)))
    }

    /// One mining round with no time limit: it grinds until a nonce is found or
    /// `max_hashes_per_round` hashes are spent, as [`Node::mine_once`] did before
    /// [`MINING_ROUND_SECS`]. Otherwise identical to it.
    ///
    /// For callers that choose the timestamp themselves: harnesses, simulations
    /// and tests. Every round grinds from nonce 0, so with the same tip and
    /// timestamp a round that ran out of time runs out at the same nonce on
    /// every retry; on a slow build that is a permanent stall, not bad luck. The
    /// run loop does not need this, because its timestamp is the clock and each
    /// round searches a new header.
    pub fn mine_block(&mut self, now: u64) -> Result<Option<MinedBlock>, NodeError> {
        self.mine_round(now, None)
    }

    fn mine_round(
        &mut self,
        now: u64,
        limit: Option<Duration>,
    ) -> Result<Option<MinedBlock>, NodeError> {
        let max_hashes = self.config.mining.max_hashes_per_round;
        let stop = AtomicBool::new(false);

        // 1. Build the template. Short, and under both locks in the fixed order.
        //
        // The guards are dropped inside this block and the measurement is folded
        // in afterwards: recording it while a guard is alive would need `&mut
        // self` and `&self` at once, and working around that by holding the lock
        // a little longer would defeat the point of the change.
        let (built, parent, took) = {
            let held = Instant::now();
            let chain = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
            let mempool = self.mempool.lock().map_err(|_| NodeError::Unavailable)?;
            let built = self.builder.build(&chain, &mempool, now).ok();
            let parent = chain.economic_tip().hash;
            drop(mempool);
            drop(chain);
            (built, parent, held.elapsed())
        };
        self.mining_locks.note_took(took);
        let Some(template) = built else {
            return Ok(None);
        };

        // 2. Grind. No lock is held here, which is the entire point.
        let mined = match limit {
            Some(limit) => {
                let deadline = Instant::now() + limit;
                grind_round(&template, max_hashes, deadline, MINING_SLICE_HASHES, &stop)
            }
            None => mine_template(&template, 0, max_hashes, &stop).ok(),
        };
        let Some(mined) = mined else {
            return Ok(None);
        };

        // 3. Connect, if the block still extends the tip it was built on.
        let (connected, took) = {
            let held = Instant::now();
            let mut chain = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
            let mut mempool = self.mempool.lock().map_err(|_| NodeError::Unavailable)?;
            // The chain moving under us would mean this block extends a parent
            // that is no longer the tip: drop it, and let the next round build
            // on the new tip. Not reachable with today's single-threaded caller,
            // which is why it is a check rather than a recovery path.
            let connected = if chain.economic_tip().hash != parent {
                false
            } else {
                let confirmed = template.confirmed_txids();
                match chain.connect_block(&mined.serialized_header, mined.body.clone()) {
                    Ok(_) => {
                        resync_mempool(&chain, &mut mempool, &confirmed, &[]);
                        true
                    }
                    Err(_) => false,
                }
            };
            drop(mempool);
            drop(chain);
            (connected, held.elapsed())
        };
        self.mining_locks.note_took(took);
        if !connected {
            return Ok(None);
        }
        let height = template.height;

        self.wallet.connect_block(height, mined.hash, &mined.body);
        {
            let mempool = self.mempool.lock().map_err(|_| NodeError::Unavailable)?;
            self.wallet.sync_mempool(&mempool);
        }
        self.index_once()?;
        Ok(Some(mined))
    }

    /// How long the chain mutex has been held, cumulatively, by mining.
    ///
    /// The maximum is the number that matters: it is the longest a peer can be
    /// made to wait for an answer because this node was mining.
    pub fn mining_lock_stats(&self) -> sync::LockStats {
        self.mining_locks
    }

    /// Pull headers, then bodies, from every configured block peer.
    ///
    /// Headers first because a body is only requestable once its header is
    /// known. Both steps end in the **existing** entry points — every header
    /// goes through [`EconomicChain::add_header`] and every body through the
    /// Phase-110 downloader into `add_body`, which is where a reorganization
    /// happens if the new branch is heavier.
    ///
    /// **No network operation happens while the chain lock is held** (Phase 123,
    /// finding F-1). The lock is taken to read a locator, to plan requests, and
    /// to hand bytes to the coordinator; every connect, write, and read happens
    /// with it released, so this node keeps answering its own peers throughout.
    /// [`Node::sync_lock_stats`] measures it.
    pub fn sync_once(&mut self) -> Result<BodySyncReport, NodeError> {
        self.admit_pushed_blocks()?;
        let peers = self.peer_targets_for(Transport::Blocks)?;
        let mut stats = sync::LockStats::default();
        for (_, addr) in &peers {
            // A peer whose last header session failed is skipped, without
            // waiting: the loop goes on to everything else it does (H-5).
            if self.header_peers.waiting(addr) {
                continue;
            }
            let span = self.header_peers.session;
            if let Ok(pull) = sync::pull_headers_target(&self.chain, *addr, &mut stats, span) {
                self.header_peers.record(*addr, pull.failed);
                // Only a real `Headers` reply counts as a peer answering; a send
                // request is refused while none has arrived recently.
                if pull.answered {
                    self.last_peer_answered = Some(Instant::now());
                    self.sync_counters.on_header_pull_answered();
                }
            }
        }
        let report = sync::sync_bodies_targets(
            &self.chain,
            &peers,
            &BodyNetConfig::default(),
            &mut stats,
            &mut self.block_announce,
            &mut self.body_peers,
        )?;
        self.sync_locks.merge(stats);
        self.refresh_after_chain_change()?;
        Ok(report)
    }

    /// Judge blocks clients delivered to the block listener (C-1a, P2P-2), at
    /// most [`PUSHED_BLOCKS_PER_ROUND`] per round, because each costs a
    /// memory-hard hash. Returns how many were accepted.
    ///
    /// A delivered block is only **received**. Here, in order:
    ///
    /// 1. its real identity is recomputed from the header, outside the chain
    ///    lock, and a block whose identity is not the one announced is refused —
    ///    the pull path binds a response to its request the same way;
    /// 2. it is **validated** and **accepted** only by the unchanged
    ///    [`EconomicChain::add_header`] → [`EconomicChain::add_body`] path,
    ///    exactly as a mined or pulled block is, fork choice and reorganization
    ///    included;
    /// 3. it becomes **relayable** only if the chain then counts it `Active`,
    ///    because only active blocks are ever offered onward.
    ///
    /// A refusal no honest peer causes is scored against the sender and cached,
    /// so a repeat costs no second hash; anything else costs nobody anything.
    fn admit_pushed_blocks(&mut self) -> Result<usize, NodeError> {
        use crate::block_body::BlockBody;
        use crate::block_validation::header_pow_hash;
        use crate::econ_chain::{ChainIntegrationError, HeaderBodyStatus};

        #[cfg(feature = "experimental-ap1")]
        let anonymous_accepted =
            self.admit_ap1_deferred(crate::anonymous_admission::Service::Blocks)?;
        #[cfg(not(feature = "experimental-ap1"))]
        let anonymous_accepted = 0;
        let pushed = self.block_inbox.drain(PUSHED_BLOCKS_PER_ROUND);
        if pushed.is_empty() {
            return Ok(anonymous_accepted);
        }
        let blocks_hardening = self
            .hardening
            .iter()
            .find(|h| h.service() == ServiceKind::BlockBodies)
            .cloned();
        let score = |ip: std::net::IpAddr, offence: Offence| {
            if let Some(h) = &blocks_hardening {
                h.note_offence(ip, offence);
            }
        };
        let (magic, pow) = {
            let chain = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
            (chain.network_magic(), chain.pow_params())
        };
        let mut accepted = anonymous_accepted;
        for p in pushed {
            let now = Instant::now();
            if self.rejected_blocks.contains(&p.claimed, now) {
                continue;
            }
            // The announced identity is untrusted: recompute it, outside the lock.
            let actual = header_pow_hash(magic, &p.header, &pow);
            if actual != p.claimed {
                score(p.source, Offence::InvalidOrdering);
                self.rejected_blocks.insert(p.claimed, now);
                continue;
            }
            let Ok(body) = BlockBody::deserialize(&p.body) else {
                score(p.source, Offence::MalformedPacket);
                self.rejected_blocks.insert(actual, now);
                continue;
            };
            let mut chain = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
            let held = Instant::now();
            match chain.block_status(&actual) {
                // Known with a body already: nothing to do.
                Some(s) if s != HeaderBodyStatus::HeaderOnly => continue,
                _ => {}
            }
            let judged = match chain.add_header(&p.header) {
                Ok(_) | Err(ChainIntegrationError::DuplicateHeader { .. }) => {
                    chain.add_body(actual, body).map(|_| ())
                }
                Err(e) => Err(e),
            };
            drop(chain);
            self.sync_locks.note_hold(held);
            match judged {
                Ok(()) => accepted += 1,
                Err(e) if push::block_scorable(&e) => {
                    score(p.source, Offence::MalformedPacket);
                    self.rejected_blocks.insert(actual, now);
                }
                // An unknown parent, a deferred header, or this node's own
                // trouble: nobody's fault here.
                Err(_) => {}
            }
        }
        Ok(accepted)
    }

    /// Inbound connections the block listener has accepted since it started, or
    /// `None` when it is not running. A node nobody dials reports 0.
    pub fn p2p_inbound_accepted(&self) -> Option<usize> {
        self.p2p.as_ref().map(|s| s.accepted_connections())
    }

    /// One relay round. First, admit what clients delivered to this node's relay
    /// listener since the last round (C-1a); then, with every configured relay
    /// peer, pull what it holds and offer it what this node holds. Returns how
    /// many transactions the mempool admitted.
    ///
    /// Relay peers are resolved separately from block peers — see
    /// [`NodeConfig::peers_for`] — and, as with [`Node::sync_once`], no network
    /// operation happens while the mempool lock is held.
    pub fn relay_once(&mut self) -> Result<usize, NodeError> {
        let admitted = self.admit_pushed()?;
        let peers = self.peer_targets_for(Transport::Relay)?;
        let mut stats = sync::LockStats::default();
        let round = sync::relay_transactions_targets(
            &self.mempool,
            &mut self.relay_state,
            &mut self.announce,
            &peers,
            &TxRelayConfig::default(),
            &mut stats,
            &mut self.relay_peers,
        )?;
        self.relay_locks.merge(stats);
        {
            let mempool = self.mempool.lock().map_err(|_| NodeError::Unavailable)?;
            self.wallet.sync_mempool(&mempool);
        }
        // One completed round is one relay tick: the clock remembered rejections
        // expire by (H-3).
        let next = self.relay_state.tick().saturating_add(1);
        self.relay_state.on_tick(next);
        self.sync_counters
            .add_relay_sessions(round.sessions_completed);
        self.sync_counters
            .add_relay_failures(round.sessions_failed, round.peers_cooling);
        Ok(admitted + round.gained)
    }

    /// Admit transactions clients delivered to the relay listener, at most
    /// [`PUSH_ADMIT_PER_ROUND`] per round, through the same
    /// [`TxRelayState::deliver`] → [`Mempool::admit`] path a pulled transaction
    /// takes. A delivery is only a receipt; this is where it is judged. A
    /// rejection no honest peer produces is scored against the address that sent
    /// it; anything else is cached by the relay state and costs nobody anything.
    /// A transaction already in that reject cache — refused by `txid` for a reason
    /// true of every transaction with that id, or this exact transaction by
    /// `wtxid` — is dropped unexamined (H-3).
    fn admit_pushed(&mut self) -> Result<usize, NodeError> {
        #[cfg(feature = "experimental-ap1")]
        let anonymous_accepted =
            self.admit_ap1_deferred(crate::anonymous_admission::Service::Transactions)?;
        #[cfg(not(feature = "experimental-ap1"))]
        let anonymous_accepted = 0;
        let pushed = self.push_inbox.drain(PUSH_ADMIT_PER_ROUND);
        if pushed.is_empty() {
            return Ok(anonymous_accepted);
        }
        let relay_hardening = self
            .hardening
            .iter()
            .find(|h| h.service() == ServiceKind::TxRelay)
            .cloned();
        let mut admitted = anonymous_accepted;
        let mut mempool = self.mempool.lock().map_err(|_| NodeError::Unavailable)?;
        let held = Instant::now();
        for p in pushed {
            // Already judged and refused: not verified again, and not scored again.
            if self.relay_state.is_recently_rejected(&p.txid)
                || self.relay_state.is_variant_rejected(&p.tx.wtxid())
            {
                continue;
            }
            match self.relay_state.deliver(&mut mempool, p.tx) {
                RelayOutcome::Accepted { .. } => admitted += 1,
                RelayOutcome::Rejected { reason, .. } if push::scorable(&reason) => {
                    if let Some(h) = &relay_hardening {
                        h.note_offence(p.source, Offence::Spam);
                    }
                }
                _ => {}
            }
        }
        self.relay_locks.note_hold(held);
        Ok(admitted)
    }

    /// Inbound connections the relay listener has accepted since it started, or
    /// `None` when relay is not running. A node nobody dials reports 0.
    pub fn relay_inbound_accepted(&self) -> Option<usize> {
        self.relay.as_ref().map(|r| r.accepted_connections())
    }

    /// `(failed sessions so far, relay peers the last sweep skipped as still
    /// cooling down)`.
    ///
    /// The second number is the one that explains a node that looks healthy and
    /// relays nothing: a failed session starts a [`sync::PEER_COOLDOWN`] and the
    /// peer is then skipped with no dial and no error, so [`Self::relay_once`]
    /// returns `Ok(0)` — the same value it returns when there is simply nothing
    /// to relay. Without this, the two are indistinguishable from outside.
    pub fn relay_health(&self) -> (u64, u64) {
        (
            self.sync_counters.relay_sessions_failed(),
            self.sync_counters.relay_peers_cooling(),
        )
    }

    /// How long the chain mutex has been held, cumulatively, by synchronization.
    pub fn sync_lock_stats(&self) -> sync::LockStats {
        self.sync_locks
    }
    /// How long the mempool mutex has been held, cumulatively, by relay.
    pub fn relay_lock_stats(&self) -> sync::LockStats {
        self.relay_locks
    }

    fn mempool_len(&self) -> Result<usize, NodeError> {
        let m = self.mempool.lock().map_err(|_| NodeError::Unavailable)?;
        Ok(m.len())
    }

    /// Bring every derived view back in step with the chain. Called after any
    /// chain change that did not come from this node's own miner.
    pub fn refresh_after_chain_change(&mut self) -> Result<(), NodeError> {
        let (utxos, height) = {
            let chain = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
            (chain.utxo_set().clone(), chain.economic_tip().height)
        };
        {
            let mut mempool = self.mempool.lock().map_err(|_| NodeError::Unavailable)?;
            mempool.update_chain(utxos, height, &[], &[]);
        }
        {
            let chain = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
            self.wallet.sync_from_chain_state(&chain);
        }
        {
            let mempool = self.mempool.lock().map_err(|_| NodeError::Unavailable)?;
            self.wallet.sync_mempool(&mempool);
        }
        self.index_once()
    }

    /// Advance the explorer index to the chain, rebuilding if a reorganization
    /// left it on an abandoned branch.
    pub fn index_once(&mut self) -> Result<(), NodeError> {
        // CYCLE 22, PRIORITY 2 requirement 1. See
        // `crate::econ_node::send::index_faults` for why the failure is
        // injected here and nowhere else. `()` in every build that is not a
        // test build.
        #[cfg(test)]
        if crate::econ_node::send::index_faults::armed() {
            return Err(NodeError::Explorer(
                "INJECTED: the transaction index refresh failed".to_string(),
            ));
        }
        let Some(explorer) = self.explorer.as_mut() else {
            return Ok(());
        };
        let chain = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
        sync_to_chain(explorer, &chain, &(self.profile.allocations)())
            .map_err(|e| NodeError::Explorer(format!("{e:?}")))
    }

    /// Persist the explorer index, so a restart resumes instead of rebuilding.
    pub fn save_index(&self) -> Result<(), NodeError> {
        let Some(explorer) = self.explorer.as_ref() else {
            return Ok(());
        };
        crate::econ_explorer::store::save(&self.config.index_path(), explorer)
            .map_err(|e| NodeError::Explorer(format!("{e:?}")))
    }

    /// Legacy numeric-only peer view. Use `peer_targets_for` for onion peers.
    ///
    /// Peer ids are per-transport (they index that transport's own list), which
    /// is what "separate transport peer state" means in practice: the body
    /// downloader and the relay manager score peers independently, and neither
    /// can attribute one transport's behaviour to the other's peer.
    pub fn peers_for(&self, transport: Transport) -> Result<Vec<(u64, SocketAddr)>, NodeError> {
        let mut out = Vec::new();
        for (i, text) in self.config.peers_for(transport).iter().enumerate() {
            let addr: SocketAddr = text
                .parse()
                .map_err(|_| NodeError::BadPeer(text.chars().take(64).collect()))?;
            out.push((i as u64 + 1, addr));
        }
        Ok(out)
    }

    /// What one `peers` entry may become, for one transport.
    ///
    /// CYCLE-8 E. Extracted from `peer_targets_for` below, which now only
    /// iterates. The decision is the part worth being able to test on its
    /// own, and there is still exactly one implementation of it.
    #[allow(unused_variables)]
    pub(crate) fn peer_target_from(
        text: &str,
        tor: Option<&crate::econ_node::peer_transport::TorConfig>,
        transport: Transport,
    ) -> Result<PeerTarget, NodeError> {
        // CYCLE-8 E: TOR-ONLY. THIS IS THE GUARANTEE, and it has to come
        // BEFORE the `SocketAddr` parse: that parse succeeds for every
        // clearnet entry and would return a `Direct` target before the
        // onion branch was ever reached.
        //
        // Placed here rather than at dial because this is the only place a
        // `PeerTarget` is built from configuration. With the flag set there
        // is no path from a configuration to a clearnet socket, so "no
        // unsafe clearnet fallback" is a property of what can be
        // constructed and not a promise in a document.
        #[cfg(feature = "experimental-ap1")]
        if let Some(tor) = tor {
            if tor.only && !tor.reachable(text) {
                return Err(NodeError::BadPeer(format!(
                    "{} is not an onion address and this node is Tor-only",
                    text.chars().take(48).collect::<String>()
                )));
            }
        }
        if let Ok(addr) = text.parse::<SocketAddr>() {
            return Ok(PeerTarget::Direct(addr));
        }
        #[cfg(feature = "experimental-ap1")]
        if let Some(tor) = tor {
            use crate::anonymous_admission::transport::Endpoint;
            if let Ok(Endpoint::Onion { host, port }) = Endpoint::parse(text, 1) {
                let host: [u8; 62] = host
                    .as_bytes()
                    .try_into()
                    .map_err(|_| NodeError::BadPeer("onion length".into()))?;
                return Ok(PeerTarget::Onion {
                    host,
                    port,
                    relay: matches!(transport, Transport::Relay),
                    dial: tor.dial,
                });
            }
        }
        Err(NodeError::BadPeer(text.chars().take(64).collect()))
    }

    /// Endpoint-aware peer path used by the full node, without a local adapter.
    pub fn peer_targets_for(
        &self,
        transport: Transport,
    ) -> Result<Vec<(u64, PeerTarget)>, NodeError> {
        #[cfg(feature = "experimental-ap1")]
        let tor = self.config.tor.as_ref();
        #[cfg(not(feature = "experimental-ap1"))]
        let tor = None;
        self.config
            .peers_for(transport)
            .iter()
            .enumerate()
            .map(|(i, text)| {
                Self::peer_target_from(text, tor, transport).map(|t| (i as u64 + 1, t))
            })
            .collect()
    }
    /// A safe status view.
    pub fn status(&self) -> Result<NodeStatus, NodeError> {
        let (height, tip, issuance, genesis, tip_nbits) = {
            let chain = self.chain.lock().map_err(|_| NodeError::Unavailable)?;
            let t = chain.economic_tip();
            // THE TIP'S OWN nbits, READ -- NOT THE NEXT TARGET, COMPUTED.
            //
            // A miner needs to know what a block currently costs, and until
            // now `status` reported height, tip, issuance, balances, peers and
            // uptime and NOTHING about difficulty, so an operator could not
            // tell whether their hashrate was worth anything.
            //
            // The next target is what a miner will actually grind against, and
            // it is deliberately NOT computed here. Deriving it needs the
            // ASERT anchor logic the block builder already owns, and a second
            // implementation of a consensus rule is how the `--resubmit`
            // defect happened in cycle 9: two submit blocks were two
            // implementations, and one of them was wrong on the path almost
            // every run took. This reads the header the tip actually
            // satisfied, which is a fact, and the field name says so.
            let nbits = chain.header_by_hash(&t.hash).map(|h| h.nbits);
            (
                t.height,
                hex::encode(t.hash),
                t.cumulative_issuance,
                hex::encode(chain.genesis_hash()),
                nbits,
            )
        };
        let mempool = self.mempool_len()?;
        let balance = self.wallet.balance();
        let connections: u64 = self
            .hardening
            .iter()
            .map(|h| h.counters().active_connections())
            .sum();
        Ok(NodeStatus {
            network: self.profile.id,
            genesis,
            height,
            tip,
            issuance,
            mempool,
            wallet_confirmed: balance.confirmed,
            wallet_available: balance.available,
            indexed_height: self.explorer.as_ref().map(|e| e.tip_height()),
            p2p: self.p2p_addr().map(|a| a.to_string()),
            relay: self.relay_addr().map(|a| a.to_string()),
            peers: self.config.all_peers().len(),
            hardened: self.config.hardening.enabled,
            connections,
            uptime: self.started.elapsed().as_secs(),
            tip_nbits,
            // `U256::MAX` as the bound, which the decoder documents as "no
            // upper bound". That is right HERE and would be wrong in a
            // validator: this nbits comes from a header the chain already
            // accepted, so it was checked against the network's real pow_limit
            // when it was connected. Expanding an already-validated value for
            // display is not the place to re-impose a limit, and passing the
            // wrong one would make this line disagree with consensus.
            tip_target: tip_nbits.map(|n| {
                crate::compact_target::decode_compact_target(n, crate::u256::U256::MAX)
                    .map(|t| t.to_hex())
                    .unwrap_or_else(|_| "(an nbits this build cannot decode)".to_string())
            }),
            mining: self.config.mining.enabled,
        })
    }

    // -- shutdown ----------------------------------------------------------

    /// Stop every listener, persist the index and the wallet, and release the
    /// data directory. Bounded: it cannot wait longer than
    /// [`SHUTDOWN_DEADLINE`].
    pub fn shutdown(self) -> Result<(), NodeError> {
        self.shutdown_reported().1
    }

    /// [`Node::shutdown`], with the measurement.
    ///
    /// # Why the order changed (Phase 123, finding F-3)
    ///
    /// It used to *request* a stop on every hardening context and then shut each
    /// service down in turn. Requesting a stop only sets a flag, and a worker
    /// parked in a blocking `read` does not look at flags — it returns when a
    /// byte arrives or when `io_timeout` (30 s) expires. So the first service's
    /// workers were still draining while the second was being asked to stop.
    ///
    /// Now the *closing* happens first, for every listener at once:
    ///
    /// 1. **stop and close** — `request_stop()` **and `close_all()`** on every
    ///    context, so every blocked read returns immediately rather than waiting
    ///    out its timeout;
    /// 2. join the accept threads (each already refusing new work);
    /// 3. **wait, bounded, for the chain to be released** — a handler thread
    ///    holds an `Arc` of the chain while it answers, and the data directory's
    ///    single-writer lock lives inside it. Returning before the last handler
    ///    exits is what made an immediate restart occasionally fail to open its
    ///    own directory; waiting for `Arc::strong_count == 1` is the exact
    ///    condition, not an approximation of it;
    /// 4. persist the index and the wallet, with nothing else running.
    ///
    /// The bound is real: if a worker is wedged somewhere other than a socket,
    /// [`ShutdownReport::chain_released`] is `false` and the caller is told,
    /// rather than the call hanging.
    pub fn shutdown_reported(mut self) -> (ShutdownReport, Result<(), NodeError>) {
        let started = Instant::now();
        let mut listeners = self.hardening.len();
        let mut sockets_closed = 0usize;
        #[cfg(feature = "experimental-ap1")]
        let ingress_clean = if let Some(mut ingress) = self.ap1_ingress.take() {
            listeners += 2;
            ingress.shutdown_until(started + SHUTDOWN_DEADLINE)
        } else {
            true
        };
        #[cfg(feature = "experimental-ap1")]
        let ap1_clean = if let Some(mut runtime) = self.ap1.take() {
            listeners += 2;
            runtime
                .shutdown_until(started + SHUTDOWN_DEADLINE)
                .cleanup_pass
                && ingress_clean
        } else {
            ingress_clean
        };
        #[cfg(feature = "experimental-ap1")]
        self.ap1_deferred.take();
        // 1. Stop admitting and unblock every parked worker, everywhere, before
        //    waiting on anything.
        for h in &self.hardening {
            h.shutdown().request_stop();
            sockets_closed += h.shutdown().close_all();
        }
        // 2. Join the accept threads.
        //
        // The operator surface goes first and its workers are *joined*, not
        // merely asked to stop. Each holds an ObserveHandle, and therefore an
        // Arc of the chain; one still running when step 3 begins would make the
        // strong_count wait time out and leave the data directory locked. This
        // is the same hazard the wait exists to catch, arriving from a new
        // direction (Phase 126).
        if let Some(o) = self.observe.take() {
            listeners += 1;
            o.shutdown();
        }
        if let Some(p) = self.p2p.take() {
            p.shutdown();
        }
        if let Some(r) = self.relay.take() {
            r.shutdown();
        }
        // 3. Wait for the last handler to let go of the chain.
        let chain_released = wait_chain_released(&self.chain, SHUTDOWN_DEADLINE);
        // 4. Persist, with nothing else running.
        let saved = self.save_index();
        #[cfg(feature = "experimental-ap1")]
        let saved = if ap1_clean {
            saved
        } else {
            Err(NodeError::Listener("stop AP1 workers"))
        };
        let wallet = self.wallet.save();
        let wallet_saved = wallet.is_ok();
        let wallet_written = matches!(wallet, Ok(SaveOutcome::Written));
        let report = ShutdownReport {
            listeners_stopped: listeners,
            sockets_closed,
            chain_released,
            index_saved: saved.is_ok(),
            wallet_saved,
            wallet_written,
            elapsed_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        };
        (report, saved)
    }
}

/// The longest a [`Node::shutdown`] will wait for its own workers.
///
/// Long enough that an ordinary handler finishing a response is never cut off,
/// short enough that a wedged one is reported instead of waited for. It is
/// **not** `io_timeout`: after `close_all` no worker should be waiting on a
/// socket at all, so reaching this bound is itself the finding.
pub const SHUTDOWN_DEADLINE: Duration = Duration::from_secs(5);

/// What a shutdown did, and how long it took.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ShutdownReport {
    /// Listeners asked to stop.
    pub listeners_stopped: usize,
    /// Sockets force-closed to unblock a parked worker.
    pub sockets_closed: usize,
    /// Whether the last handler released the chain before the deadline. `false`
    /// means a worker is wedged somewhere other than a socket — and that the
    /// data directory may not be free yet.
    pub chain_released: bool,
    /// Whether the explorer index was persisted.
    pub index_saved: bool,
    /// Whether the wallet's persistent state is on disk: `true` when the save
    /// succeeded — whether it wrote the file or found nothing to write — and
    /// `false` when it failed.
    pub wallet_saved: bool,
    /// Whether this shutdown actually wrote the wallet file. `false` for a
    /// wallet unchanged since it was last written, which is not rewritten.
    pub wallet_written: bool,
    /// How long the whole sequence took.
    pub elapsed_ms: u64,
}

/// Write a new `node.toml` at `path`, which must not exist. Staged in a
/// private temp next to it, made 0640, `fsync`ed, then put in place only if
/// nothing is at `path` (no-replace rename; see
/// [`crate::fs_atomic::Staged::commit_no_replace`]) — an existing file,
/// symlink or special file is never replaced or followed — and the directory
/// `fsync`ed. A failure leaves no `node.toml` and removes the temp. (For a
/// fresh `init` only.)
fn write_new_config(path: &Path, config: &NodeConfig) -> Result<(), NodeError> {
    let text = config.to_toml()?;
    let staged = crate::fs_atomic::stage(path, text.as_bytes())
        .map_err(|_| ConfigError::Io("write config"))?;
    #[cfg(test)]
    let injected = tests::FAIL_NEW_CONFIG_WRITE.with(|c| c.get());
    #[cfg(not(test))]
    let injected = false;
    let prepared = if injected {
        Err(std::io::Error::other("injected for a test"))
    } else {
        staged.set_mode(crate::fs_atomic::CONFIG_MODE_CAP)
    };
    if prepared.is_err() {
        staged.abandon();
        return Err(ConfigError::Io("write config").into());
    }
    let temp = staged.temp().to_path_buf();
    if staged.commit_no_replace().is_err() {
        let _ = std::fs::remove_file(&temp);
        return Err(ConfigError::Io("create config").into());
    }
    crate::fs_atomic::sync_parent(path).map_err(|_| ConfigError::Io("sync config directory"))?;
    Ok(())
}

/// Whether a passphrase is supplied exactly when `access` needs one: refused
/// both ways before anything is opened or written.
fn check_credential(access: WalletAccess, supplied: bool) -> Result<(), WalletPolicyError> {
    match (access.passphrase_purpose(), supplied) {
        (Some(_), false) => Err(WalletPolicyError::CredentialRequired),
        (None, true) => Err(WalletPolicyError::CredentialNotNeeded),
        _ => Ok(()),
    }
}

/// The address mining pays, decided the one way both `open` and `check` must
/// decide it.
///
/// `Ok(None)` means `payout_address` is left empty, which is legal: [`open`]
/// then pays the node wallet's first address. Resolving that needs a wallet,
/// and `check` deliberately opens none, so the empty case is reported rather
/// than resolved.
///
/// WHY THIS IS A FUNCTION AND NOT TWO COPIES OF A RULE. `open` resolved the
/// payout inline, so `veltris-node check` had no way to apply the same test: it
/// printed `node.toml is valid` and exited 0 for a configuration the node then
/// refused to start, and the operator found out at start time instead. A
/// validator that passes what the runtime rejects is the defect, not the
/// address. Both callers now share this, so the two cannot drift apart again,
/// and the message an operator sees is the same from either command.
pub fn configured_payout(
    config: &NodeConfig,
    profile: &NetworkProfile,
) -> Result<Option<Address>, NodeError> {
    if config.mining.payout_address.is_empty() {
        return Ok(None);
    }
    Address::decode_for(&config.mining.payout_address, profile.address_network)
        .map(Some)
        .map_err(|e| NodeError::Payout {
            detail: format!("{e:?}"),
            network: profile.id,
        })
}

/// Open — or, for `init`, create — the wallet the way `access` says, exactly
/// once, and give it its first address if it has none. The passphrase, if any,
/// is consumed here; nothing falls back to plaintext.
fn open_wallet(
    config: &NodeConfig,
    profile: &NetworkProfile,
    access: WalletAccess,
    passphrase: Option<Passphrase>,
    chain_access: ChainAccess,
) -> Result<Wallet, NodeError> {
    check_credential(access, passphrase.is_some())?;
    let path = config.wallet_path();
    let (net, chain_id) = (profile.address_network, profile.chain_id);
    let read_only = chain_access == ChainAccess::ReadOnly;
    // A READ-ONLY OPEN NEVER CREATES A WALLET. `CreateEncrypted` is the policy
    // state meaning "there is no wallet file and one is to be made", and
    // making one is initialisation. Added 2026-12-02 with
    // `ChainAccess::ReadOnly`.
    if read_only && access == WalletAccess::CreateEncrypted {
        return Err(NodeError::Chain(format!(
            "WouldModifyReadOnly(\"{} has no wallet yet, and creating one is initialisation, \
             which a read-only command must not do. Run `veltris-node init` first.\")",
            path.display()
        )));
    }
    let opened = match (access, passphrase) {
        (WalletAccess::Encrypted, Some(p)) => Wallet::open_encrypted(&path, net, chain_id, p),
        (WalletAccess::CreateEncrypted, Some(p)) => {
            Wallet::create_encrypted(&path, net, chain_id, p)
        }
        (_, None) => Wallet::open(&path, net, chain_id),
        // Unreachable after `check_credential`; refused rather than assumed.
        (_, Some(_)) => return Err(WalletPolicyError::CredentialNotNeeded.into()),
    };
    let mut wallet = opened.map_err(wallet_error)?;
    if wallet.addresses().is_empty() {
        // AND NEVER SAVES ONE. An addressless wallet made `status` mint an
        // address and write the wallet file — a reporting command changing the
        // thing it reports on. In read-only mode the address is created in
        // memory only, so the report still has something to show, and nothing
        // on disk changes.
        wallet.new_address("node");
        if !read_only {
            wallet.save().map_err(wallet_error)?;
        }
    }
    Ok(wallet)
}

/// How many hashes the next slice should try: as many as are expected to fit in
/// the time left, never more than `cap`, never more than remain, never zero.
///
/// THE SLICE IS A COUNT AND THE BUDGET IS A TIME, and converting one into the
/// other was done once, statically, somewhere else. `default_hashes_per_round`
/// in `config.rs` already does the conversion for the ROUND, from a model of
/// "about 60 ns per unit" — and it is sound where it was calibrated: it assumes
/// 63 ms a hash at 16 MiB / 2^19, and the measured release cost on this target
/// is **48.9 ms**, so the round it sizes finishes inside its two seconds. What
/// was missing is any conversion at the SLICE, which stayed a fixed 512 with
/// [`MINING_ROUND_SECS`] checked only between slices.
///
/// That matters wherever the static model is wrong, and it is wrong by 26x in
/// a debug build: 1,633 ms a hash, both figures measured with
/// `veltrishash --benchmark --scratchpad-size 16`. The two places it bites:
///
/// * **Public testnet, debug.** The round is 31 hashes, so one slice is 31 and
///   takes 50.6 s against a 2-second budget. A `status` query waiting 30 s gets
///   no answer, and the node's own status lines come ~50 s apart — which is
///   exactly the spacing recorded in the probe that found this.
/// * **Private testnet, any build where a hash is slow.** Its 256 KiB is below
///   the 8 MiB spec minimum, so the round keeps the flat 200,000 and the 512
///   slice is live: about 9.8 s a slice in a debug binary.
///
/// **In a release build on the public testnet there is no overrun**, so this
/// corrects a slow-hash and debug-build condition, not the shipping release on
/// that network. It is still worth having: the static model is calibrated to
/// one machine, and participants will not all have that machine. Where the
/// model is already right this function returns the cap and changes nothing.
///
/// Two stale figures to distrust on the way past. `mining_progress` records
/// "about 22.7 ms" from `sq793`; that was the reduced CI tier of 1,024
/// iterations (18.8 ms here), not the 524,288 the network runs. And
/// `veltrishash --benchmark` prints "VeltrisHash is NOT wired into consensus;
/// live mining still uses SHA-256", which is true of the retired prototype and
/// false here: `header_pow_hash` calls `veltris_hash_from_seed`.
///
/// `cost` is the dearest per-hash figure measured so far -- see
/// [`grind_round_with`], which takes the greater of the round's average and the
/// slice it last paid for, because a deadline needs an upper bound on the next
/// hash's cost and not a typical one. The first slice has no measurement to
/// work from, so it is one hash: the probe costs at most one hash's time and
/// every slice after it is sized from evidence.
fn next_slice(cost: Option<Duration>, left: Duration, cap: u64, remaining: u64) -> u64 {
    let want = match cost {
        // No measurement yet: one hash, which is also the measurement.
        None => 1,
        // A hash that somehow cost no measurable time cannot divide the budget;
        // fall back to the cap rather than to a division by zero.
        Some(c) if c.is_zero() => cap,
        Some(c) => {
            // PAST THE DEADLINE IS NOT "A LITTLE TIME LEFT", AND THIS USED TO
            // TREAT IT AS IF IT WERE.
            //
            // The `.max(1)` below was unconditional, with the note "always at
            // least one, so a round that is already over its budget still makes
            // progress rather than spinning on a zero-size slice". The spin it
            // guards against cannot happen: `grind_round_with` has ONE caller
            // for this function and it reads `n == 0` as `return None`, which
            // ENDS the round -- that is what a deadline is supposed to do. And
            // a round can never do zero hashes, because the first slice is
            // taken with `cost == None`, which is the `None` arm above and is
            // always one hash whatever the time left.
            //
            // What the unconditional `.max(1)` did instead was remove the
            // deadline from the round entirely. Once `left` reached zero every
            // later slice was one hash, `remaining` was the only thing that
            // could still return 0, and the round therefore ran to `max_hashes`
            // no matter how long that took. `grind_round_with`'s own note
            // claims "a round can exceed its budget by at most the time it had
            // already spent when it last read the clock, which is under the
            // budget. That is the 2x the acceptance allowance states, and it
            // holds for any per-hash cost." It did not hold, and it was not a
            // property of the schedule at all: the real bound was
            // `max_hashes * per_hash`.
            //
            // `cf152_p7` measured it on hosted Windows in CI run 53150432140 --
            // an unsuccessful round of 4.229932s against a 2s budget, 38 nonces
            // at about 111.3ms each. The ramp reaches 18 nonces inside the
            // budget; the other 20 were ground one at a time AFTER it, which is
            // the 2.2s of overrun. The operational property at stake is not a
            // test's tolerance: it is how long a stop request waits behind a
            // mining node, and before this it waited for the whole round.
            //
            // ONLY AN ELAPSED DEADLINE RETURNS ZERO. A round with some time
            // left but less than one hash's worth still takes its hash, as it
            // always did -- that overshoot is bounded by one hash and is the
            // case the doc above describes as the machine's rather than this
            // code's.
            //
            // SAME NONCES, SAME ORDER, SAME TARGET. This moves no threshold and
            // touches neither the proof-of-work function, the difficulty
            // policy, the target, the round size, the supply nor the emission
            // schedule. In release on the public testnet the round is 31 hashes
            // at 48.9 ms, finishes inside its 2-second budget, and never
            // reaches this branch: nothing that runs there changes.
            if left.is_zero() {
                return 0;
            }
            let fits = left.as_nanos() / c.as_nanos();
            // At least one while time remains: a slice smaller than a hash is
            // not a smaller slice, it is no slice.
            u64::try_from(fits).unwrap_or(u64::MAX).max(1)
        }
    };
    want.min(cap.max(1)).min(remaining)
}

/// One mining round's grind: in slices sized to the time left, from nonce 0
/// upwards exactly as one call would, stopping after `max_hashes` or at
/// `deadline`, whichever is first. At a real difficulty a single-threaded round
/// of the default size runs for over a minute on one core, and the run loop —
/// pulling peers' blocks, answering `send` and `status` — would wait for all of
/// it.
///
/// `cap` bounds a slice from above; the time left bounds it from below. Nothing
/// here touches the proof-of-work function, the difficulty policy, the target,
/// the supply or the emission schedule: the same nonces are tried in the same
/// order against the same target, and only the number tried between two reads
/// of the clock has changed.
fn grind_round(
    template: &crate::block_template::BlockTemplate,
    max_hashes: u64,
    deadline: Instant,
    cap: u64,
    stop: &AtomicBool,
) -> Option<crate::block_template::MinedBlock> {
    grind_round_with(max_hashes, deadline, cap, |start, n| {
        match mine_template(template, start, n, stop) {
            Ok(m) => Ok(Some(m)),
            Err(crate::block_template::MineError::Exhausted { .. }) => Ok(None),
            Err(_) => Err(()),
        }
    })
}

/// The scheduling half of [`grind_round`], with the grinding passed in.
///
/// SPLIT SO THE SCHEDULE CAN BE MEASURED WITHOUT WAITING FOR REAL HASHES. A
/// control that demonstrates responsiveness under an expensive hash has to be
/// able to state what "expensive" is; with the real function it would have to
/// spend 48.9 ms per hash to find out, and in a debug test binary 1,633 ms.
/// `sd641_a_slow_hash_still_yields_within_its_round` injects the cost instead,
/// so the property is checked deterministically and in milliseconds.
fn grind_round_with<T, F>(max_hashes: u64, deadline: Instant, cap: u64, mut grind: F) -> Option<T>
where
    F: FnMut(u64, u64) -> Result<Option<T>, ()>,
{
    let mut start = 0u64;
    let mut cost: Option<Duration> = None;
    let round_began = Instant::now();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        // NEVER MORE HASHES THAN THE ROUND HAS ALREADY DONE. `next_slice`
        // divides the time left by the cost per hash, and that cost is an
        // estimate of work not yet done. A slice is paid for in full -- the
        // deadline is read only between slices -- so when the estimate is low
        // the round overruns by however much the slice was oversized.
        //
        // This caps the damage without needing the estimate to be right at all:
        // whatever the cost does, one slice can add at most the work already
        // done, so a round can exceed its budget by at most the time it had
        // already spent when it last read the clock, which is under the budget.
        // That is the 2x the acceptance allowance states, and it holds for any
        // per-hash cost. It is NOT an absolute wall-clock bound: the first
        // slice is one hash, and on hardware where a single hash costs more
        // than the budget no schedule can bring the round inside it. `sd643`
        // asserts the hash-count bound directly, which is the part that is a
        // property of this code rather than of the machine.
        //
        // The ramp was 2x this at `5d2f0f7`, which allowed a round of three
        // times its budget; `cf152_p7` then failed on hosted Windows at 7.90 s
        // against a 4 s allowance, having failed at 7.53 s at `a33b7b0` before
        // the ramp existed. Growth is still geometric -- 1, 2, 4, 8, 16 -- so
        // this costs one extra read of the clock per round, not throughput: in
        // release on the public testnet the round is 31 hashes and the ramp
        // reaches all of it in six reads at 48.9 ms a hash.
        //
        // SAME NONCES, SAME ORDER, SAME TARGET. This moves no threshold and
        // touches neither the proof-of-work function, the difficulty policy,
        // the target, the supply nor the emission schedule: it changes only how
        // many nonces are tried between two reads of the clock.
        let ramp = start.max(1);
        let n = next_slice(cost, left, cap, max_hashes.saturating_sub(start)).min(ramp);
        if n == 0 {
            return None;
        }
        let slice_began = Instant::now();
        match grind(start, n) {
            Ok(Some(found)) => return Some(found),
            Ok(None) => {
                let slice = slice_began.elapsed();
                start += n;
                // THE DEARER OF THE ROUND'S AVERAGE AND THE SLICE JUST PAID
                // FOR. The average alone lags by construction: it is dragged
                // down by every cheap hash already behind it, so a cost that
                // has risen is sized from one that no longer applies, and the
                // round keeps buying slices for hashes it will not get. The
                // average alone is also the reason the first correction was not
                // enough -- at slice two the one-hash probe IS the whole
                // average. The last slice alone is the opposite error: one
                // unlucky sample would set every slice after it. Taking the
                // dearer of the two tracks a rise immediately and lets a fall
                // settle out through the average.
                let per = round_began.elapsed().as_nanos() / u128::from(start);
                let last = slice.as_nanos() / u128::from(n);
                cost = Some(Duration::from_nanos(
                    // Never zero: the next slice divides by it.
                    u64::try_from(per.max(last)).unwrap_or(u64::MAX).max(1),
                ));
                if Instant::now() >= deadline {
                    return None;
                }
            }
            Err(()) => return None,
        }
    }
}

/// A wallet failure, with the passphrase outcomes named rather than debugged.
fn wallet_error(e: WalletError) -> NodeError {
    match e {
        WalletError::Store(WalletStoreError::BadPassword) => {
            WalletPolicyError::WrongPassphrase.into()
        }
        WalletError::Store(WalletStoreError::PassphraseLength { min, max }) => {
            WalletPolicyError::PassphraseLength { min, max }.into()
        }
        // Contention is not damage, and must not be reported as if it were.
        WalletError::LockContention | WalletError::Store(WalletStoreError::LockContention(_)) => {
            NodeError::WalletBusy
        }
        other => NodeError::Wallet(format!("{other:?}")),
    }
}

/// Wait, bounded, until nothing but this node holds the chain.
///
/// A serving handler holds `Arc<dyn ChainSource>`, which holds the chain, which
/// holds the data directory's writer lock. `strong_count == 1` is precisely
/// "every handler has exited"; polling it is cheap and needs no new channel or
/// registry.
fn wait_chain_released(chain: &Arc<Mutex<EconomicChain>>, deadline: Duration) -> bool {
    let until = Instant::now() + deadline;
    loop {
        if Arc::strong_count(chain) == 1 {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The bounds a node uses when an operator turns hardening off: permissive, but
/// still bounded. Nothing in a node is ever truly unbounded.
fn permissive_limits() -> crate::net_hardening::HardeningLimits {
    crate::net_hardening::HardeningLimits {
        max_connections: 1024,
        max_connections_per_ip: 1024,
        accept_burst: 4096,
        accepts_per_sec: 4096,
        per_source_accept_burst: 4096,
        per_source_accepts_per_sec: 4096,
        request_burst: 100_000,
        requests_per_sec: 100_000,
        ban_threshold: u32::MAX,
        max_tracked_peers: 4096,
        ..crate::net_hardening::HardeningLimits::default()
    }
}

/// Load the explorer index, or build it from the chain when there is none, when
/// it is corrupt, or when it describes a different chain. The index is a cache:
/// losing it costs a rebuild and nothing else.
fn open_index(
    config: &NodeConfig,
    chain: &EconomicChain,
    profile: &NetworkProfile,
) -> Result<Explorer, NodeError> {
    let cfg = ExplorerConfig {
        pow_limit: profile.pow_limit,
        network: profile.address_network,
    };
    let allocations = (profile.allocations)();
    let path = config.index_path();
    if path.exists() {
        if let Ok(mut loaded) = crate::econ_explorer::store::load(&path) {
            if sync_to_chain(&mut loaded, chain, &allocations).is_ok() {
                return Ok(loaded);
            }
        }
    }
    let mut fresh = Explorer::new(cfg);
    rebuild_from_chain(&mut fresh, chain, &allocations)
        .map_err(|e| NodeError::Explorer(format!("{e:?}")))?;
    Ok(fresh)
}

#[cfg(test)]
mod tests;
