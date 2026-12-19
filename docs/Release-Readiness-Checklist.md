# Release Readiness Checklist

Gating checklist for each Veltris release stage. An item is **✅ met**, **☐ open**,
or **N/A**. Nothing advances to the next stage with an open gate. Legend of
current status is as of `v0.1.37-beta-rc1` (Phase 64).

---

## A. Private beta (RC gate) — inviting trusted miners

**Build & test**
- ✅ `cargo fmt --check`, `cargo check`, `cargo build --release` clean
- ✅ `cargo test` green (245 lib + integration; see Known-Issues LOW-1 re: rare parallel flake — deterministic single-threaded)
- ✅ Deterministic sims: attack-sim, fuzz-smoke; property tests
- ✅ Determinism audit (same seed → identical VeltrisHash vectors, sims, balances, chain)

**Isolation & fairness**
- ✅ Cross-network rejection proven (`tests/cross_network.rs`): beta data cannot load as devnet/testnet/mainnet
- ✅ No premine (genesis has no tx), no privileged key, no shared keys ([Fair-Launch-Policy.md](Fair-Launch-Policy.md))
- ✅ No beta-balance import path into any public network

**Binaries & packaging**
- ✅ Release audit of all 12 binaries (help/version/exit codes/error handling)
- ✅ `package --beta` bundle builds; `manifest.json` marks `private_beta: true`
- ✅ SHA-256 checksums for every binary; verification documented
- ✅ Secret scan of invitation bundle clean (no keys/wallets/data/logs)

**Data safety**
- ✅ Fresh install validated (wallet/node/mine/pool/transfer/explorer/v2 DB)
- ✅ Upgrade preserves wallets/chain/metadata; indexes rebuild if deleted
- ✅ Storage v2 migration + rollback validated; node resumes from backup
- ✅ Corrupted config/data handled with clear errors + non-zero exit (no crash)
- ✅ Graceful Ctrl+C (ctrlc handler, exit 0); abrupt kill is crash-safe

**Operations & docs**
- ✅ 3 seed configs + [Beta-Seed-Deployment.md](Beta-Seed-Deployment.md)
- ✅ Coordinator monitor ([Private-Beta-Coordinator-Guide.md](Private-Beta-Coordinator-Guide.md))
- ✅ Tester/coordinator/security/telemetry/exercise/triage docs
- ✅ RC release notes ([../BETA-RC1-RELEASE-NOTES.md](../BETA-RC1-RELEASE-NOTES.md))
- ✅ Known-Issues published ([Known-Issues.md](Known-Issues.md))
- ✅ Documentation link check clean

**Before first invite (operator, out of session)**
- ☐ 3 real seed nodes deployed on distinct hosts; placeholders filled; seed list distributed out of band
- ☐ Private GitHub pre-release tagged `v0.1.37-beta-rc1` (repo private) OR out-of-band distribution
- ☐ Real NVIDIA/CUDA GPU mining validated on tester hardware (only CPU fallback validated in-house)
- ☐ 5–20 trusted testers recruited (incl. ≥1 independent pool operator, mixed GPUs), acknowledgments collected
- ✅ Official 72-hour RC soak completed and passed on dedicated hardware ([RC-Soak-Plan.md](RC-Soak-Plan.md); [certification report](release/Storage-v2-72h-Certification-2026-09-22.md))

## B. Public testnet — additional gates

- ☐ 72h beta soak passed with zero critical/high open issues
- ☐ Beta exercise plan completed ([Beta-Exercise-Plan.md](Beta-Exercise-Plan.md)) with report
- ✅ Storage v2 default confirmed; >=100k-block migration/rollback certification passed; full 72h v2 certification soak completed and documented ([certification report](release/Storage-v2-72h-Certification-2026-09-22.md))
- ☐ Linux/Docker artifacts built and validated on target OS
- ☐ Public seed infrastructure + monitoring stood up
- ☐ Public release checksums reproduced by ≥2 independent builders ([Release-Verification.md](Release-Verification.md))
- ☐ Repository made public with reviewed history (no secrets in history)
- ☐ Testnet genesis + params published; announcement prepared

## C. Mainnet — additional gates

- ☐ Public testnet run stable for an agreed period with no critical findings
- ☐ Independent external security review completed
- ☐ VeltrisHash-vs-SHA-256 mainnet PoW decision finalized and frozen
- ☐ Genesis ceremony executed per [Genesis-Ceremony-Template.md](Genesis-Ceremony-Template.md): fresh genesis, no premine, no privileged key
- ☐ Genesis parameters + hash published and reproduced; supply at height 0 confirmed zero
- ☐ Mainnet launch guard removed only under explicit, separately-authorized decision
- ☐ Launch time announced in advance; equal binaries/rules for all
- ☐ Two-person sign-off recorded

> Mainnet remains **disabled in code** until stage C is explicitly authorized.
> This checklist does not itself authorize any launch.

