// Side-branch retention policy (H-7). Included from econ_chain.rs as `mod side`.
//
// **Local resource policy, not consensus.** Nothing here decides whether a
// header or body is valid; it decides only how much valid side-branch state this
// node keeps in memory. A header or body dropped here is forgotten, never marked
// invalid: offered again, it is judged again, under the same policy.
//
// # What is retained, and why
//
// The committed header chain (`FrozenChain`) and its nodes are never touched:
// they are authoritative, persisted, and grow only by proof of work at the
// network's own difficulty. Everything else in the graph is **side state** — a
// header off the committed chain, and the body held in memory for it. Any peer
// can supply side state, and a branch forked from old history eases to the
// proof-of-work limit, so side state must be bounded by count and by bytes.
//
// Side state exists for one purpose: so a branch with more work than the active
// chain can be assembled and reorganized onto. So it is ranked by how close it
// is to doing that:
//
//   rank(node) = (not on an invalid path, cumulative work, identity)
//
// and the lowest-ranked state is dropped first. A branch with more work than
// another always outranks it, so no amount of lower-work state can displace the
// strongest competing branch; a branch through an economically invalid block
// ranks below every valid one, so invalidity never earns protection. The
// identity breaks ties, so the outcome depends only on the graph — never on
// arrival order or hash-map iteration order.
//
// **Headers** are dropped a leaf at a time, so a branch is cut back from its tip
// and no retained node ever loses its parent: the graph, its child index, and
// its byte index stay closed under ancestry. A branch's interior is never a
// leaf while its tip is retained, so the strongest branch is cut only once it
// alone exceeds the budget.
//
// **Bodies** are dropped separately, keeping the header: a body can be fetched
// again, and dropping it only makes the branch incomplete until it returns.
//
// Both budgets are counted exactly: every insert, attach, drop, invalidation and
// reorganization adjusts the running totals, and a reorganization — the one
// event that moves nodes between committed and side — recounts them from the
// graph.

use std::collections::BTreeSet;

use super::{EconomicChain, HeaderBodyStatus, HeaderId, HeaderNode};
use crate::block_body::{BlockBody, Transaction, TxInput, TxOutput};
use crate::u256::U256;

/// Side headers retained at most. A retained header costs about 0.5–1.2 KB with
/// its index entries, so this is ~10 MB, and it admits a competing branch more
/// than two weeks deep at the 150 s target spacing.
pub const MAX_SIDE_HEADERS: usize = 8_192;

/// Side-body memory retained at most, in [`body_cost`] units (an upper bound on
/// a body's heap footprint). 128 MiB holds over sixty maximum-size bodies.
pub const MAX_SIDE_BODY_COST: u64 = 128 * 1024 * 1024;

/// Per-allocation allowance (allocator header and rounding), deliberately
/// generous so the estimate stays an upper bound.
const ALLOC_SLACK: u64 = 32;

/// The two side-state budgets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SideLimits {
    /// Side headers retained at most.
    pub headers: usize,
    /// Side-body cost retained at most.
    pub body_cost: u64,
}

impl Default for SideLimits {
    fn default() -> SideLimits {
        SideLimits {
            headers: MAX_SIDE_HEADERS,
            body_cost: MAX_SIDE_BODY_COST,
        }
    }
}

/// Eviction rank: the smallest key is dropped first.
pub(super) type SideKey = (bool, U256, HeaderId);

/// An upper bound on the heap a decoded body occupies: every transaction's slot
/// (doubled, for vector growth), and its input and output allocations. Computed
/// from the body's shape alone, so it is the same however the body was built.
pub fn body_cost(body: &BlockBody) -> u64 {
    let slot = 2 * std::mem::size_of::<Transaction>() as u64;
    let input = std::mem::size_of::<TxInput>() as u64;
    let output = std::mem::size_of::<TxOutput>() as u64;
    let mut cost = std::mem::size_of::<BlockBody>() as u64 + ALLOC_SLACK;
    for tx in &body.transactions {
        cost = cost
            .saturating_add(slot)
            .saturating_add((tx.inputs.len() as u64).saturating_mul(input))
            .saturating_add((tx.outputs.len() as u64).saturating_mul(output))
            .saturating_add(2 * ALLOC_SLACK);
    }
    cost
}

/// The running side-state accounting.
#[derive(Debug, Default)]
pub(super) struct SideState {
    /// Side nodes with no child in the graph: the only headers that may be dropped.
    pub(super) leaves: BTreeSet<SideKey>,
    /// Side nodes holding a body.
    pub(super) bodies: BTreeSet<SideKey>,
    /// Side headers retained.
    pub(super) headers: usize,
    /// Total [`body_cost`] of side bodies retained.
    pub(super) body_cost: u64,
    pub(super) limits: SideLimits,
}

