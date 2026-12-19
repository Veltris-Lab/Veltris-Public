//! Outbound transaction announcement (Phase 127 C-1a, P2P-1).
//!
//! Relay used to run one way: a node pulled from the peers it dialled, and served
//! the peers that dialled it, so a node nobody dialled — any node behind NAT —
//! could never get its own transaction out. C-1a lets a client offer what it
//! holds over the connection it opened, with messages the protocol already had:
//!
//! ```text
//!   client ── Announcement(txid) ──► server
//!          ◄──── RequestTx([txid]) ──  wants it          (anything else: not now)
//!          ─── Transaction(bytes) ──►
//!          ◄──── InventoryTx([txid]) ─  received — NOT accepted; the server's node
//!                                       admits it later through Mempool::admit
//! ```
//!
//! This module is the client's bookkeeping: what to offer each peer, so a
//! transaction is offered to a peer at most once per [`AnnounceLimits::ttl`], a
//! peer is never offered what it just advertised, a round offers a bounded
//! number, and a peer that answered the first offer with a rejection — an older
//! node that serves only pulls — is left alone for [`AnnounceLimits::no_push_ttl`]
//! instead of being asked every round. Only transactions in the mempool's relay
//! set are ever offered, so nothing is relayed onward before it was admitted.

use super::peer_transport::PeerTarget;
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use crate::econ_mempool::{MempoolError, Txid};

/// Bounds on what a node offers its peers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AnnounceLimits {
    /// Transactions offered to one peer in one round.
    pub per_round: usize,
    /// How long a peer is not offered the same transaction again.
    pub ttl: Duration,
    /// How long a peer that refused offers is not offered anything.
    pub no_push_ttl: Duration,
    /// Remembered (peer, transaction) pairs; the oldest go first beyond this.
    pub max_entries: usize,
}

impl Default for AnnounceLimits {
    fn default() -> AnnounceLimits {
        AnnounceLimits {
            per_round: 32,
            ttl: Duration::from_secs(600),
            no_push_ttl: Duration::from_secs(600),
            max_entries: 65_536,
        }
    }
}

/// What this node has offered to whom.
#[derive(Debug)]
pub struct AnnounceLedger {
    limits: AnnounceLimits,
    announced: BTreeMap<(PeerTarget, Txid), Instant>,
    no_push: BTreeMap<PeerTarget, Instant>,
}

impl AnnounceLedger {
    pub fn push_allowed(&self, peer: SocketAddr, now: Instant) -> bool {
        self.push_allowed_target(peer.into(), now)
    }
    pub fn mark_no_push(&mut self, peer: SocketAddr, now: Instant) {
        self.mark_no_push_target(peer.into(), now)
    }
    pub fn mark(&mut self, peer: SocketAddr, txid: Txid, now: Instant) {
        self.mark_target(peer.into(), txid, now)
    }
    pub fn plan(
        &mut self,
        peer: SocketAddr,
        candidates: &[Txid],
        advertised: &BTreeSet<Txid>,
        now: Instant,
    ) -> Vec<Txid> {
        self.plan_target(peer.into(), candidates, advertised, now)
    }

    /// An empty ledger.
    pub fn new(limits: AnnounceLimits) -> AnnounceLedger {
        AnnounceLedger {
            limits,
            announced: BTreeMap::new(),
            no_push: BTreeMap::new(),
        }
    }

    /// Whether `peer` may be offered anything now.
    pub(crate) fn push_allowed_target(&self, peer: PeerTarget, now: Instant) -> bool {
        self.no_push
            .get(&peer)
            .is_none_or(|at| now.duration_since(*at) >= self.limits.no_push_ttl)
    }

    /// `peer` answered an offer with a rejection: it does not take pushes.
    pub(crate) fn mark_no_push_target(&mut self, peer: PeerTarget, now: Instant) {
        self.no_push.insert(peer, now);
    }

