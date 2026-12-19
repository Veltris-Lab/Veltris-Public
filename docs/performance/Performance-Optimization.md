# Performance optimization

**Phase 124.** The three super-linear paths the Phase-120 audit measured, why
each one was super-linear, what replaced it, and what the replacement is worth
in measured numbers.

Every change here is an implementation change. Consensus, protocol behaviour,
serialization, validation, wallet semantics, the RPC protocol, explorer indexing
rules, the pool protocol, the genesis, and the network identifiers are all
untouched. The selection *rule*, the template *contents*, and every chain-work
*value* are identical before and after — §4 is how that is checked rather than
asserted.

- The audit that recorded these: [Private-Testnet-Readiness.md §3.3](../release/Private-Testnet-Readiness.md)
- The tooling: `veltris-ops bench --scaling`

---

## 1. Summary

| # | path | before | after | at |
|---|---|---|---|---|
| **P-1** | `Mempool::block_template` selection | 30.46 ms | **432 µs** — 70× | 800 transactions |
| **P-2** | per-candidate re-derivation in the builder | 614 µs | **gone** | 800 transactions |
| **P-3** | `econ_explorer::rebuild` cumulative work | 7.28 ms | **424 µs** — 17× | 200 blocks |
| — | block assembly, end to end | 31.97 ms | **3.37 ms** — 9.5× | 800 transactions |

The absolute numbers matter less than the shape. Doubling the input used to
roughly quadruple the cost; now it roughly doubles it:

| sweep | before, per doubling | after, per doubling |
|---|---|---|
| template selection (200 → 400 → 800) | ×4.62, ×4.77 | ×2.74, ×2.59 |
| explorer rebuild (50 → 100 → 200) | ×3.48, ×3.52 | ×1.88, ×2.09 |

---

## 2. Baseline

`cargo build --release`, Windows 11, one desktop machine, 10 samples per point,
medians unless stated. Produced by `veltris-ops bench --scaling --iterations 10`
against `d2fde80`, the commit this phase started from.

| measurement | min | median | p95 | max |
|---|---|---|---|---|
| template selection n=200 | 1.36 ms | 1.38 ms | 1.56 ms | 1.56 ms |
| template selection n=400 | 6.13 ms | 6.38 ms | 6.92 ms | 6.92 ms |
| template selection n=800 | 28.90 ms | 30.46 ms | 32.44 ms | 32.44 ms |
| block assembly n=800 | 31.44 ms | 31.97 ms | 35.29 ms | 35.29 ms |
| explorer rebuild h=50 | 578 µs | 595 µs | 1.30 ms | 1.30 ms |
| explorer rebuild h=100 | 2.05 ms | 2.07 ms | 2.16 ms | 2.16 ms |
| explorer rebuild h=200 | 7.09 ms | 7.28 ms | 7.78 ms | 7.78 ms |

### Why the standard benchmark set could not see any of this

The Phase-122 set measures a node doing ordinary work at ordinary sizes: a
four-transaction mempool, a twenty-block chain. At n = 4 a quadratic and a
linearithmic implementation are indistinguishable. The sweep exists because
finding a quadratic requires varying the input, and a benchmark that never
varies its input can only ever report a constant.

---

## 3. The optimizations

### P-1 — selection stops rescanning

**Before.** The rule is: repeatedly take the best entry among those not yet
selected, whose in-mempool parents are all selected, and which still fits the
weight and count caps — best meaning highest fee rate, ties broken by smallest
`txid`. It was implemented by **rescanning every entry on every pick**. Picking
n entries out of n therefore cost O(n²), and a template is rebuilt on every
mempool change.

**After.** The same rule, maintained incrementally:

- `unmet` counts each entry's not-yet-selected parents. An entry becomes *ready*
  exactly when that count reaches zero.
- `ready` is a `BTreeSet` ordered by fee rate descending then `txid` ascending,
  so **its first element is the best ready entry** — no scan required.
- Selecting an entry decrements its children's counts, which is the only way an
  entry can newly become ready.

The one subtlety is the size test. `weight` never decreases, so an entry that
does not fit now can never fit later; dropping it from `ready` permanently is
equivalent to skipping it on every future pass. Its children keep a parent that
is never selected, so they never become ready — which is exactly what the rescan
did with them.

Cost: O(n log n) in entries plus O(e log n) in parent→child edges.

**A second change on the same path.** `block_template()` cloned every candidate
before the builder had decided which ones it wanted. `template_candidates()`
returns borrowed candidates, and the builder clones only what actually goes in
the body. `block_template()` remains, unchanged in behaviour, as the cloning
wrapper.

### P-2 — the builder stops re-deriving what it was handed

**Before.** For every candidate the builder serialized the transaction to learn
its length, hashed it into a `txid`, and looked the mempool entry back up to
read its fee. All three numbers were already recorded at admission.

**After.** `TemplateCandidate` carries `size`, `fee`, `txid`, and the
transaction. The builder reads them.