fn key(n: &HeaderNode) -> SideKey {
    (!n.invalid_path, n.total_work, n.hash)
}

impl EconomicChain {
    fn is_leaf(&self, id: &HeaderId) -> bool {
        self.children.get(id).is_none_or(|kids| kids.is_empty())
    }

    /// Account a side node just inserted (as a leaf, below its parent).
    pub(super) fn side_inserted(&mut self, id: HeaderId) {
        let Some(n) = self.graph.get(&id) else {
            return;
        };
        let (k, parent) = (key(n), n.parent);
        self.side.headers += 1;
        self.side.leaves.insert(k);
        if let Some(p) = self.graph.get(&parent) {
            if p.side {
                self.side.leaves.remove(&key(p));
            }
        }
    }

    /// Account a body just attached to `id`.
    pub(super) fn side_body_attached(&mut self, id: HeaderId) {
        let Some(n) = self.graph.get(&id) else {
            return;
        };
        if n.side && n.body.is_some() {
            self.side.body_cost = self.side.body_cost.saturating_add(n.body_cost);
            self.side.bodies.insert(key(n));
        }
    }

    /// Drop the lowest-ranked side headers until within budget.
    pub(super) fn enforce_side_headers(&mut self) {
        while self.side.headers > self.side.limits.headers {
            let Some(&(_, _, id)) = self.side.leaves.first() else {
                break;
            };
            self.evict_side_leaf(id);
        }
    }

    /// Drop the lowest-ranked side bodies until within budget.
    pub(super) fn enforce_side_bodies(&mut self) {
        while self.side.body_cost > self.side.limits.body_cost {
            let Some(&(_, _, id)) = self.side.bodies.first() else {
                break;
            };
            self.evict_side_body(id);
        }
    }

    /// Remove a side leaf and every reference to it.
    fn evict_side_leaf(&mut self, id: HeaderId) {
        let Some(n) = self.graph.remove(&id) else {
            return;
        };
        let k = key(&n);
        self.side.leaves.remove(&k);
        if self.side.bodies.remove(&k) {
            self.side.body_cost = self.side.body_cost.saturating_sub(n.body_cost);
        }
        self.side.headers = self.side.headers.saturating_sub(1);
        let bytes = n.header.serialize();
        if self.known_headers.get(&bytes) == Some(&id) {
            self.known_headers.remove(&bytes);
        }
        self.children.remove(&id);
        if let Some(kids) = self.children.get_mut(&n.parent) {
            kids.retain(|c| *c != id);
            if kids.is_empty() {
                self.children.remove(&n.parent);
            }
        }
        if self.is_leaf(&n.parent) {
            if let Some(p) = self.graph.get(&n.parent) {
                if p.side {
                    self.side.leaves.insert(key(p));
                }
            }
        }
    }

    /// Drop a side body, keeping its header. Not an invalidity: an
    /// `InvalidBody` stays so, anything else is waiting on a body again.
    fn evict_side_body(&mut self, id: HeaderId) {
        let Some(n) = self.graph.get_mut(&id) else {
            return;
        };
        let k = key(n);
        n.body = None;
        if n.status != HeaderBodyStatus::InvalidBody {
            n.status = HeaderBodyStatus::HeaderOnly;
        }
        let cost = std::mem::take(&mut n.body_cost);
        self.side.bodies.remove(&k);
        self.side.body_cost = self.side.body_cost.saturating_sub(cost);
        self.refresh_complete(id);
    }

    /// `start` was just marked `InvalidBody`: it and every descendant now sit on
    /// an invalid path, and rank below every valid node. Monotonic — a node's
    /// path never becomes valid again — so the walk visits each node once.
    pub(super) fn propagate_invalid(&mut self, start: HeaderId) {
        let mut work = vec![start];
        while let Some(h) = work.pop() {
            let Some(n) = self.graph.get_mut(&h) else {
                continue;
            };
            if n.invalid_path {
                continue;
            }
            let old = key(n);
            n.invalid_path = true;
            if n.side {
                let new = key(n);
                if self.side.leaves.remove(&old) {
                    self.side.leaves.insert(new);
                }
                if self.side.bodies.remove(&old) {
                    self.side.bodies.insert(new);
                }
            }
            if let Some(kids) = self.children.get(&h) {
                work.extend(kids.iter().copied());
            }
        }
    }

