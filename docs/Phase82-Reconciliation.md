# Phase 82 — Reconciliation

Phase 82 stopped at the end of Task 2 when reproducing the cap mismatch exposed a
durability defect. Phases 82A, 82B and 82C then changed the storage layer
underneath the original plan. This document reconciles that plan against current
reality before Tasks 3–9 resume.

**Summary: three of the four original findings are resolved, one option's score
changes materially, and one original recommendation is withdrawn.**

## 1. Storage-v2 commit ordering

| | |
|---|---|
| **Original assumption** | `add_block`/`submit_block` mutate index and chain, then persist. A failed persist leaves state advanced past disk. Any cap check would fire *after* mutation. |
| **Current reality** | Phase 82A inverted the order. `persist_new_tip`, `persist_side` and `persist_reorged_chain` are durable commit boundaries; a failure leaves height, tip, balances, nonces, supply, work and every index untouched. |
| **Why it changed** | Finding B-1, measured. |
| **Guidance changes?** | **Yes, and it simplifies Task 4.** "Reject before expensive mutation" no longer needs bespoke pre-flight plumbing — any check placed in the persist path is automatically before mutation. |
| **Docs change?** | Yes — Size-Boundary-Map's "state mutated on failure" column is now "No" everywhere. |
| **Withdraw anything?** | No. |

## 2. Restart semantics and the commit watermark

| | |
|---|---|
| **Original assumption** | Not considered. Phase 82 treated persistence as a single success/failure event. |
| **Current reality** | Phase 82B made `blocks_dat_verified_len` the authoritative commit watermark. A record appended without a completed commit is an uncommitted tail: logged, truncated, never adopted. |
| **Why it changed** | Phase 82A's fix exposed that "record durable" ≠ "commit durable". |
| **Guidance changes?** | **Yes.** A rejected oversized block now has fully determined restart behavior. Task 4 does not need to invent tail cleanup — it already exists and is tested. |
| **Docs change?** | Yes — the cap-alignment docs must reference the watermark rather than implying record-authoritative recovery. |
| **Withdraw anything?** | Yes — see §8. |

## 3. Filesystem durability

| | |
|---|---|
| **Original assumption** | Not considered. |
| **Current reality** | Phase 82C added a post-rename directory `fsync` on Unix; Windows has none available through `std` (measured). macOS omits `F_FULLFSYNC`. |
| **Why it changed** | Follow-up from 82B's crash matrix. |
| **Guidance changes?** | **No.** Cap alignment is orthogonal to durability. Task 4 must simply not regress it. |
| **Docs change?** | No. |
| **Withdraw anything?** | No. |

## 4. Storage capability reporting

| | |
|---|---|
| **Original assumption** | Finding B-3: an oversized block was reported as `StorageError::Corrupt` — "your data is damaged" — for an intact store. |
| **Current reality** | Phase 82A added `StorageError::Unsupported`, carrying block hash prefix, height, actual size and the cap, with no payload contents. |
| **Why it changed** | B-3 fixed. |
| **Guidance changes?** | **Yes.** Task 4's "explicit capability errors" requirement is already half-built; the shared bound should reuse `Unsupported` rather than invent a parallel error type. |
| **Docs change?** | Yes — B-3 marked resolved. |
| **Withdraw anything?** | No. |

## 5. v1 / v2 persistence semantics

| | |
|---|---|
| **Original assumption** | Finding B-4: v1 has no record cap, v2 has 32 MiB, and nothing declares which is authoritative. Unchanged by 82A–82C. |
| **Current reality** | **Still true.** This is the one original finding that is entirely unresolved, and it is the substance of Tasks 3–4. |
| **Why it changed** | It did not. |
| **Guidance changes?** | No — but a new constraint emerged: see §7. |
| **Docs change?** | On completion. |
| **Withdraw anything?** | No. |

## 6. Relay and synchronization assumptions

| | |
|---|---|
| **Original assumption** | Finding B-2: `send()` enforces no size limit, so a `GetBlocks` response can exceed the receiver's `MAX_MESSAGE_BYTES`. Corrected during Phase 82 to note it is unreachable via Veltris's own header-first sync, which fetches blocks one at a time. |
| **Current reality** | **Still true and still unfixed.** The server answers `GetBlocks` from any peer, so a peer can request a response its own reader must then reject. |
| **Why it changed** | It did not. |
| **Guidance changes?** | No. Remains in scope for Task 4 as a send-side budget. |
| **Docs change?** | On completion. |
| **Withdraw anything?** | No. |

## 7. New constraint discovered during reconciliation

Not present in the original plan, and it constrains Task 4 directly.

**An operational bound must apply to *accepting new blocks*, never to *reading
existing data*.**

`Chain::load_on_network` and `Chain::load_v2` re-validate and apply stored blocks
**directly**, bypassing `commit_extend`/`persist_new_tip`. That is fortunate: a
bound placed in the persist path cannot make an existing store unreadable. Had
the bound been placed in validation or in the load path, any store already
holding an oversized block would fail to open — which is a Phase 82 stop
condition ("previously committed data becomes unreadable").

Task 4 therefore enforces at the persistence seam only.

## 8. Recommendation withdrawn

**Withdrawn: Phase 82's framing of Option D as "keep distinct caps but reject
before mutation with explicit capability errors" as an open choice.**

It is no longer a choice, because **82A and 82B already implemented everything
Option D describes**: rejection happens before mutation, errors are explicit and
bounded, and restart behavior is deterministic. Option D is now the *status quo*,
not a candidate.

That reframes Task 3 entirely. The question is no longer "how should we reject
safely" — that is done and tested. The only remaining question is:

> **Should storage v1 refuse what storage v2 cannot store, so the two backends
> agree?**

Everything else in the original option matrix is either already built or
unchanged.

## 9. Findings status entering Task 3

| Finding | Status | Resolved by |
|---|---|---|
| **B-1** state mutated before persistence | **Resolved** | 82A |
| **B-2** send path enforces no size limit | Open | — (Task 4) |
| **B-3** size limit misreported as corruption | **Resolved** | 82A |
| **B-4** v1/v2 unequal capability, no declared contract | Open | — (Tasks 3–4) |
| **G-02** consensus block-size decision | **Deliberately open** | governance |

Measured boundaries from Phase 82 are unchanged and remain valid: 414-byte base
block, ~371 bytes per transfer, ~90,400 transactions to exceed
`MAX_RECORD_BYTES`, ~180,900 to exceed `MAX_MESSAGE_BYTES`, and a
default-template block at ~372 KiB — 0.9% of the v2 cap.
