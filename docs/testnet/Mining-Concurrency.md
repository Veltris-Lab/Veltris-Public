# Mining concurrency

**Phase 125.** A node that mined could barely answer its peers. This is the
defect, the fix, the proof that blocks did not change, and the measurements.

It was found by Phase 125's own multi-host validation rather than planned into
the phase, and it is fixed here rather than deferred because a public testnet
whose miners cannot serve is not a network — the defect invalidated the thing
this phase exists to establish.

---

## 1. The defect

A mining round used to hold the chain lock from the moment the template was
built until the block was connected — **including the entire nonce search**:

```text
  lock ──► build template ──► grind ──► connect ──► unlock
                              └── the listener needs this lock ──┘
```

A node's listener answers a peer through `body_net::ChainSource::with_chain`,
which takes that same lock. The `veltris-node start --mine` loop starts a new
round the instant the last one ends, so a continuously mining node held the lock
almost continuously and its listener almost never got in.

This is the mining-side twin of Phase 123's finding F-1, which removed network
I/O from under the same lock. The grind was the other thing that did not belong
there.

### How it was found

Two nodes on this host, bound to `0.0.0.0` and talking over the host's real LAN
address rather than loopback — the Phase 125 multi-host
exercise. The follower printed its banner and then nothing at all.

| | |
|---|---|
| follower vs **mining** node | **0 blocks in 32 seconds** |
| follower vs the **same node, mining off** | **652 blocks in under a second** |

---

## 2. The fix

Three steps instead of one:

```text
  lock ─► build template ─► unlock
                             grind for a nonce            (no lock held)
                                                   lock ─► connect ─► unlock
```

`src/econ_node/mod.rs`, `Node::mine_once`.

### Why the block is unchanged

- The template is built from **exactly the same chain and mempool state** as
  before — same lock, same order, same builder, same `now`.
- `mine_template` is **pure computation over that template**. It reads no shared
  state, so moving it outside the lock cannot change which nonce it finds.
- The block is connected through the **same `connect_block`**, and the mempool
  resynchronized through the same `resync_mempool`.

Consensus, PoW, serialization, the header, the Merkle root, the coinbase, and
the difficulty rule are all untouched. What changed is when a mutex is held.

### The one new case

The chain can now move while this node grinds. It cannot move by this node's own
hand — mining and synchronizing are both `&mut self`, so one thread does both —
but a future caller could. So the tip is re-checked before connecting, and a
block built on a superseded parent is **discarded** rather than connected as a
side branch. That keeps the outcome identical to the old code, which could never
produce such a block in the first place. It has not been observed to trigger.

---

## 3. Proof that blocks did not change

`econ_node::tests::mining_produces_exactly_the_block_it_did_before_the_grind_moved`
rebuilds, from outside the node, exactly what the old locked round did — build a
template from this chain and mempool, then grind it — and requires `mine_once`
to produce the same block:

```rust
assert_eq!(mined.hash, reference_hash);
assert_eq!(mined.body.serialize(), reference_body);
```

Three consecutive blocks, identity and full serialized body. This is the same
reference-implementation technique Phase 124 used for the template selection
rule: keep the old behaviour as the specification and require the new code to
match it.

---

## 4. Measurements

### End to end, over the LAN address

The test from §1, re-run against the fixed build. Alice mines continuously; Bob
follows.

| | before | after |
|---|---|---|
| follower progress vs a mining peer | **0 blocks in 32 s** | **174 blocks immediately**, then +78, +52, +38, +41, +36, +40, +37, +27 per round |
| blocks the miner produced meanwhile | — | 562 |

The follower now keeps pace with a peer mining flat out.

### Lock hold per round

`veltris-ops bench --scaling --iterations 20`, release:

| measurement | min | median | p95 | max |
|---|---|---|---|---|
| mining round (wall) | 24.26 ms | 48.23 ms | 270.36 ms | 325.88 ms |
| **mining lock hold** | 18.57 ms | **20.49 ms** | 21.25 ms | 24.93 ms |

Read this carefully, because it is less flattering than the end-to-end result
and that matters:

- **Before, these two rows were the same number**, by construction — the hold
  *was* the round. The lock is now held for roughly **42% of a median round**
  instead of ~100%, and the ~28 ms of grind per round is time the listener is
  free to be served in. That window is what turned 0 blocks into 174.
- **This benchmark understates the fix.** On this network a block is found in a
  few hashes, so the grind is short. At real difficulty the grind is the
  dominant term and the proportion held would approach zero.
- **The remaining 20 ms is `connect_block`**, which validates and *persists* the
  block — an fsync — while holding the chain lock. That is now the dominant
  hold. It is a genuine follow-on finding (§6), not something this phase fixed.

---

## 5. Validation

| | |
|---|---|
| block identity unchanged | `mining_produces_exactly_the_block_it_did_before_the_grind_moved` |
| lock hold is a fraction of the round | `mining_holds_the_chain_lock_for_a_fraction_of_a_round` |
| a peer can synchronize from a continuously mining node | `a_peer_can_synchronize_from_a_continuously_mining_node` |
| LAN re-run | §4 |
| operational validation | cluster 2/3/5, mesh, faults, benchmarks — see the phase report |

---

## 6. Remaining work

1. **`connect_block` holds the chain lock across a disk write.** At 20 ms per
   block that is now the longest a peer waits. Fixing it means either persisting
   outside the lock or making persistence asynchronous, both of which touch
   durability — the property that Phase 57's storage work exists to guarantee.
   Not a change to make casually, and not one to make in a phase about
   operability.
2. **Mining is single-threaded** and one round is one `max_hashes_per_round`
   budget. Unchanged here.
3. **The staleness check is untested in anger** because nothing currently
   advances the chain concurrently. It becomes load-bearing the moment mining
   moves to its own thread.

---

## 7. Related

- [Operational-Correctness.md](Operational-Correctness.md) — Phase 123's F-1, the
  same defect on the synchronization path
- [Node-Operator-Guide.md](Node-Operator-Guide.md) — running a mining node
- [Public-Testnet-Guide.md](Public-Testnet-Guide.md) — what still blocks a public launch
