//! The faucet — a Veltris node that hands out test coins (Phase 126 M3).
//!
//! # Why it is a node
//!
//! A transaction moves between nodes over relay connections: a peer that dials
//! this node pulls what it holds, and — since Phase 127 C-1a — this node offers
//! what it holds to the relay peers it dials, which fetch it over that same
//! connection. Either way the faucet has to *hold* the transaction in a mempool,
//! and a mempool that can accept a transaction needs a chain-derived UTXO view.
//! The faucet is therefore an ordinary node with a wallet and an HTTP front door,
//! and its payouts propagate by exactly the mechanism every other node's
//! transactions do.
//!
//! The consequence an operator must plan for: **the faucet needs at least one
//! relay peer** — one it dials, or one that dials it — or its transactions never
//! leave the building. Configuration can express the intent; only traffic proves
//! it, so §[`Readiness`] reports the intent and the metrics report the traffic.
//!
//! # It is outside consensus
//!
//! The faucet validates nothing and decides nothing about the chain. It builds a
//! transaction with the ordinary wallet API and offers it to the ordinary
//! mempool, which is the sole authority on whether it is admissible. Nothing
//! here can mint, and a bug here costs coins or availability — never a fork.
//!
//! # It never holds a key it was compiled with
//!
//! The signing key is read from a file the operator supplies. The published
//! testnet faucet secret in [`testnet`](crate::econ_node::testnet) is a *test
//! fixture* and this binary does not reference it.

pub mod limits;
pub mod server;

#[cfg(test)]
mod tests;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::econ_address::Address;
use crate::econ_node::{Node, NodeConfig, WalletAccess, testnet};
use crate::econ_wallet::SpendRequest;
use crate::econ_wallet_store::Passphrase;

use limits::{AuditEntry, Disposition, Ledger, Limits, Pending, Refusal};

/// Where the faucet's own settings live, inside the data directory.
pub const CONFIG_FILE: &str = "faucet.toml";
/// Where the durable ledger lives.
pub const LEDGER_FILE: &str = "faucet-ledger.json";
/// The operator kill switch: while this file exists in the data directory,
/// payouts are refused and every other surface keeps answering.
///
/// A file rather than an endpoint, deliberately. An endpoint on the public
/// front door would need a credential to protect it, and a control that
/// depends on the service still being healthy is the wrong shape for a control
/// you reach for when the service is not. Creating the file needs nothing but
/// filesystem access, works when the HTTP door is saturated, survives a crash,
/// and is undone by deleting it.
pub const DISABLED_FILE: &str = "faucet.disabled";

/// Which forwarded header, if any, the faucet will read a client address from.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForwardedHeader {
    /// Trust nothing. The direct peer is the client. **The default.**
    #[default]
    None,
    /// `X-Forwarded-For`, read right to left — see
    /// [`server::attribute_source`].
    XForwardedFor,
}

impl ForwardedHeader {
    /// The header name to look for, lowercased, or `None`.
    pub fn header_name(&self) -> Option<&'static str> {
        match self {
            ForwardedHeader::None => None,
            ForwardedHeader::XForwardedFor => Some("x-forwarded-for"),
        }
    }
}

/// The front door's own transport bounds.
///
/// Separate from the node's `[hardening]`, which governs the node's listeners
/// and has never had any effect here. Phase 127 M5.1 measured that: `240/60`
/// and `2/1` in `node.toml` produced the same 315 served requests, because the
/// faucet built its bounds from compiled defaults either way.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrontDoor {
    /// Requests allowed in a burst, per attributed client address.
    pub request_burst: u64,
    /// Sustained requests per second, per attributed client address.
    pub requests_per_sec: u64,
}

impl Default for FrontDoor {
    fn default() -> FrontDoor {
        let d = crate::net_hardening::HardeningLimits::default();
        FrontDoor {
            request_burst: d.request_burst,
            requests_per_sec: d.requests_per_sec,
        }
    }
}

