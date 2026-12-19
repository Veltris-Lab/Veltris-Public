# Veltris Frozen Testnet — Release Candidate & Readiness Gate (Phase 100)

Readiness assessment for a **controlled, invite-only** external frozen-testnet
pilot. This network is **header-only**: no block bodies, transactions, wallets,
balances, or rewards (see the Operator Guide). Mainnet is not set and is
unavailable.

---

## 1. Executive readiness summary

The frozen testnet — consensus, storage, protocol, runtime, and TCP transport
validated through Phase 99d3 — is functionally complete for a header-only network
and behaves correctly under real multi-process operation, restart, reconnect, and
fault injection. Phase 100 audited the operator experience end-to-end from a clean
data-directory perspective, added distinguishable process exit codes, fixed one
operator-experience defect (inspection commands could not run against a live node),
added a bounded-connection security regression suite, and produced operator
documentation, a rehearsal script, and a launch runbook.

**Recommendation: GO for an invite-only pilot** (loopback / private-network only),
subject to the launch runbook. **NO-GO for a fully public, unrestricted endpoint**
until the deferred items in [§7](#7-known-limitations) are addressed.

## 2. Release contents

Included (frozen-testnet only):

- `veltris-frozen-node` — node binary (init / status / verify-store / serve /
  connect / mine), built from the frozen runtime, store, and TCP transport.
- frozen-testnet genesis constants (Phase 98, unchanged).
- `frozen-soak` — optional operator soak/diagnostic tool.
- Documentation: Operator Guide, this document, Launch Runbook, Socket-Transport
  and Runtime protocol docs, Soak report, and the Phase 98 genesis identity docs.
- `deploy/frozen-testnet/rehearsal.sh` — three-operator rehearsal script.

Explicitly **excluded**: legacy node executables, mainnet configuration, wallet or
transaction functionality, explorer claims, and any public bootstrap addresses
(none are operational yet).

## 3. Version & compatibility identifiers

| Identifier | Value |
|---|---|
| binary version | 0.1.37 |
| frozen protocol version | 1 |
| frozen protocol id | `veltris-frozen-headers/1` |
| store format version | 1 (`VFCS`) |
| canonical header length | 92 bytes |
| testnet network magic | `0x564C5454` ("VLTT") |
| genesis hash | `0006e0b3f2785a88fe88e5275573628821dbcbbfe434b961a0706fba11d67fcd` |
| genesis nBits / timestamp / nonce | `0x1F080000` / `1784822388` / `1614` |
| VeltrisHash params | 16 MiB scratchpad, 2^19 iterations |

**Immediate peer rejection** occurs on any mismatch of: protocol version,
protocol id, network magic, genesis hash, or header length (the frozen identity
handshake — all five fields must match). There is **no backward compatibility with
the legacy Veltris node**; it speaks a different protocol id and a different
consensus. The frozen protocol identity fields must not be renamed or changed
without a separate protocol-migration phase.

**Toolchain:** rustc 1.97.0, cargo 1.97.0 (Windows 11 26200, x86-64).

## 4. CLI / operator audit

- Help output lists all six workflows and states frozen-testnet-only + no
  wallet/RPC. ✔
- Network selection is explicit; `mainnet`, `frozen-mainnet`, `testnet`,
  `devnet`, `beta`, and unknown names are all rejected (exit 2). No command
  silently selects legacy or mainnet behavior. ✔
- Mining requires a bounded `--blocks`; `serve` has a `--serve-secs` cap
  (default 120). No indefinite mining or indefinite public listening default. ✔
- Data-directory rules and the single-writer lock are documented; the store lives
  in a `frozen-testnet/` subdirectory that cannot collide with legacy data. ✔
- Exit codes distinguish success (0), usage (2), network (3), incompatible peer
  (4), and store/genesis (5). Verified on the built binary and locked by tests. ✔
- **Fix (this phase):** `status` and `verify-store` are now read-only and
  lock-free, so an operator can inspect a node **while it is serving** (previously
  they failed with a lock error). ✔

## 5. Packaging (reproducible; artifacts not committed)

Build with the pinned toolchain, from a clean checkout:

```bash
export CARGO_HTTP_CHECK_REVOKE=false   # Windows/Norton environments only
cargo build --release --bin veltris-frozen-node
cargo build --release --bin frozen-soak            # optional diagnostic
```

Package the release binary plus the docs, and generate checksums:

```bash
sha256sum target/release/veltris-frozen-node* > SHA256SUMS.txt
```

Build output is **not** committed to the repository (repository policy). The
checksum is produced at package time and distributed alongside the binary;
operators verify with `sha256sum -c SHA256SUMS.txt`. (Example from the Phase 100
reference build on this host: `955eb11a…` for `veltris-frozen-node.exe`; your
build's hash depends on toolchain/target and should be regenerated.)

## 6. Rehearsal & security results

### Clean-machine three-operator rehearsal (real separate processes)

- **Genesis-only** (`deploy/frozen-testnet/rehearsal.sh`, loopback): three
  operators with separate data dirs / locks / ports / stores — init → serve →
  B & C connect+sync → status + verify-store on **each** (including the live
  serving node) → restart A from store → B reconnect. All converged to genesis
  `0006e0b3…`, height 0; **`REHEARSAL OK`**.
- **Mined** (`tests/frozen_net_multiprocess.rs::scenarios_2_3_4…`, real
  processes): A mined one real 16 MiB header (height 1), B and C caught up over
  TCP to the identical tip/work, all nodes restarted from store, and B
  reconnected — identical genesis, tip, height, and work. **Pass.**

### Security / abuse review (externally reachable transport)

| Control | Status |
|---|---|
| max concurrent connections | bounded (`NetLimits.max_connections`, default 64); excess connections closed deterministically — regression test added |
| handler threads | one per connection, joined/drained on close; soak shows flat thread count |
| handshake / idle timeout | `io_timeout` governs every read/write (default 30 s) |
| max frame size | `MAX_MESSAGE_SIZE` (4 MiB); oversized length rejected **before** allocation |
| max requests per session | `max_frames_per_conn` (default 100 000) |
| malformed / oversized / duplicate frames | typed failure; server survives (tests + soak) |
| slow-read / slow-write peers | bounded by `io_timeout` |
| connection churn | survives; connections drain — regression test added |
| file-path input | operator-supplied `--data-dir` only; store confined to a `frozen-testnet/` subdir; corrupt store fails closed (exit 5) |
| bind-address safety | operator supplies `--listen`; guide instructs loopback/private only |

No connection-cap defect: a bounded cap already exists and is now covered by a
regression test. No async rewrite was warranted.

### Defects found & fixed (this phase)

1. **Operator-experience defect (fixed):** `status`/`verify-store` acquired the
   exclusive single-writer lock, so they failed against a live serving node. Fix:
   `FrozenRuntime::open_readonly` (lock-free, read-only, never creates or
   migrates); the two inspection commands use it. Regression tests added
   (`read_only_open_works_while_a_writer_holds_the_lock`,
   `read_only_open_requires_an_initialized_store`).
2. **Exit-code granularity (added):** distinguishable codes (2/3/4/5) for
   scripting; regression tests added.
3. **Bounded-connection coverage (added):** cap + churn regression tests.

No consensus, storage-format, protocol-identity, or mainnet-placeholder change.

## 7. Known limitations

Header-only; no block bodies, transactions, wallets, balances, coinbase, or
rewards; no reorg (forks deferred, append-only local chain); not mainnet; not
legacy-compatible. Transport-specific: a serving node serves a **fixed snapshot**
per session (no concurrent mine-while-serve); **no TLS or peer authentication**
beyond the frozen identity handshake — suitable for a **controlled** pilot on
loopback/private networks, **not** an open public endpoint. No peer discovery
(peers are explicit).

## 8. Launch runbook summary

A controlled, invite-only pilot is recommended before any public endpoint. The
runbook (`Frozen-Testnet-Launch-Runbook.md`) covers release freeze, checksum
distribution, seed/listener deploy order, peer-address distribution, health
checks (expected genesis `0006e0b3…`, initial height 0), rollback/shutdown
criteria, incident logging, and version-upgrade policy.

## 9. Rollback summary

Stop the process (clean shutdown, no partial writes); preserve logs by
redirection; back up `chain.vfcs`; discard a non-canonical chain by deleting the
`frozen-testnet/` data subdir and re-`init`; replace an incompatible build and
`verify-store` (fails closed on an incompatible store — start fresh, never migrate
silently). Full detail in the Operator Guide and Launch Runbook.

## 10. Battery totals

See the Phase 100 report. `cargo fmt --all --check`, `cargo check --all-targets`,
`cargo test` (debug + release), `cargo build --release`, and `git diff --check`
all clean; frozen-stack unit + multi-process + soak tests green; the three-operator
and mined rehearsals passed.

## 11. Recommendation

**GO — invite-only pilot** on loopback/private networks, following the launch
runbook. Re-gate to **NO-GO** for a public, unrestricted endpoint until the
transport gains, at minimum, peer authentication/TLS and an explicit operator
review of exposure — tracked as post-pilot work, out of scope for this phase.