    /// `peer` has been offered `txid`, whatever it answered.
    pub(crate) fn mark_target(&mut self, peer: PeerTarget, txid: Txid, now: Instant) {
        self.announced.insert((peer, txid), now);
    }

    /// What to offer `peer` this round: relay-set transactions it has not been
    /// offered within the TTL and did not just advertise, at most
    /// [`AnnounceLimits::per_round`].
    pub(crate) fn plan_target(
        &mut self,
        peer: PeerTarget,
        candidates: &[Txid],
        advertised: &BTreeSet<Txid>,
        now: Instant,
    ) -> Vec<Txid> {
        self.prune(now);
        let mut out = Vec::new();
        for txid in candidates {
            if out.len() >= self.limits.per_round {
                break;
            }
            if advertised.contains(txid) {
                // It already holds it; remember that rather than ask next round.
                self.mark_target(peer, *txid, now);
                continue;
            }
            let fresh = self
                .announced
                .get(&(peer, *txid))
                .is_some_and(|at| now.duration_since(*at) < self.limits.ttl);
            if !fresh {
                out.push(*txid);
            }
        }
        out
    }

    /// Forget expired entries, and the oldest beyond the size bound.
    pub fn prune(&mut self, now: Instant) {
        let ttl = self.limits.ttl;
        self.announced.retain(|_, at| now.duration_since(*at) < ttl);
        let no_push_ttl = self.limits.no_push_ttl;
        self.no_push
            .retain(|_, at| now.duration_since(*at) < no_push_ttl);
        if self.announced.len() > self.limits.max_entries {
            let mut by_age: Vec<((PeerTarget, Txid), Instant)> =
                self.announced.iter().map(|(k, v)| (*k, *v)).collect();
            by_age.sort_by_key(|(_, at)| *at);
            let excess = self.announced.len() - self.limits.max_entries;
            for (key, _) in by_age.into_iter().take(excess) {
                self.announced.remove(&key);
            }
        }
    }

    /// Remembered (peer, transaction) pairs.
    pub fn len(&self) -> usize {
        self.announced.len()
    }