/// The faucet's settings. The node's own `node.toml` is separate and untouched —
/// a service-specific concern has no business widening the node's schema.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaucetConfig {
    /// Path to the file holding the signing key, relative to the data directory
    /// or absolute. **Never compiled in.**
    pub key_file: PathBuf,
    /// Address the HTTP front door binds to. Loopback by default; a public
    /// faucet is meant to be fronted by a reverse proxy that terminates TLS and
    /// does the coarse rate limiting.
    pub bind: String,
    /// Port for it.
    pub port: u16,
    /// A payout is refused unless a synchronization round succeeded within this
    /// many seconds. Fail closed: a faucet that cannot see the chain must not
    /// guess at balances.
    pub max_sync_age_secs: u64,
    /// How long a pending payout may go unseen before it is expired.
    pub pending_expiry_secs: u64,
    /// Validate, build, and sign — but never admit or relay.
    pub dry_run: bool,
    /// Addresses permitted to speak for a client — the reverse proxies in front
    /// of this faucet, and nothing else.
    ///
    /// **Empty by default**, which means no forwarded header is ever read and
    /// the direct peer is always the client. Naming a proxy here is a decision
    /// an operator takes deliberately; it is not inferred from anything.
    #[serde(default)]
    pub trusted_proxies: Vec<String>,
    /// Which forwarded header to read, once the peer is trusted.
    #[serde(default)]
    pub forwarded_header: ForwardedHeader,
    /// The front door's transport bounds.
    #[serde(default)]
    pub front_door: FrontDoor,
    /// The abuse controls.
    pub limits: Limits,
}

impl Default for FaucetConfig {
    fn default() -> FaucetConfig {
        FaucetConfig {
            key_file: PathBuf::from("faucet.key"),
            bind: "127.0.0.1".to_string(),
            port: 28450,
            max_sync_age_secs: 300,
            pending_expiry_secs: 3_600,
            dry_run: false,
            trusted_proxies: Vec::new(),
            forwarded_header: ForwardedHeader::None,
            front_door: FrontDoor::default(),
            limits: Limits::default(),
        }
    }
}

impl FaucetConfig {
    /// The configuration file inside a data directory.
    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join(CONFIG_FILE)
    }

    /// Read from `path`.
    pub fn load(path: &Path) -> Result<FaucetConfig, FaucetError> {
        let text = std::fs::read_to_string(path)
            .map_err(|_| FaucetError::Config(format!("could not read {}", path.display())))?;
        let cfg: FaucetConfig = toml::from_str(&text)
            .map_err(|e| FaucetError::Config(format!("{} is not valid: {e}", path.display())))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Write to `path`.
    pub fn save(&self, path: &Path) -> Result<(), FaucetError> {
        let text = toml::to_string_pretty(self)
            .map_err(|e| FaucetError::Config(format!("not encodable: {e}")))?;
        std::fs::write(path, text)
            .map_err(|_| FaucetError::Config(format!("could not write {}", path.display())))
    }

    /// Reject a configuration that cannot behave sensibly.
    pub fn validate(&self) -> Result<(), FaucetError> {
        self.limits
            .validate()
            .map_err(|e| FaucetError::Config(e.to_string()))?;
        if self.bind.parse::<std::net::IpAddr>().is_err() {
            return Err(FaucetError::Config(format!(
                "`bind` is `{}`, but it must be an IP address this host owns",
                self.bind
            )));
        }
        if self.max_sync_age_secs == 0 {
            return Err(FaucetError::Config(
                "max_sync_age_secs must be greater than zero; a faucet that never \
                 considers itself synchronized can never pay"
                    .to_string(),
            ));
        }
        // Retention must outlive the longest cooldown, or a retry arriving late
        // in a cooldown would find its record already forgotten and be judged as
        // a new request rather than replayed.
        if self.limits.audit_retention < 64 {
            return Err(FaucetError::Config(
                "audit_retention below 64 makes retry replay unreliable".to_string(),
            ));
        }
        for p in &self.trusted_proxies {
            if p.parse::<std::net::IpAddr>().is_err() {
                return Err(FaucetError::Config(format!(
                    "`{p}` in trusted_proxies is not an IP address. A trusted proxy is \
                     identified by the address it connects from, not by a hostname — a name \
                     that resolves differently later would silently change who is trusted"
                )));
            }
        }
        // Fail closed, and say so. A header policy with nobody trusted to send
        // it would either be ignored (a control that looks configured and is
        // not) or honoured from anyone (a control worse than none).
        if self.forwarded_header != ForwardedHeader::None && self.trusted_proxies.is_empty() {
            return Err(FaucetError::Config(
                "forwarded_header is set but trusted_proxies is empty. A forwarded header is \
                 only ever read from an address named in trusted_proxies; set that list, or \
                 set forwarded_header = \"none\""
                    .to_string(),
            ));
        }
        if self.front_door.request_burst == 0 || self.front_door.requests_per_sec == 0 {
            return Err(FaucetError::Config(
                "front_door.request_burst and front_door.requests_per_sec must both be \
                 greater than zero; zero would refuse every request"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// The trusted proxies, parsed. Empty unless an operator named them.
    pub fn trusted_proxy_addrs(&self) -> Vec<std::net::IpAddr> {
        self.trusted_proxies
            .iter()
            .filter_map(|p| p.parse::<std::net::IpAddr>().ok())
            .collect()
    }
}

/// Everything that can go wrong, as a sentence an operator can act on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum FaucetError {
    /// The configuration is unusable.
    Config(String),
    /// The key file is missing, unreadable, or not a key.
    Key(String),
    /// The ledger could not be read or written.
    Ledger(String),
    /// The node underneath failed.
    Node(String),
    /// The wallet could not build or submit the payment.
    Wallet(String),
}

impl core::fmt::Display for FaucetError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            FaucetError::Config(m) => write!(f, "configuration: {m}"),
            FaucetError::Key(m) => write!(f, "key: {m}"),
            FaucetError::Ledger(m) => write!(f, "ledger: {m}"),
            FaucetError::Node(m) => write!(f, "node: {m}"),
            FaucetError::Wallet(m) => write!(f, "wallet: {m}"),
        }
    }
}
impl std::error::Error for FaucetError {}

