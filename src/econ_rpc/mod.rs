//! Deterministic JSON-RPC node API for the frozen economic stack (Phase 116).
//!
//! **A wrapper, nothing more.** Every method here is a thin adapter over an
//! existing API: the chain coordinator ([`crate::econ_chain::EconomicChain`]), the
//! mempool ([`crate::econ_mempool::Mempool`]), the wallet
//! ([`crate::econ_wallet::Wallet`]), and the block-template builder
//! ([`crate::block_template::BlockTemplateBuilder`]). No consensus rule, no wallet
//! rule, and no validation lives in this layer:
//!
//! - a transaction reaches the mempool only through [`Mempool::admit`]
//!   (via [`crate::econ_wallet::Wallet::submit`]);
//! - a block reaches the chain only through
//!   [`crate::econ_chain::EconomicChain::connect_block`];
//! - a template comes only from the Phase-114 builder;
//! - a signature is produced only by [`crate::econ_wallet::Wallet::authorize`].
//!
//! It is named `econ_rpc` because [`crate::rpc`] is the **legacy** account/nonce
//! HTTP API of the incompatible legacy stack, which this phase does not touch.
//! The one thing it borrows from there is the pure, stateless body-size guard
//! [`crate::http_util::read_body_capped`] — reused rather than duplicated, and unable to
//! affect legacy behaviour.
//!
//! # Layout
//!
//! - [`errors`] — stable wire codes and the mapping from internal errors, with
//!   nothing internal (paths, key material) allowed into a message;
//! - [`types`] — JSON-RPC 2.0 envelope: batches, notifications, ids, params;
//! - [`methods`] — the method table and every handler;
//! - [`server`] — the HTTP transport and its worker pool.
//!
//! # Determinism
//!
//! A given request against a given node state always produces byte-identical JSON.
//! Object keys are emitted in sorted order (`serde_json`'s default map is ordered),
//! collections are sorted by a stable key, and the only clock-dependent values are
//! the ones that must be (`uptime`, and a template's `curtime`, which is passed in
//! explicitly).

pub mod errors;
pub mod methods;
pub mod policy;
pub mod server;
pub mod transport;
pub mod types;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::block_template::{BlockTemplate, BlockTemplateBuilder};
use crate::econ_address::AddressNetwork;
use crate::econ_chain::EconomicChain;
use crate::econ_mempool::Mempool;
use crate::econ_wallet::Wallet;

pub use errors::RpcError;

/// A peer this node has been configured to talk to. The frozen networking stack
/// is pull-based with a caller-supplied peer list (there is no gossip peer book),
/// so this is exactly what `getpeerinfo` can honestly report.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PeerEntry {
    /// The peer id used by the relay layers.
    pub id: u64,
    /// Its socket address, as configured.
    pub addr: String,
}

/// Everything the RPC layer may touch, behind one lock.
pub struct RpcNode {
    /// The authoritative chain coordinator.
    pub chain: EconomicChain,
    /// The deterministic mempool.
    pub mempool: Mempool,
    /// The node wallet.
    pub wallet: Wallet,
    /// The block-template builder (Phase 114).
    pub builder: BlockTemplateBuilder,
    /// The most recently issued template, for `submitblock` and `getminingstatus`.
    pub template: Option<BlockTemplate>,
    /// Configured peers, as reported by `getpeerinfo`.
    pub peers: Vec<PeerEntry>,
    /// The address network this node serves.
    pub network: AddressNetwork,
    /// When the node started (for `uptime`).
    pub started: Instant,
    /// Set by `stop`; the server's workers exit when they observe it.
    pub stop: Arc<AtomicBool>,
}

impl RpcNode {
    /// Assemble a node context from already-constructed components.
    pub fn new(
        chain: EconomicChain,
        mempool: Mempool,
        wallet: Wallet,
        builder: BlockTemplateBuilder,
    ) -> RpcNode {
        let network = wallet.network();
        RpcNode {
            chain,
            mempool,
            wallet,
            builder,
            template: None,
            peers: Vec::new(),
            network,
            started: Instant::now(),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The sighash chain id this node serves.
    pub fn chain_id(&self) -> u32 {
        self.wallet.chain_id()
    }

    /// Seconds since this context was created.
    pub fn uptime_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    /// Whether a stop has been requested.
    pub fn is_stopping(&self) -> bool {
        self.stop.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// The shared handle every worker uses.
pub type SharedNode = Arc<Mutex<RpcNode>>;

/// Wrap a node context for sharing.
pub fn share(node: RpcNode) -> SharedNode {
    Arc::new(Mutex::new(node))
}

#[cfg(test)]
mod tests;