    /// Whether nothing is remembered.
    pub fn is_empty(&self) -> bool {
        self.announced.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Blocks (Phase 127 C-1a, P2P-2)
// ---------------------------------------------------------------------------

/// Blocks offered to one peer in one round.
pub const BLOCK_OFFERS_PER_ROUND: usize = 4;

/// The furthest a peer's tip is walked back looking for this node's active chain.
pub const MAX_ANCESTRY_WALK: usize = 64;

/// Which of this node's blocks to offer a peer whose tip is `peer_tip`, oldest
/// first, at most `cap`.
///
/// Only blocks on this node's **active** chain — its best chain, whatever the
/// block's origin: its own miner, a peer, a push — are ever offered, and only
/// those above the point where the peer's chain meets it:
///
/// - the peer's tip is on the active chain below the tip: offer what follows it;
/// - the peer's tip is a block this node knows on another branch: walk back at
///   most [`MAX_ANCESTRY_WALK`] headers to where it meets the active chain, and
///   offer the active blocks above that point. The peer's own fork choice
///   decides between the branches; nothing here does;
/// - the peer's tip is this node's tip, or unknown to this node (it will be
///   pulled first), or too far off the active chain: offer nothing.
///
/// A peer that already has this node's tip is offered nothing, so an offer can
/// never loop.
pub fn plan_block_push(
    chain: &crate::econ_chain::EconomicChain,
    peer_tip: (u64, [u8; 32]),
    cap: usize,
) -> Vec<[u8; 32]> {
    plan_block_push_within(chain, peer_tip, cap, MAX_ANCESTRY_WALK)
}

/// [`plan_block_push`], walking back at most `max_walk` headers.
pub fn plan_block_push_within(
    chain: &crate::econ_chain::EconomicChain,
    peer_tip: (u64, [u8; 32]),
    cap: usize,
    max_walk: usize,
) -> Vec<[u8; 32]> {
    use crate::econ_chain::HeaderBodyStatus;
    let tip = chain.economic_tip();
    let active = chain.frozen_chain().block_hashes();
    let top = tip.height as usize;
    if top >= active.len() || active[top] != tip.hash || peer_tip.1 == tip.hash {
        return Vec::new();
    }
    let on_active = |height: u64, hash: &[u8; 32]| {
        height <= tip.height && active.get(height as usize) == Some(hash)
    };
    let meet = if on_active(peer_tip.0, &peer_tip.1) {
        Some(peer_tip.0)
    } else {
        let mut cur = peer_tip.1;
        let mut found = None;
        for _ in 0..max_walk {
            let Some(header) = chain.header_by_hash(&cur) else {
                break;
            };
            if on_active(header.height, &cur) {
                found = Some(header.height);
                break;
            }
            cur = header.prev_hash;
        }
        found
    };
    let Some(meet) = meet else {
        return Vec::new();
    };
    (meet + 1..=tip.height)
        .map(|h| active[h as usize])
        .filter(|id| chain.block_status(id) == Some(HeaderBodyStatus::Active))
        .take(cap)
        .collect()
}

/// Whether a pushed block's rejection is evidence against the peer that sent it:
/// a header that fails the frozen pipeline (proof-of-work, target, timestamp
/// rules — judged here without a local clock, so skew cannot cause it), a body
/// that does not match its header, or an economically invalid body under a valid
/// header. Nothing an honest peer meets — a duplicate, an unknown parent, a
/// deferred header, or this node's own storage trouble — counts.
pub fn block_scorable(error: &crate::econ_chain::ChainIntegrationError) -> bool {
    use crate::econ_chain::ChainIntegrationError as E;
    matches!(
        error,
        E::InvalidHeader(_) | E::MerkleMismatch { .. } | E::EconomicallyInvalidBody { .. }
    )
}

/// Blocks this node has judged and refused, so a repeat is dropped without
/// another proof-of-work hash.
#[derive(Debug)]
pub struct RejectedBlocks {
    ttl: Duration,
    max_entries: usize,
    at: BTreeMap<[u8; 32], Instant>,
}

impl RejectedBlocks {
    /// An empty cache.
    pub fn new(ttl: Duration, max_entries: usize) -> RejectedBlocks {
        RejectedBlocks {
            ttl,
            max_entries,
            at: BTreeMap::new(),
        }
    }

    /// Remember that `id` was refused.
    pub fn insert(&mut self, id: [u8; 32], now: Instant) {
        let ttl = self.ttl;
        self.at.retain(|_, t| now.duration_since(*t) < ttl);
        if self.at.len() >= self.max_entries
            && let Some(oldest) = self.at.iter().min_by_key(|(_, t)| **t).map(|(k, _)| *k)
        {
            self.at.remove(&oldest);
        }
        self.at.insert(id, now);
    }

    /// Whether `id` was refused within the TTL.
    pub fn contains(&self, id: &[u8; 32], now: Instant) -> bool {
        self.at
            .get(id)
            .is_some_and(|t| now.duration_since(*t) < self.ttl)
    }

    /// Entries held.
    pub fn len(&self) -> usize {
        self.at.len()
    }

    /// Whether nothing is held.
    pub fn is_empty(&self) -> bool {
        self.at.is_empty()
    }
}

/// Whether a pushed transaction's rejection is evidence against the peer that
/// sent it. Only failures no honest node produces count: a bad signature, a
/// non-canonical encoding, a coinbase offered as a transaction. Everything a
/// well-behaved peer can meet in an honest race or with a different view of the
/// chain — duplicates, double spends, missing inputs, fees, limits, economic
/// checks that depend on the tip — is cached by the relay state and never
/// scored.
pub fn scorable(error: &MempoolError) -> bool {
    matches!(
        error,
        MempoolError::InvalidAuthorization | MempoolError::NonCanonical | MempoolError::IsCoinbase
    )
}