/// What state the faucet is in, reported at startup and on every status read.
///
/// Four states rather than one boolean, because "not paying" has four different
/// causes and an operator needs to know which one they have.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Readiness {
    /// Synchronized, funded, and paying.
    Ready,
    /// Still catching up. Payouts are refused until it is current — a faucet
    /// that pays from a stale view is guessing.
    Synchronizing {
        /// What it can see now.
        height: u64,
        /// Why it is not considered current yet.
        detail: String,
    },
    /// Running, but something an operator should fix. It still pays.
    Degraded {
        /// What is wrong.
        detail: String,
    },
    /// Not running, and will not. Terminal.
    Failed {
        /// What is wrong.
        detail: String,
    },
    /// An operator switched payouts off. Everything else keeps working, and
    /// removing the file switches it back on without a restart.
    Disabled {
        /// Where the switch is, so the message names the file to delete.
        detail: String,
    },
}

impl Readiness {
    /// A stable label for metrics.
    pub fn label(&self) -> &'static str {
        match self {
            Readiness::Ready => "ready",
            Readiness::Synchronizing { .. } => "synchronizing",
            Readiness::Degraded { .. } => "degraded",
            Readiness::Failed { .. } => "failed",
            Readiness::Disabled { .. } => "disabled",
        }
    }
    /// Whether payouts are permitted in this state.
    pub fn may_pay(&self) -> bool {
        matches!(self, Readiness::Ready | Readiness::Degraded { .. })
    }
}

/// The answer to one funding request.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// Paid. The transaction is in the local mempool and offered to peers.
    Granted {
        /// Transaction identity, hex.
        txid: String,
        /// Stardust paid.
        amount: u64,
    },
    /// A retry of a request already decided. The original answer, unchanged.
    Replayed {
        /// Transaction identity, hex, when the original was granted.
        txid: Option<String>,
        /// What became of the original.
        disposition: Disposition,
    },
    /// Built and signed, but deliberately not submitted.
    DryRun {
        /// Transaction identity, hex — what would have been broadcast.
        txid: String,
        /// Stardust that would have been paid.
        amount: u64,
    },
    /// Refused by an abuse control.
    Refused(Refusal),
    /// Refused because the faucet is not in a state to pay.
    Unavailable {
        /// Which state, by [`Readiness::label`].
        state: &'static str,
        /// What an operator or caller should know.
        detail: String,
    },
    /// The request itself was malformed.
    BadRequest {
        /// What was wrong with it.
        detail: String,
    },
}

/// A faucet: a node, a wallet holding an externally supplied key, and a ledger.
pub struct Faucet {
    node: Node,
    config: FaucetConfig,
    ledger: Ledger,
    ledger_path: PathBuf,
    disabled_path: PathBuf,
    readiness: Readiness,
    last_sync_ok: Option<Instant>,
    started: Instant,
}

impl Faucet {
    /// Read a 32-byte signing key from a file.
    ///
    /// Accepts hex, with or without surrounding whitespace. Never accepts a key
    /// from anywhere else — no environment variable, no default, no constant.
    pub fn read_key(path: &Path) -> Result<[u8; 32], FaucetError> {
        let text = std::fs::read_to_string(path).map_err(|e| {
            FaucetError::Key(format!(
                "could not read the key file at {} ({e}). The faucet will not \
                 start without one, and there is no compiled-in fallback.",
                path.display()
            ))
        })?;
        let trimmed = text.trim();
        let bytes = hex::decode(trimmed).map_err(|_| {
            FaucetError::Key(format!(
                "the key file at {} is not 64 hex characters",
                path.display()
            ))
        })?;
        if bytes.len() != 32 {
            return Err(FaucetError::Key(format!(
                "the key file at {} holds {} bytes; a signing key is 32",
                path.display(),
                bytes.len()
            )));
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&bytes);
        Ok(key)
    }

