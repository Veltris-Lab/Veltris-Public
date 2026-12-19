# Consensus Implementation Risk Register

> **STATUS UPDATE (Phase 86A):** G-01 is decided — **mainnet PoW is VeltrisHash**
> ([record](G-01-PoW-Decision.md)). **R-5** is no longer "blocked on G-01": the
> §7 digest is now defined as the VeltrisHash digest. **R-2** (E-2 overflow) is
> confirmed to be on the *reachable* path, since the VeltrisHash genesis target
> `2^243` exceeds the ~`2^239` product-overflow threshold — the ASERT
> implementation must exercise it. No likelihood/impact rating changes.

Phase 85 Task 4. Risks to implementing the v1.1 consensus specification in
production. **Review only — no code, no implementation, no decision authority.**

Scope: the difficulty / timestamp / chain-work / PoW-comparison subsystem
defined by [Veltris-Consensus-Spec-v1.1.md](Veltris-Consensus-Spec-v1.1.md).
Mainnet-launch risks outside that subsystem (G-02, G-12, G-16, G-17) are
out of scope here and covered in
[Consensus-Readiness-Review.md](Consensus-Readiness-Review.md).

Likelihood and Impact are **Low / Medium / High**. "Impact" is the consequence
if the risk materialises in production consensus — the worst realistic case is a
**chain split**, which is why several rows are High-impact even at Low
likelihood.

## Register

| # | Risk | Likelihood | Impact | Mitigation | Testing strategy |
|---|---|---|---|---|---|
| R-1 | **ASERT fixed-point `2^x` not bit-exact across implementations** (N-1) | Low | **High** — chain split | Constants frozen and published; 84D re-derived them from first principles and checked all 65,536 fractional inputs against a 128-bit reference (error ≤10⁻³⁷). Pin the exact constants as consensus fixtures; forbid tolerance. | Port §6 poly vectors as frozen fixtures; property test monotonicity + `poly(0)=0` over the full domain; differential test against the 84D Node/BigInt reference. |
| R-2 | **E-2 overflow path mis-implemented** (wide arithmetic vs detect-and-substitute) | Medium | **High** — chain split | v1.1 §12 mandates ≥512-bit exact arithmetic + single final clamp; the reading-divergence vector exists to catch the wrong choice. **Reachable at the VeltrisHash 2²⁴³ genesis candidate** (threshold ~2²³⁹), so tied to G-01. | The E-2 reading-divergence vector (`2^250`, `factor 127349`) must produce `0x03e2ea…`, not `2^255`; terminal-shift vectors (`Δt=±10⁹`). |
| R-3 | **Truncating vs flooring division** in the ASERT exponent (§11.1) | Medium | **High** — chain split | Spec names the trap and the language table; 4 of 7 division vectors differ between conventions. | Port all 7 §7 division vectors; a language-specific unit test asserting `trunc_div(-3,3600)=0`. |
| R-4 | **Shift by ≥ operand width** (UB in C/C++, panic in Rust debug) | Medium | **High** — divergence or crash | v1.1 §12 bounds `shifts` to `[-232,232]` *before* shifting, with terminal substitution outside. | Terminal-shift vectors; fuzz `Δt` across the full `i64`/`u64` range and assert no panic and in-band result. |
| R-5 | **Digest byte-order** read little-endian instead of big-endian (§7) | Low | **High** — chain split | Spec mandates big-endian and names the Bitcoin difference; a dedicated reversal vector exists. Digest is now defined (VeltrisHash, G-01 decided Phase 86A), so step 3 is unblocked. | §3 endianness conformance vector: a digest valid big-endian must be invalid reversed. |
| R-6 | **`u64` poly sum placed in a signed accumulator** (Go `int`, `int64_t`) | Medium | **High** — chain split | Sum is 99.9990% of `u64::MAX`, ~2× `i64::MAX`; spec states the margin numerically and recommends 128-bit. | Assert the exact worst-case sum at `f=65535` against the published digit-for-digit value. |
| R-7 | **Chain-work off-by-one** (`2^256/target` vs `/(target+1)`) | Low | **High** — fork-choice divergence | Spec derives the `+1`; §4 vectors are `2^(256−b)−1`, which fail by one bit pattern if dropped. | Port §4 work vectors incl. boundaries and the monotonicity sweep; cumulative saturation test. |
| R-8 | **Compact-target rounding direction** on encode (§5) | Low | **High** — chain split | Spec mandates truncation toward a harder target; encode/decode round-trip vectors. | §2 round-trip vectors; property test `decode(encode(T)) ≤ T < decode(encode(T)+1ulp)`. |
| R-9 | **Non-canonical `nBits` accepted** (grinding surface) | Low | Medium | §13 mandates the mantissa band, validated explicitly even though equality-with-expected subsumes it. | §1 rejection vectors (mantissa below band, sign-bit-set-is-data). |
| R-10 | **MTP convention wrong** (window direction, sort, even-count median) | Medium | **High** — chain split | Spec fixes all three normatively; three separate vectors isolate each trap. | §8 vectors: 12-element input → 7 (window), unsorted input (sort), `[100,200]→100` (lower median). |
| R-11 | **R2 future-drift treated as invalidity instead of deferral** (§2, §17) | Medium | Medium — honest-peer bans, not a split | Spec makes R2 non-objective and requires a distinct `TOO_FAR_IN_FUTURE` class; **TS-1** peer-scoring fix must ship with it. | §9 deferral vector (`now+drift+1` → deferred, not invalid); integration test that a deferred block is not scored as misbehaviour and is later accepted. |
| R-12 | **Deferred-block holding buffer unbounded** (resource exhaustion) | Medium | Medium — DoS | Spec §2 requires the retained-block memory to be bounded. | Adversarial test flooding far-future blocks; assert bounded memory and eventual eviction. |
| R-13 | **`total_work` non-saturating** in production (N-4) | Low | Medium — theoretical wrap | Spec §8 requires saturating add at ≥128 bits; unreachable by the difficulty bound but must be coded saturating. | Unit test saturating at `2^128−1`; the current plain `sum()` must be changed. |
| R-14 | **Devnet/beta chains not reset** before the new retarget activates (N-6) | Medium | Medium — local corruption, not mainnet | The retarget changes every historical `nbits`; existing devnet/beta data becomes invalid and must be regenerated, not migrated. | Fresh-genesis fixtures; a test that old fixtures fail validation (proving the reset is required and deliberate). |
| R-15 | **Mining-template protocol break** for external miners/pools (N-3) | High (certain) | Low — compatibility event, not consensus | `target_prefix` (a `"000…"` string) becomes meaningless under a numeric target; version the template protocol. | External-miner/pool integration test against the new target field; version-negotiation test. |
| R-16 | **Regression: `timestamps_are_currently_unvalidated` flips** | High (expected) | Low — intended signal | The test pins the *defect* and is documented to fail once timestamps are validated. Rewrite it to assert the new rules; do not delete. | On landing step 1, convert the test to assert R1/R2; keep it as a permanent guard. |
| R-17 | **TS-3: wall-clock timestamp inside txid** causes non-determinism | Medium (already observed) | Low — flaky test today; latent | Observed intermittently as `mempool::sent_aggregates_match_full_scan`. Not in the v1.1 scope, but on the same theme; fix is one line (build the tx once). Entangles with G-04. | Deterministic-clock test harness; assert txid stability across two `Tx::new` calls in the same second. |