**Why the size is safe to reuse, precisely.** Admission serializes the
transaction, requires those bytes to deserialize back into an *identical*
transaction (`MempoolError::NonCanonical` otherwise), and records that length. A
transaction in the mempool therefore has exactly one canonical serialization,
and its recorded size is that serialization's length. This is not a cache that
could go stale: entries are immutable once admitted, and a candidate can only be
produced from an admitted entry.

### P-3 — the rebuild carries its total forward

**Before.** `rebuild_from_chain` asked `cumulative_work(chain, height)` for every
block, and that helper walks the headers from genesis. O(height) per block,
O(height²) per rebuild. `update_to_chain` did the same per appended block, so
extending an index by k blocks over a chain of height h cost O(k·h).

**After.** One running total. `extend_work` is the single step the old loop
repeated, lifted out so a caller walking every height can carry the total
instead of recomputing it. The standalone `cumulative_work` is unchanged and
still public — it is now written in terms of `extend_work`, and the tests use it
as the reference answer.

Chain work is a sum. A running sum over the same headers, in the same order,
using the same frozen `chain_work` helpers, produces the same `U256`. A header
whose `nbits` will not decode, or whose work is unrepresentable, contributes
nothing — exactly the two `continue`s the original loop took.

---

## 4. How "identical behaviour" is checked

Not asserted — tested, against the old implementation.

| what | test |
|---|---|
| the Phase-122 selection loop, kept verbatim as the reference answer | `econ_mempool::tests::reference_selection` |
| independent transactions: same transactions, same order | `…::selection_matches_the_reference_rule_for_independent_transactions` |
| every fee rate tied, so the whole order is the `txid` tie-break | `…::selection_matches_the_reference_rule_when_fee_rates_tie` |
| parent→child→grandchild chains, and children really do follow parents | `…::selection_matches_the_reference_rule_with_dependency_chains` |
| a weight cap that truncates — the case where entries leave the ready set | `…::selection_matches_the_reference_rule_when_the_weight_cap_bites` |
| a count cap that truncates | `…::selection_matches_the_reference_rule_when_the_count_cap_bites` |
| the cloning wrapper agrees with the borrowed one | `…::block_template_still_returns_the_same_transactions_as_the_candidates` |
| a candidate's size **is** `tx.serialize().len()`, and its fee is the entry's | `…::a_candidate_carries_the_size_and_fee_the_mempool_recorded` |
| every rebuilt block carries exactly `cumulative_work(chain, height)`, after a rebuild **and** after an incremental extension | `econ_explorer::tests::a_rebuild_assigns_exactly_the_standalone_cumulative_work` |

The pre-existing `a rebuild must reproduce the incremental index` test covers
P-3 from the other direction, and `property_identical_input_identical_template`
covers determinism.

---

## 5. Measurements

### The sweep

`veltris-ops bench --scaling --iterations 10`, release, same machine, medians.
The "after" column is the second of two sweeps; the first gave 58 µs / 171 µs /
396 µs for selection and 103 / 196 / 469 µs for rebuild, so the run-to-run spread
is a few percent and none of the conclusions rest on it. Ten samples is enough
for a median and **not** enough for a p95 — the max column occasionally catches
an allocator or scheduler hiccup (one 1.62 ms sample at n = 800) and should be
read as noise, not as a tail latency.

| measurement | before | after | change |
|---|---|---|---|
| template selection n=200 | 1.38 ms | 61 µs | **22.6× faster** (−95.6%) |
| template selection n=400 | 6.38 ms | 167 µs | **38.2× faster** (−97.4%) |
| template selection n=800 | 30.46 ms | 432 µs | **70.5× faster** (−98.6%) |
| block assembly n=800 | 31.97 ms | 3.37 ms | **9.5× faster** (−89.5%) |
| explorer rebuild h=50 | 595 µs | 108 µs | **5.5× faster** (−81.8%) |
| explorer rebuild h=100 | 2.07 ms | 203 µs | **10.2× faster** (−90.2%) |
| explorer rebuild h=200 | 7.28 ms | 424 µs | **17.2× faster** (−94.2%) |

### P-2 measured on its own

`redundant sizing n=800` times exactly the work the builder no longer does —
800 × (serialize + `txid` + entry lookup) — and reports **614 µs** per template
at that size. After the change that cost is not reduced but *absent*, so 614 µs
is the whole of what P-2 saves per template here.

It is a measurement rather than a subtraction between two other benchmarks on
purpose: inferring a component by subtracting two independently measured medians
attributes the noise of both to the component.

### What did **not** change

The standard nine-benchmark set, which is the regression guard rather than the
target:

| measurement | Phase 123 | Phase 124 |
|---|---|---|
| block template (4 candidates) | 23 µs | 24 µs |
| wallet rescan | 18 µs | 17 µs |
| **explorer rebuild (20 blocks)** | 119 µs | **52 µs** |
| block propagation | 50.7 ms | 56.8 ms |
| synchronization | 453 ms | 435 ms |
| rpc request latency | 3.48 ms | 3.07 ms |
| shutdown latency | 51.4 ms | 52.8 ms |
| node restart | 46.2 ms | 45.8 ms |
| peer recovery | 51.2 ms | 52.3 ms |