    /// Open a faucet over an initialized data directory.
    ///
    /// Every failure here is terminal and reported as [`Readiness::Failed`] by
    /// the caller: a missing key and a corrupt ledger are both reasons not to
    /// start, never reasons to start with defaults.
    pub fn open(dir: &Path) -> Result<Faucet, FaucetError> {
        Faucet::open_with(dir, None)
    }

    /// How the faucet's node will use its wallet — and so which passphrase,
    /// if any, [`Faucet::open_with`] needs — from `node.toml` and the wallet
    /// file alone: no secret, nothing written.
    pub fn wallet_access(dir: &Path) -> Result<WalletAccess, FaucetError> {
        let node_config = NodeConfig::load(&NodeConfig::path_in(dir))
            .map_err(|e| FaucetError::Node(format!("{e}")))?;
        Node::wallet_access_for(&node_config).map_err(|e| FaucetError::Node(format!("{e}")))
    }

    /// [`Faucet::open`] with the passphrase of an encrypted wallet (M-13):
    /// handed to the node's single wallet open and consumed there. A
    /// passphrase for a plaintext wallet is refused, as is a missing one for
    /// an encrypted wallet; there is no plaintext fallback.
    pub fn open_with(dir: &Path, passphrase: Option<Passphrase>) -> Result<Faucet, FaucetError> {
        let config = FaucetConfig::load(&FaucetConfig::path_in(dir))?;
        let key_path = if config.key_file.is_absolute() {
            config.key_file.clone()
        } else {
            dir.join(&config.key_file)
        };
        let key = Faucet::read_key(&key_path)?;

        let ledger_path = dir.join(LEDGER_FILE);
        let ledger = Ledger::load(&ledger_path).map_err(FaucetError::Ledger)?;

        let node_config = NodeConfig::load(&NodeConfig::path_in(dir))
            .map_err(|e| FaucetError::Node(format!("{e}")))?;
        let mut node = Node::open_with(node_config, passphrase)
            .map_err(|e| FaucetError::Node(format!("{e}")))?;

        // Use the operator's key for this session only, so the wallet can spend
        // what it owns. A session key is never written: not when the wallet is
        // saved, not at shutdown, not in a backup. The key file stays the only
        // durable copy (Custody.md §1).
        node.wallet_mut()
            .import_session_private_key(key, "faucet")
            .map_err(|e| FaucetError::Wallet(format!("{e:?}")))?;
        // Rescan after the import. `Node::open` syncs the wallet from chain
        // state *before* this key exists, so without this the faucet's own coins
        // are invisible to it and every payout fails with "out of spendable
        // coins" on a wallet that is demonstrably funded.
        {
            let chain = Arc::clone(node.chain());
            let guard = chain
                .lock()
                .map_err(|_| FaucetError::Node("chain unavailable".to_string()))?;
            node.wallet_mut().sync_from_chain_state(&guard);
        }

        let disabled_path = dir.join(DISABLED_FILE);
        let readiness = if disabled_path.exists() {
            Readiness::Disabled {
                detail: format!(
                    "payouts are switched off; delete {} to resume",
                    disabled_path.display()
                ),
            }
        } else if node.config().all_peers().is_empty() {
            Readiness::Degraded {
                detail: "no peers are configured, so nothing can pull this faucet's \
                         transactions and no payout will ever reach the network"
                    .to_string(),
            }
        } else {
            Readiness::Synchronizing {
                height: 0,
                detail: "starting".to_string(),
            }
        };

        Ok(Faucet {
            node,
            config,
            ledger,
            ledger_path,
            disabled_path,
            readiness,
            last_sync_ok: None,
            started: Instant::now(),
        })
    }

    /// Start the node's listeners.
    pub fn start(&mut self) -> Result<Vec<SocketAddr>, FaucetError> {
        self.node
            .start()
            .map_err(|e| FaucetError::Node(format!("{e}")))
    }

    /// The faucet's own address, for funding it.
    pub fn address(&self) -> Result<Address, FaucetError> {
        Address::decode_for(
            &self.node.config().mining.payout_address,
            testnet::ADDRESS_NETWORK,
        )
        .map_err(|e| FaucetError::Wallet(format!("{e:?}")))
    }