## Risk concentration

Eleven of seventeen rows carry **High impact** because a consensus divergence is
a chain split regardless of how small the triggering bug is. That is the nature
of consensus code, not a sign of an unusually risky design — every High-impact
row is Low or Medium likelihood **and** already has both a normative rule and a
published vector aimed at it.

The residual risk is **implementation fidelity**, not specification adequacy:
the specification has been independently ratified (84D: 73/73 + 42/42) and the
mathematics independently derived. The dominant failure mode from here is a
production implementation that deviates from a spec that is itself sound — which
is precisely what the vector suite and differential testing against the 84D
reference are designed to catch.

## Cross-cutting testing strategy

1. **Every published vector becomes a frozen production fixture** before the
   corresponding module is considered complete. A vector change after freeze is
   itself a consensus change and must be treated as one.
2. **Differential testing** against the 84D independent Node/BigInt reference
   for ASERT, compact target and chain work — two implementations, written from
   the prose and from the code, must agree on random inputs.
3. **Property tests** for the invariants vectors cannot enumerate: poly
   monotonicity over the full domain, encode/decode round-trip, work
   monotonicity in target, MTP non-decreasing along a chain.
4. **Adversarial/fuzz** on the untrusted inputs: `Δt` across the full range
   (R-4), far-future timestamp floods (R-12), non-canonical `nBits` (R-9).
5. **Integration** on the real stack: multi-node retarget, reorg with new work
   values, deferred-block handling with the TS-1 peer-scoring fix.
