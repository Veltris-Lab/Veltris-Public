# Veltris Frozen Testnet — Launch Runbook (Phase 100, prepared — not executed)

A controlled, **invite-only** launch procedure for the header-only frozen testnet.
**Do not execute during Phase 100.** No public listener is exposed. This network
has no coins/transactions/wallets and is not for financial use.

---

## 0. Preconditions

- Release freeze at the Phase 100 commit; working tree clean; nothing pushed
  until a maintainer decides to.
- Genesis identity fixed and verified: `0006e0b3f2785a88fe88e5275573628821dbcbbfe434b961a0706fba11d67fcd`
  (magic `0x564C5454`, header len 92, protocol `veltris-frozen-headers/1` v1,
  store format 1).
- Candidate binary built with the pinned toolchain (rustc/cargo 1.97.0) and
  `SHA256SUMS.txt` generated.

## 1. Release freeze & artifacts

1. Tag the frozen-testnet RC internally (no push).
2. Build `veltris-frozen-node` (and optionally `frozen-soak`) `--release`.
3. Generate `sha256sum target/release/veltris-frozen-node* > SHA256SUMS.txt`.
4. Distribute the binary + `SHA256SUMS.txt` + Operator Guide to invited operators
   over a trusted channel. Operators verify with `sha256sum -c`.

## 2. Topology & deploy order

Recommended initial pilot: **1 seed/listener + 2–3 follower operators**, all on a
private network or over operator-controlled addresses (no open public endpoint).

1. **Seed/listener (operator A):** `init`, then `serve --listen <private-addr:port>
   --serve-secs <long>`. Record the `LISTENING`/`TIP` lines. Optionally `mine
   --blocks <small N>` first, or run a bounded `serve --mine N`.
2. **Followers (B, C, …):** `init`, then `connect --peer <A-addr>`. Confirm each
   `SYNC outcome=Synced` and matching tip.
3. Distribute A's peer address to followers out-of-band.

## 3. Launch coordination

- Agree a launch window; bring the seed up first, then followers within the window.
- Each operator runs `status` + `verify-store` after connecting (safe on a live
  node) and reports genesis/height/tip/work to the coordinator.

## 4. Health checks

| Check | Expected |
|---|---|
| genesis hash (every node) | `0006e0b3…` |
| initial height | 0 (before any mining) |
| network | `frozen-testnet` |
| `verify-store` | `OK: reloaded + revalidated N block(s)` |
| follower `connect` | `outcome=Synced`, tip == seed tip |
| exit codes | 0 on success; 2/3/4/5 classify failures |

## 5. Rollback criteria

Roll back (stop nodes, hold launch) if any of:

- Nodes disagree on genesis or tip after a completed sync.
- `verify-store` fails on a node that was healthy (possible store corruption).
- Repeated transport failures (exit 3) or peer rejections (exit 4) that are not
  explained by a known incompatible build.
- Any panic, deadlock, or unbounded resource growth observed.

## 6. Shutdown criteria & procedure

- Planned end of pilot, or any rollback trigger.
- Procedure: Ctrl-C each node (clean shutdown; no partial writes). Preserve logs.
  Back up each `chain.vfcs` if the run is to be analyzed.

## 7. Incident logging

- Capture per node: binary version, `status` output, `verify-store` result, the
  serve `LISTENING`/`TIP` lines, `--peer` addresses used, and redirected
  stdout/stderr logs. No secrets exist to redact.

## 8. Version-upgrade policy

- Any change to protocol version, protocol id, network magic, header length, store
  format, or genesis is a **hard-incompatible** change: it requires a new genesis
  ceremony and/or a protocol-migration phase, not an in-place upgrade. Incompatible
  peers are rejected at the handshake; an incompatible store fails closed (exit 5).
- Compatible binary bugfixes: distribute the new binary + checksums; operators
  stop, replace the binary, `verify-store`, and restart. Never migrate a store
  silently.

## 9. Reset / restart-from-genesis

Stop the node, delete `<data-dir>/frozen-testnet/`, `init` again (or use a fresh
`--data-dir`). The store is never silently rewritten or migrated.

## 10. Recommendation

Run a **limited invite-only pilot** on loopback/private networks first. Do **not**
open a public, unauthenticated endpoint until the transport gains peer
authentication/TLS and an explicit exposure review (post-pilot work).