    /// The node underneath, for the run loop.
    pub fn node_mut(&mut self) -> &mut Node {
        &mut self.node
    }
    /// The configuration in force.
    pub fn config(&self) -> &FaucetConfig {
        &self.config
    }
    /// The ledger.
    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }
    /// The current state.
    pub fn readiness(&self) -> &Readiness {
        &self.readiness
    }
    /// Where the kill switch lives, so an operator can be told the path rather
    /// than have to know it.
    pub fn disabled_path(&self) -> &Path {
        &self.disabled_path
    }
    /// Enforce the audit retention period now. Returns records dropped.
    ///
    /// Called at startup as well as per request: a faucet that served nothing
    /// for a month would otherwise keep every record of the month before it,
    /// because nothing had happened to trigger the sweep.
    pub fn enforce_retention(&mut self, now: u64) -> usize {
        let dropped = self.ledger.prune_audit(now, &self.config.limits);
        if dropped > 0 {
            let _ = self.persist();
        }
        dropped
    }

    /// Reconcile every pending payout against the local chain and mempool.
    ///
    /// Called once at startup, before the first request is served. For each
    /// pending payout, exactly one of:
    ///
    /// - **complete** — the transaction is in the index, so it reached a block;
    /// - **leave alone** — it is in the mempool, still offered to peers;
    /// - **rebroadcast** — it is in neither, but young enough to retry, so it is
    ///   re-admitted. Re-admitting the *same signed bytes* is safe: it either
    ///   takes, is a duplicate, or conflicts because it already confirmed;
    /// - **expire** — in neither, and past `pending_expiry_secs`. The coins were
    ///   never delivered. That is recorded rather than hidden, because the
    ///   recipient's cooldown is still burnt and an operator may want to refund.
    ///
    /// This is the answer to "what happens if a transaction was admitted locally
    /// but had not propagated before shutdown": it is found here and retried,
    /// and if it cannot be, it is expired loudly rather than forgotten.
    pub fn reconcile(&mut self, now: u64) -> Result<(), FaucetError> {
        let pending: Vec<Pending> = self.ledger.pending().to_vec();
        if pending.is_empty() {
            return Ok(());
        }
        for p in pending {
            let txid_bytes = match hex::decode(&p.txid) {
                Ok(b) if b.len() == 32 => {
                    let mut a = [0u8; 32];
                    a.copy_from_slice(&b);
                    a
                }
                // A pending entry we cannot even parse is not actionable; retire
                // it rather than carry it forever.
                _ => {
                    self.ledger.note_recovery("unparseable");
                    self.ledger.settle(&p.request_id, Disposition::Expired);
                    continue;
                }
            };
            if self
                .node
                .explorer()
                .is_some_and(|e| e.transactions().contains(&txid_bytes))
            {
                self.ledger.note_recovery("completed");
                self.ledger.settle(&p.request_id, Disposition::Completed);
                continue;
            }
            let in_mempool = {
                let mempool = Arc::clone(self.node.mempool());
                let guard = mempool
                    .lock()
                    .map_err(|_| FaucetError::Node("mempool unavailable".to_string()))?;
                guard.contains(&txid_bytes)
            };
            if in_mempool {
                self.ledger.note_recovery("still_pending");
                continue;
            }
            if now.saturating_sub(p.at) >= self.config.pending_expiry_secs {
                self.ledger.note_recovery("expired");
                self.ledger.settle(&p.request_id, Disposition::Expired);
                continue;
            }
            // Young, and in neither place: re-admit the same signed bytes.
            match self.readmit(&p) {
                Ok(()) => {
                    self.ledger.note_recovery("rebroadcast");
                    self.ledger.note_rebroadcast();
                    self.ledger.note_readmit(&p.request_id);
                }
                Err(_) => {
                    // Rejection here means the inputs are gone — which almost
                    // always means it confirmed and the index has not caught up.
                    // Leave it pending; the next reconciliation will see it.
                    self.ledger.note_recovery("readmit_refused");
                }
            }
        }
        self.persist()
    }

    /// Re-admit an already-signed transaction. No new signing, no new ledger
    /// entry — this is the same payout, offered again.
    fn readmit(&mut self, p: &Pending) -> Result<(), FaucetError> {
        let raw = hex::decode(&p.raw)
            .map_err(|_| FaucetError::Wallet("pending transaction is not hex".to_string()))?;
        let tx = crate::block_body::Transaction::deserialize(&raw)
            .map_err(|e| FaucetError::Wallet(format!("{e:?}")))?;
        let mempool = Arc::clone(self.node.mempool());
        let mut guard = mempool
            .lock()
            .map_err(|_| FaucetError::Node("mempool unavailable".to_string()))?;
        self.node
            .wallet_mut()
            .submit(&mut guard, &tx)
            .map(|_| ())
            .map_err(|e| FaucetError::Wallet(format!("{e:?}")))
    }

    /// Note that a synchronization round succeeded, and refresh readiness.
    pub fn note_sync(&mut self, ok: bool) {
        if ok {
            self.last_sync_ok = Some(Instant::now());
        }
        self.refresh_readiness();
    }

    /// Recompute the state from what is observable.
    pub fn refresh_readiness(&mut self) {
        if matches!(self.readiness, Readiness::Failed { .. }) {
            return;
        }
        // The kill switch is checked first and re-checked every round, so
        // removing the file resumes payouts without a restart. Recomputing it
        // rather than latching it is what makes the switch reversible; a
        // latched flag would need a restart to clear, which is the property
        // `dry_run` already has and the reason it is not the kill switch.
        if self.disabled_path.exists() {
            self.readiness = Readiness::Disabled {
                detail: format!(
                    "payouts are switched off; delete {} to resume",
                    self.disabled_path.display()
                ),
            };
            return;
        }
        let height = self.node.status().map(|s| s.height).unwrap_or(0);
        if self.node.config().all_peers().is_empty() {
            // Degraded, not failed: it runs, it can be inspected, and an
            // operator can add a peer without restarting from scratch. But it
            // cannot deliver, and the state says so rather than implying health.
            self.readiness = Readiness::Degraded {
                detail: "no peers are configured, so nothing pulls this faucet's \
                         transactions and no payout can reach the network"
                    .to_string(),
            };
            return;
        }
        let fresh = self
            .last_sync_ok
            .is_some_and(|at| at.elapsed().as_secs() <= self.config.max_sync_age_secs);
        if !fresh {
            self.readiness = Readiness::Synchronizing {
                height,
                detail: format!(
                    "no synchronization round has succeeded within {}s",
                    self.config.max_sync_age_secs
                ),
            };
            return;
        }
        self.readiness = Readiness::Ready;
    }

    /// Bring [`Readiness::Disabled`] into line with the switch file, now.
    ///
    /// Both directions: setting it when the file appears, and recomputing the
    /// real state when it is removed, so a resume needs neither a restart nor
    /// a wait for the next loop cycle.
    fn sync_switch(&mut self) {
        if matches!(self.readiness, Readiness::Failed { .. }) {
            return;
        }
        let off = self.disabled_path.exists();
        match (off, matches!(self.readiness, Readiness::Disabled { .. })) {
            (true, false) => {
                self.readiness = Readiness::Disabled {
                    detail: format!(
                        "payouts are switched off; delete {} to resume",
                        self.disabled_path.display()
                    ),
                };
            }
            (false, true) => self.refresh_readiness(),
            _ => {}
        }
    }

    /// Mark the faucet failed. Terminal.
    pub fn fail(&mut self, detail: impl Into<String>) {
        self.readiness = Readiness::Failed {
            detail: detail.into(),
        };
    }

    /// Serve one funding request.
    ///
    /// The order is deliberate and every step of it fails closed:
    /// replay first (so a retry is answered, never re-paid), then readiness,
    /// then the address, then the abuse controls, then the money.
    pub fn request(
        &mut self,
        now: u64,
        request_id: &str,
        address_text: &str,
        source: &str,
    ) -> Outcome {
        self.ledger.note_request();
        let owned_id;
        let request_id = if request_id.trim().is_empty() {
            owned_id = self.derive_request_id(now, address_text, source);
            owned_id.as_str()
        } else {
            request_id
        };

        // 1. A retry is answered from the ledger. This must come before the
        //    limits: re-running them would refuse the caller's own earlier
        //    success on cooldown, which is the wrong answer to "did it work?".
        if let Some(prior) = self.ledger.replay(request_id) {
            let answer = Outcome::Replayed {
                txid: prior.txid.clone(),
                disposition: prior.disposition,
            };
            self.ledger.note_replay();
            let _ = self.persist();
            return answer;
        }

        // 2. The kill switch, re-read here rather than trusted from the last
        //    refresh.
        //
        //    The serve loop also checks it, every 500ms, and that is what keeps
        //    `/status` current. But the loop competes for this same mutex with
        //    every request being served, so a switch decided only there has a
        //    latency that depends on scheduling rather than on anything an
        //    operator can be told. Measured at M5: refusal on the *next*
        //    request, 7-14ms across probe rates from one per second to as fast
        //    as the client could go, against 197-1021ms when the same switch
        //    was left to the loop. One `exists` call, on a request that is
        //    already about to write a ledger entry, buys a bound.
        //
        //    Note what is deliberately *not* gated: a replay. Step 1 answers a
        //    repeated request id from the ledger before reaching here, because
        //    a retry asking "did my earlier request work?" deserves the same
        //    answer it got the first time. It pays nothing.
        self.sync_switch();
        // 3. A faucet that cannot see the chain must not guess, and one an
        //    operator has switched off must not pay.
        if !self.readiness.may_pay() {
            let (state, detail) = match &self.readiness {
                Readiness::Synchronizing { detail, .. } => ("synchronizing", detail.clone()),
                Readiness::Failed { detail } => ("failed", detail.clone()),
                Readiness::Disabled { detail } => ("disabled", detail.clone()),
                _ => ("unavailable", String::new()),
            };
            // A kill-switch refusal is *audited*. The moment an operator most
            // needs to know who was asking is the moment they have switched
            // payouts off, and a switch that stops the record at the same time
            // it stops the money would take the evidence with it. The other
            // not-paying states are conditions rather than decisions and are
            // already visible in the counters, so only this one is recorded.
            if matches!(self.readiness, Readiness::Disabled { .. }) {
                self.ledger.record_denial(
                    now,
                    request_id,
                    address_text,
                    source,
                    self.config.limits.payout_stardust,
                    &Refusal::Disabled,
                    &self.config.limits,
                );
                let _ = self.persist();
            }
            return Outcome::Unavailable { state, detail };
        }

        // 3. The address must be one this network can pay.
        let address = match Address::decode_for(address_text, testnet::ADDRESS_NETWORK) {
            Ok(a) => a,
            Err(e) => {
                return Outcome::BadRequest {
                    detail: format!(
                        "`{}` is not a {} address ({e:?})",
                        shorten(address_text),
                        testnet::ADDRESS_NETWORK.hrp()
                    ),
                };
            }
        };

        let amount = self.config.limits.payout_stardust;
        self.ledger.prune(now, self.config.limits.window_secs);
        self.ledger.prune_audit(now, &self.config.limits);

        // 4. The abuse controls.
        if let Err(refusal) =
            self.ledger
                .decide(now, address_text, source, amount, &self.config.limits)
        {
            self.ledger.record_denial(
                now,
                request_id,
                address_text,
                source,
                amount,
                &refusal,
                &self.config.limits,
            );
            let _ = self.persist();
            return Outcome::Refused(refusal);
        }

        // 5. Build and sign. Failure here is a refusal, never a silent pass.
        let spend = SpendRequest::pay(&address, amount);
        let tx = match self.node.wallet().create_transaction(&spend) {
            Ok((_plan, tx)) => tx,
            Err(e) => {
                return Outcome::Unavailable {
                    state: self.readiness.label(),
                    detail: format!(
                        "the faucet could not build a payment ({e:?}) — it is \
                         most likely out of spendable coins"
                    ),
                };
            }
        };
        let txid = hex::encode(tx.txid());

        // 6. Dry run stops here, having proved everything except the spending.
        //    Nothing is recorded: a rehearsal that consumed a budget would make
        //    the rehearsal itself the thing to be careful about.
        if self.config.dry_run {
            return Outcome::DryRun { txid, amount };
        }

        // 7. Record durably, *then* submit. A crash between these two costs one
        //    denied retry until reconciliation; the opposite order costs a
        //    second payout and turns a retry loop into a drain.
        let pending = Pending {
            request_id: request_id.to_string(),
            txid: txid.clone(),
            raw: hex::encode(tx.serialize()),
            at: now,
            readmits: 0,
        };
        self.ledger.record_grant(
            now,
            request_id,
            address_text,
            source,
            amount,
            pending,
            &self.config.limits,
        );
        if let Err(e) = self.persist() {
            // The ledger is the safety mechanism. If it cannot be written, the
            // faucet stops paying rather than paying unaccountably.
            self.fail(format!("the ledger could not be written: {e}"));
            return Outcome::Unavailable {
                state: "failed",
                detail: "the faucet ledger could not be written, so no payout can \
                         be accounted for and none will be made"
                    .to_string(),
            };
        }

        // 8. Submit through the ordinary mempool, the sole authority.
        let mempool = Arc::clone(self.node.mempool());
        let admitted = match mempool.lock() {
            Ok(mut guard) => self.node.wallet_mut().submit(&mut guard, &tx),
            Err(_) => {
                return Outcome::Unavailable {
                    state: self.readiness.label(),
                    detail: "the mempool is unavailable".to_string(),
                };
            }
        };
        match admitted {
            Ok(_) => Outcome::Granted { txid, amount },
            Err(e) => {
                // Recorded but not admitted. Reconciliation will retry it; the
                // request stays spent so a retry loop cannot turn a rejection
                // into repeated signing.
                Outcome::Unavailable {
                    state: self.readiness.label(),
                    detail: format!(
                        "the payment was recorded but the mempool refused it \
                         ({e:?}); it will be retried"
                    ),
                }
            }
        }
    }

    /// Replace the configuration. Test-only: production configuration is read
    /// once at open and never mutated, so nothing can change limits under a
    /// request that is already being decided.
    #[cfg(test)]
    pub fn set_config_for_test(&mut self, config: FaucetConfig) {
        self.config = config;
    }

    /// Derive a request id for a caller that supplied none.
    ///
    /// Bucketed by the address cooldown, so an accidental double-submit inside
    /// one cooldown replays the first answer rather than paying twice — while a
    /// legitimate request after the cooldown expires lands in a new bucket and
    /// gets a new id. A purely address-derived id would be idempotent *forever*
    /// and the address could never be funded a second time.
    fn derive_request_id(&self, now: u64, address: &str, source: &str) -> String {
        let bucket = now / self.config.limits.per_address_cooldown_secs.max(1);
        let mut h = blake3::Hasher::new();
        h.update(b"veltris/faucet/derived-request-id");
        h.update(address.as_bytes());
        h.update(b"|");
        h.update(source.as_bytes());
        h.update(b"|");
        h.update(&bucket.to_le_bytes());
        hex::encode(&h.finalize().as_bytes()[..16])
    }

    /// Write the ledger.
    pub fn persist(&self) -> Result<(), FaucetError> {
        self.ledger
            .save(&self.ledger_path)
            .map_err(FaucetError::Ledger)
    }

    /// Seconds since this faucet started.
    pub fn uptime_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    /// Stop the node cleanly.
    pub fn shutdown(self) -> Result<(), FaucetError> {
        let _ = self.persist();
        self.node
            .shutdown()
            .map_err(|e| FaucetError::Node(format!("{e}")))
    }
}