    /// Recount side state from the graph after the committed chain changed
    /// (a reorganization), then enforce both budgets.
    pub(super) fn rebuild_side_state(&mut self) {
        let frozen = &self.frozen;
        for (h, n) in self.graph.iter_mut() {
            n.side = frozen.hash_at(n.height) != Some(*h);
        }
        let limits = self.side.limits;
        self.side = SideState {
            limits,
            ..SideState::default()
        };
        let mut leaves = BTreeSet::new();
        let mut bodies = BTreeSet::new();
        let mut cost = 0u64;
        let mut headers = 0usize;
        for (h, n) in self.graph.iter() {
            if !n.side {
                continue;
            }
            headers += 1;
            if self.is_leaf(h) {
                leaves.insert(key(n));
            }
            if n.body.is_some() {
                bodies.insert(key(n));
                cost = cost.saturating_add(n.body_cost);
            }
        }
        self.side.leaves = leaves;
        self.side.bodies = bodies;
        self.side.headers = headers;
        self.side.body_cost = cost;
        self.enforce_side_headers();
        self.enforce_side_bodies();
    }

    /// Side headers retained.
    pub fn side_header_count(&self) -> usize {
        self.side.headers
    }

    /// Side bodies retained, and their total [`body_cost`].
    pub fn side_body_usage(&self) -> (usize, u64) {
        (self.side.bodies.len(), self.side.body_cost)
    }

    /// The side-state budgets in force.
    pub fn side_limits(&self) -> SideLimits {
        self.side.limits
    }

    /// Replace the budgets (tests use small ones) and enforce them at once.
    #[cfg(test)]
    pub(crate) fn set_side_limits(&mut self, limits: SideLimits) {
        self.side.limits = limits;
        self.enforce_side_headers();
        self.enforce_side_bodies();
    }

    /// Recompute every side-state total and index from the graph and compare it
    /// with the running accounting; also check the graph is closed under
    /// ancestry and its child and byte indexes match it exactly.
    #[cfg(test)]
    pub(crate) fn check_side_accounting(&self) -> Result<(), String> {
        let mut leaves = BTreeSet::new();
        let mut bodies = BTreeSet::new();
        let mut cost = 0u64;
        let mut headers = 0usize;
        let mut child_links = 0usize;
        for (h, n) in self.graph.iter() {
            if n.side != (self.frozen.hash_at(n.height) != Some(*h)) {
                return Err(format!("side flag wrong at height {}", n.height));
            }
            if n.parent != [0u8; 32] {
                if !self.graph.contains_key(&n.parent) {
                    return Err(format!("dangling parent at height {}", n.height));
                }
                if !self.children.get(&n.parent).is_some_and(|k| k.contains(h)) {
                    return Err(format!("missing child link at height {}", n.height));
                }
                child_links += 1;
            }
            let parent_invalid = self.graph.get(&n.parent).is_some_and(|p| p.invalid_path);
            let invalid = n.status == HeaderBodyStatus::InvalidBody || parent_invalid;
            if n.invalid_path != invalid {
                return Err(format!("invalid-path flag wrong at height {}", n.height));
            }
            if n.body.as_ref().map_or(0, body_cost) != n.body_cost {
                return Err(format!("body cost wrong at height {}", n.height));
            }
            if self.known_headers.get(&n.header.serialize()) != Some(h) {
                return Err(format!("byte index missing height {}", n.height));
            }
            if n.complete != self.branch_is_complete_reference(*h) {
                return Err(format!("completeness wrong at height {}", n.height));
            }
            if !n.side {
                continue;
            }
            headers += 1;
            if self.is_leaf(h) {
                leaves.insert(key(n));
            }
            if n.body.is_some() {
                bodies.insert(key(n));
                cost += n.body_cost;
            }
        }
        let indexed: usize = self.children.values().map(|k| k.len()).sum();
        if indexed != child_links || self.children.values().any(|k| k.is_empty()) {
            return Err(format!(
                "child index has {indexed} links, graph {child_links}"
            ));
        }
        if self.children.keys().any(|p| !self.graph.contains_key(p)) {
            return Err("child index names a node not in the graph".into());
        }
        if self.known_headers.len() != self.graph.len() {
            return Err("byte index size differs from the graph".into());
        }
        if headers != self.side.headers
            || leaves != self.side.leaves
            || bodies != self.side.bodies
            || cost != self.side.body_cost
        {
            return Err(format!(
                "side accounting: headers {}/{headers} bodies {}/{} cost {}/{cost}",
                self.side.headers,
                self.side.bodies.len(),
                bodies.len(),
                self.side.body_cost
            ));
        }
        Ok(())
    }
}
