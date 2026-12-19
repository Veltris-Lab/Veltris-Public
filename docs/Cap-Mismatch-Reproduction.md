# Cap Mismatch — Reproduction

Phase 82 Task 2. Measured behavior of the transport/storage cap relationship,
with the exact figures produced by `tests/cap_mismatch_reproduction.rs`.

> **Outcome: the Phase 77 / Phase 78 mismatch is confirmed, and reproducing it
> exposed a defect those phases did not predict.** Phase 82 stopped before
> implementation under its own stop conditions. See
> [Findings](#findings) and [Why this phase stopped](#why-this-phase-stopped).

## How to reproduce

```text
# cheap arithmetic checks (run by default)
cargo test --release --test cap_mismatch_reproduction

# the two heavy reproductions (~34 MiB, 90k signatures, ~25 s)
cargo test --release --test cap_mismatch_reproduction -- --ignored --nocapture
```

## Measured figures

All values from a release build on Windows 11, `main` at `ab8fb3e`.

| Quantity | Measured |
|---|---|
| `MAX_MESSAGE_BYTES` (transport) | 67,108,864 |
| `MAX_RECORD_BYTES` (storage v2) | 33,554,432 |
| Storage v1 cap | none |
| Empty block (coinbase only) | 414 bytes |
| Per signed transfer | ~371 bytes |
| Transactions to exceed the v2 cap | ~90,400 |
| Transactions to exceed the transport cap | ~180,900 |
| **Block actually constructed** | **33,739,306 bytes / 90,001 txs** |
| Default-template block (1,000 txs) | ~372 KiB |

## Does the mismatch window exist?

The question Task 2 poses is whether a payload exists that is (1) accepted by
transport, (2) consensus-valid, (3) accepted by one storage backend, and
(4) rejected by another. **Yes — all four, demonstrated with one concrete
block.**

A block of 33,739,306 bytes carrying 90,001 transactions was constructed as
nonce-sequential transfers from a single funded sender, then mined at the
network's real difficulty. Against that block:

| Property | Result |
|---|---|
| Under `MAX_MESSAGE_BYTES`? | Yes — 33.7 MB of 64 MiB, relayable |
| `Chain::validate_next_block` | **`Ok(())` — consensus-valid** |
| `add_block` on storage **v1** | **`Ok(())` — accepted and persisted** |
| `add_block` on storage **v2** | **`Err(Storage(Corrupt))` — refused** |

Test: `same_valid_block_is_stored_by_v1_and_refused_by_v2`.

This is the node-class partition predicted by Phase 77 finding F-1 and Phase 78
finding AR-2, now measured rather than reasoned about. The predicted window was
"~32–64 MiB"; the measured window is 33,554,433 to 67,108,839 bytes, i.e.
~90,400 to ~180,900 transactions. **The measurement agrees with the earlier
findings** — no stop condition was triggered on that count.

### Reachability

Building such a block requires mining it, so it costs proof-of-work. On devnet
and beta (difficulty 2) and testnet (difficulty 3) that cost is negligible. It
requires no privileged position and no protocol violation: the block is
well-formed and passes every consensus rule Veltris has.

An honest miner will not produce one, because `DEFAULT_MAX_BLOCK_TXS` caps the
local template at 1,000 transactions — 0.9% of the v2 record cap. That template
limit is **miner policy, not consensus**, so it constrains only nodes that
choose to use it.

## Findings

### B-1 — Oversized block mutates chain state before persistence fails (High)

**Measured, not inferred.** `Chain::add_block` and `Chain::submit_inner`
validate, then mutate `self.index` and `self.blocks`, and only then call
`persist()`. When storage v2 refuses the append, the error propagates to the
caller with the in-memory chain already one block ahead of disk:

```text
HEIGHT_BEFORE=1  HEIGHT_AFTER=2
TIP_MUTATED=YES — in-memory state advanced despite persistence failure
BALANCE_AFTER=19999910000   (coinbase credited)
```

Consequences, by configuration:

- **Production node (`src/node.rs:1061` sets `set_persist_fatal(true)`).** The
  persist failure is fatal: the node prints a FATAL line and calls
  `process::exit(70)`. State does not durably diverge — a restart recovers to
  the last committed tip — but **any peer can halt every storage-v2 node on the
  network by mining one oversized, consensus-valid block.** That is a
  remote-triggerable denial of service against a whole node class.
- **`fatal_persist` off (tests, the migration verifier).** The error is returned
  to a caller whose chain has already advanced past durable storage, with no
  rollback. Subsequent operation runs on state that disk does not agree with.

This directly matches the Phase 82 stop condition *"an oversized input can
mutate state before persistence succeeds."*

### B-2 — The send path enforces no size limit (Medium)

`send()` (`src/p2p.rs:536`) serializes and writes a message of any size; only
`read_line_capped` enforces `MAX_MESSAGE_BYTES`. Because `MAX_SERVED_BATCH` is
500, a `GetBlocks` response passes 64 MiB once the average block exceeds
~134 KiB (~360 transactions) — well within what a 1,000-transaction template
produces.

**Not reachable via Veltris's own sync.** The sync loop
(`src/p2p.rs:1527`) is header-first: it requests headers in batches of
`SYNC_BATCH = 100` and then fetches full blocks **individually** with
`GetBlock`. No Veltris client ever sends `GetBlocks`. The server nevertheless
answers `GetBlocks` from any peer, so a peer can request a response its own
reader will then reject. Effect is a wasted round trip and a dropped
connection, not state corruption.

This corrects an intermediate hypothesis during this phase that ordinary sync
could deadlock on large blocks. It cannot; the header-first design already
avoids it.

### B-3 — Oversized append is misreported as storage corruption (Low)

`frame_record` (`src/storage_v2.rs:184`) returns
`StorageError::Corrupt("block payload exceeds MAX_RECORD_BYTES")`. Nothing is
corrupt: the stored data is intact and the input was simply too large.
`Corrupt` is the signal that means "your disk is damaged", and it is what
operators are told to escalate on. Surfacing a capability limit through it will
send operators down the wrong runbook.

Test: `oversized_append_is_misreported_as_storage_corruption`.

### B-4 — Storage v1 and v2 have unequal capability with no declared contract (Medium)

v1 has no record cap; v2 has a 32 MiB one. Nothing in the codebase states which
is authoritative, and no component consults storage capability before accepting
a block. This is the root cause of the partition, and it is the thing Task 3
would have had to decide.

## Why this phase stopped

Phase 82's stop conditions include *"an oversized input can mutate state before
persistence succeeds"* and *"a Critical or High defect is found"*. Finding B-1
satisfies both, and it was found while executing Task 2, before any
implementation began. The phase therefore halted at the end of Task 2 as
instructed.

The remaining tasks are not blocked on more investigation — they are blocked on
a decision that changes the shape of the fix. Fixing the cap alignment alone
(Tasks 3–4 as written) would leave B-1 in place: the node would still mutate
state before discovering it cannot persist, just at a different threshold. The
ordering defect and the cap mismatch should be resolved together, and the
ordering fix touches `Chain::add_block` and `Chain::submit_inner` — core paths
that Phase 77's consensus-lockdown suite guards.

Nothing was changed in production code. The only additions are this document,
[Size-Boundary-Map.md](Size-Boundary-Map.md), and the reproduction test.

## Open consensus question — unchanged

Whether Veltris should have a **consensus** block-size or transaction-count
limit remains open (governance item G-02; Phase 77 F-1; Phase 78 AR-2). Nothing
in this phase resolves it, and nothing here should be read as resolving it. The
reserved `BlockSizeLimit` and `TransactionCountLimit` rules in the Phase 81
activation registry remain unscheduled on every network.