/// A value, shortened for an error message. Request input is never echoed back
/// unbounded.
fn shorten(value: &str) -> String {
    const MAX: usize = 32;
    if value.chars().count() <= MAX {
        return value.to_string();
    }
    let head: String = value.chars().take(MAX).collect();
    format!("{head}…")
}

/// One reading of a faucet, for the read-only surface.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FaucetObservation {
    /// State label.
    pub state: &'static str,
    /// Detail behind the state, when there is one.
    pub detail: String,
    /// Chain height as this faucet sees it.
    pub height: u64,
    /// Peers configured.
    pub peers: usize,
    /// Seconds since start.
    pub uptime_secs: u64,
    /// Whether payouts are currently permitted.
    pub paying: bool,
    /// Whether this is a dry-run faucet.
    pub dry_run: bool,
    /// Stardust remaining in the lifetime budget, when there is one.
    pub lifetime_remaining: Option<u64>,
    /// Stardust remaining in the current window.
    pub window_remaining: u64,
    /// Payouts awaiting confirmation.
    pub pending: usize,
    /// The counters.
    pub counters: limits::Counters,
}

impl Faucet {
    /// Take a reading. Read-only: nothing here reports a balance, an address, or
    /// anything that could be turned into a key.
    pub fn observe(&self, now: u64) -> FaucetObservation {
        let (state, detail) = match &self.readiness {
            Readiness::Ready => ("ready", String::new()),
            Readiness::Synchronizing { detail, .. } => ("synchronizing", detail.clone()),
            Readiness::Degraded { detail } => ("degraded", detail.clone()),
            Readiness::Failed { detail } => ("failed", detail.clone()),
            Readiness::Disabled { detail } => ("disabled", detail.clone()),
        };
        let l = &self.config.limits;
        let spent = self.ledger.window_spent(now, l.window_secs);
        FaucetObservation {
            state,
            detail,
            height: self.node.status().map(|s| s.height).unwrap_or(0),
            peers: self.node.config().all_peers().len(),
            uptime_secs: self.uptime_secs(),
            paying: self.readiness.may_pay(),
            dry_run: self.config.dry_run,
            lifetime_remaining: if l.lifetime_max_stardust == 0 {
                None
            } else {
                Some(
                    l.lifetime_max_stardust
                        .saturating_sub(self.ledger.lifetime_paid()),
                )
            },
            window_remaining: l.window_max_stardust.saturating_sub(spent),
            pending: self.ledger.pending().len(),
            counters: self.ledger.counters().clone(),
        }
    }
}

/// The audit record type, re-exported for callers that render it.
pub type Audit = AuditEntry;
