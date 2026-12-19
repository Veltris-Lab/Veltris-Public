# Known Issues — `v0.1.37-beta-rc1`

Every known issue as of the private-beta release candidate, categorized by
severity ([Beta-Triage-Policy.md](Beta-Triage-Policy.md)). Each lists impact,
workaround, and planned fix. **No critical or high issues are open.**

## Critical

_None._

## High

_None._

## Medium

### MED-2 — Node RPC handle/socket churn under sustained external polling
- **Impact:** under heavy external-miner RPC polling, a node's socket handles
  churn (CLOSE_WAIT), which looks like growth. Phase 58.5 classified this as
  **bounded churn, not a memory leak** (storage-independent; most nodes flat).
  Mitigated by the GPU poll throttle and the RPC worker pool.
- **Workaround:** none needed for beta scale; keep miner poll intervals default.
- **Planned fix:** the 72h certification soak completed with zero handle leaks; continue
  monitoring at larger fleet sizes and consider RPC keep-alive tuning if churn becomes material.

## Low

### LOW-1 — Rare flaky test under heavy parallel `cargo test`
- **Impact:** the full test suite very occasionally reports 1 failed test under
  parallel execution (~1 in 20+ runs). **Single-threaded it is a deterministic
  245/245.** No product code is affected; all temp-dir helpers are unique
  (process id + atomic counter). Believed to be a parallel test-thread resource
  timing artifact.
- **Workaround:** `cargo test -- --test-threads=1`, or re-run.
- **Planned fix:** instrument to capture the failing test under parallelism and
  isolate the shared resource; low priority (testing-only).

### LOW-2 — CLI `--help`/`-h` not handled as a help flag
- **Impact:** most binaries treat `--help` as an unrecognized/valueless flag and
  print usage with an error prefix and exit code 1, rather than clean help/exit 0.
- **Workaround:** run a binary with no or invalid arguments to see its usage; see
  the docs for full options.
- **Planned fix:** add `--help`/`-h` → print usage, exit 0 (deferred: touches all
  arg parsers; out of scope during the freeze).

### LOW-3 — No `--version` flag on individual binaries
- **Impact:** individual binaries do not print a version with `--version`.
- **Workaround:** version + commit are in `node status`, the package
  `manifest.json`, and are embedded at build time.
- **Planned fix:** add `--version` to each binary (deferred; freeze).

### LOW-4 — Immediate same-port restart can fail to bind on Windows
- **Impact:** restarting a node on the **same** RPC/P2P port within ~1s of
  killing the previous process can fail to bind until Windows releases the port.
  The pre-flight port check reports this clearly; **there is no data risk**.
- **Workaround:** pause briefly before restarting, or use a different port.
- **Planned fix:** consider `SO_REUSEADDR` on listeners (diagnostics/operational;
  candidate for a later hardening pass).

## Informational

- **INFO-1 — GPU mining validated only against the CPU fallback in-house.** No
  CUDA hardware is available in the build environment; the GPU backend is proven
  bit-for-bit against the CPU reference, but **real NVIDIA/CUDA hardware
  validation is a beta exercise** (Beta-Exercise-Plan B2). AMD/non-CUDA GPUs run
  the CPU fallback.
- **INFO-2 — Linux/Docker artifacts are provided but not validated** on those
  OSes; the release is Windows-x86_64. Validate on the target OS before relying
  on `deploy/` Linux assets.
- **INFO-3 — Miner/gpu-miner wait (retry) on an unreachable node RPC** rather
  than exiting, by design (they wait for their node to come up). This is not a
  hang — they log the connection error each attempt.
- **INFO-4 — Orphan/reorg rate and active-miner counts are best-effort
  estimates** in the coordinator monitor (not directly exposed by node RPC).
- **INFO-5 — Mainnet is intentionally disabled**; the node refuses to launch it.

## Resolved (post-RC1 hardening)

- **MED-1 - Storage v2 certification soak incomplete -> RESOLVED.** The required 72-hour Storage v2 certification soak passed in Round 2 after 72.05 hours. The run ended converged with zero crashes, zero recovery failures, and zero violations. Storage v2 is the default, the >=100k-block migration/rollback certification has passed, and G-12 / M-18 are complete. See the [certification report](release/Storage-v2-72h-Certification-2026-09-22.md).

- **SEC-M1 — Unbounded inbound P2P connections → FIXED.** The security audit
  flagged the P2P accept loop as spawning one thread per inbound connection with
  no cap (connection-exhaustion DoS). The listener now enforces a **total** and a
  **per-IP** inbound connection cap (defaults **128** total / **8** per IP;
  configurable via `max_inbound_connections` / `max_inbound_connections_per_ip`
  or `--max-inbound` / `--max-inbound-per-ip`, validated at startup). Connections
  over a cap are closed immediately without spawning a worker; slots are released
  by RAII on every exit path (including panic). Aggregates are exposed on
  `/health` and `/metrics` (`veltris_p2p_*`). Covered by 11 library regression
  tests and an `attack-sim --scenario connections` battery (flood, slow-loris,
  churn, single-IP saturation). See [../SECURITY-AUDIT.md](../SECURITY-AUDIT.md)
  → M-1. A front-of-node firewall / connection rate-limiter is still recommended
  for any public, internet-exposed deployment.