Medians, 20 samples each. Eight of the nine are unchanged within the run-to-run
spread of one desktop machine — which is the point: these paths were not the
target, and they did not get slower.

The ninth is the one that should have moved. **Explorer rebuild at height 20
halved**, from 119 µs to 52 µs, because P-3 applies at every height — twenty
blocks is enough for one walk-from-genesis per block to cost more than one
running total, even though it is nowhere near enough to *see* the quadratic. A
20-block chain was the largest rebuild the standard set ever measured, and this
is the only trace of P-3 it could ever have shown.

`block template` at 4 candidates is 24 µs against 23 µs. There is no signal in
that either way; four candidates is not a measurement of a selection algorithm.

### Memory

Two answers, because the soak is not a sensitive enough instrument to measure a
transient per-call allocation, and saying so is more useful than quoting it as
if it were.

**Structurally**, per template of n candidates:

| | before | after |
|---|---|---|
| selection bookkeeping | `BTreeSet<Txid>` of what was selected — 32 B × n | `unmet` (≈48 B × n) + `ready` (≈48 B × ready entries) |
| transactions cloned | **every candidate**, before the builder decided what it wanted | only what goes in the body |

At n = 800 the new bookkeeping is tens of kilobytes. The clone it removes is 800
transactions — an order of magnitude more, and the reason the *net* allocation
on the builder's path went down rather than up. `block_template()`, the cloning
wrapper kept for compatibility, still clones everything; nothing that mattered
for performance uses it.

**Measured**, from `veltris-ops soak --nodes 5 --secs 900`, the same shape as the
Phase-123 run:

| | Phase 123 | Phase 124 |
|---|---|---|
| blocks mined | 672 | 661 |
| verification failures | 0 | 0 |
| memory, end | 36.5 MB | 36.9 MB |
| memory, peak | 36.6 MB | 37.2 MB |
| CPU | 55.6% of one core | 48.3% of one core |

Memory is flat: 36.9 MB at height 661 against 36.5 MB at height 672 is the same
per-block figure, and both are the ~8 KB/block/node that Phase 122 established.
The CPU column moved in the direction the change predicts, but two runs on two
days on a desktop is not a controlled experiment and it is not offered as one —
the sweep in §5 is the controlled measurement.

---

## 6. Tradeoffs

1. **Selection now holds two index structures.** `unmet` (one `usize` per entry)
   and `ready` (one 48-byte key per ready entry) are built per call, where the
   old loop held only a `BTreeSet<Txid>` of what it had selected. At n = 800
   that is tens of kilobytes, transient, against tens of milliseconds of CPU —
   and it is *less* allocation than the path it replaced, because the builder no
   longer clones every candidate before deciding which to keep.
2. **`template_candidates` borrows the mempool.** The builder holds a `&Mempool`
   for the length of assembly. It already did; the borrow is now visible in the
   type rather than implicit in a sequence of lookups. Nothing may mutate the
   mempool while a template is being assembled, which was already true and is
   now enforced by the compiler.
3. **`cumulative_work` is still O(height).** It is unchanged on purpose: it is
   the reference the tests compare against, and callers that want one height's
   work should not pay for a rebuild's bookkeeping. Only the *rebuild* carries a
   running total.
4. **The sweep's mempool fixtures are synthetic.** Their coins come from a
   constructed UTXO set rather than a mined chain, because funding 800
   independent transactions from a real chain would measure the funding. Every
   transaction is real, signed, and admitted through `Mempool::admit`; what is
   not real is where the coins came from. The rebuild sweep uses a real mined
   chain, because a rebuild reads real bodies.
5. **One machine, one run each.** These are relative costs, not a specification.

---

## 7. Remaining bottlenecks

1. **`Pool::broadcast_jobs` is O(sessions × jobs)** — `next_job` is called per
   subscribed session and each call re-runs job expiry. Recorded by the Phase-120
   audit as the fourth item and **not addressed here**: it is in the pool
   protocol's implementation, this phase's three targets were the named ones, and
   at the configured bounds (256 sessions × 4096 jobs) it is noticeable only at a
   scale the private testnet does not reach.
2. **Selection is still super-linear in the sweep** — ×2.6 per doubling rather
   than ×2. That is the `log n` in the `BTreeSet`, plus allocation. Removing it
   would need a different data structure for a smaller return than this phase
   already got.
3. **Synchronization contacts peers one at a time** (Phase 123, §7). Unchanged.
4. **A template is still rebuilt from scratch on every mempool change.** The
   rebuild is now cheap, but an incremental template — updating the selection as
   entries arrive rather than recomputing it — is a further order of magnitude
   for a much larger design change.
5. **Nothing here has been measured above n = 800 or height 200.** The shape is
   established over three points each; extrapolating it is a guess.

---

## 8. Related

- [Private-Testnet-Readiness.md](../release/Private-Testnet-Readiness.md) — the
  audit that recorded P-1, P-2, and P-3
- [Operational-Correctness.md](../testnet/Operational-Correctness.md) — Phase 123
- [Operational-Validation.md](../testnet/Operational-Validation.md) — the
  standard benchmark set and what it is for
