# Independent Consensus Ratification — Phase 84D

**Subject:** [Veltris-Consensus-Spec-v1.md](Veltris-Consensus-Spec-v1.md) +
[Veltris-Consensus-Vectors-v1.md](Veltris-Consensus-Vectors-v1.md)
(timestamps, compact target, chain work, ASERT).

**Result: B — CONDITIONALLY RATIFIED.** Every published vector reproduces
exactly from an independent implementation written only from the prose; three
wording corrections are required (none changes any published vector value).
**Production implementation may begin**, provided errata E-1..E-3 are folded
into the spec first.

---

## 1. Independence protocol

- Inputs used: the two documents above, plus public mathematics for the ASERT
  derivation. Nothing else.
- **Not opened:** `src/`, `cuda/`, `tests/consensus_spec_vectors.rs`, or any
  prior implementation notes. No production file was read or modified.
- Language: the task's preferred interpreters (Python, Go, C++) are not
  installed in this environment. The executed verifier is **JavaScript
  (Node.js) using BigInt exclusively** — exact arbitrary-precision integers,
  native trunc-toward-zero division, two's-complement `&`, arithmetic `>>` —
  with explicit width guards that detect rather than wrap. A byte-equivalent
  Python source (`independent_consensus.py`, using explicit unsigned-integer
  and truncation helpers per the task's preference) is provided but was **not
  executed** here (no interpreter); all evidence below comes from the Node
  verifier. No floating point appears in any consensus path, nor in the ASERT
  error reference (integer fixed point at 128 bits).

Verifier files (all outside production paths, in `ratification/`, untracked):

| File | Role |
|---|---|
| `independent_consensus.js` | the independent implementation (executed) |
| `independent_consensus.py` | same design in Python (provided, not executed) |
| `run_vectors.js` → `results-vectors.txt` | every published vector |
| `asert_analysis.js` → `results-asert-analysis.txt` | Task 3 analysis |
| `edge_cases.js` → `results-edge-cases.txt` | Task 4 adversarial edges |
| `ASERT-Derivation-and-Error-Analysis.md` | Task 3 report |

## 2. Vector conformance (Task 2)

**73 / 73 checks pass; 0 fail; zero implementation changes were needed after
first run.** Full per-vector input/expected/got plus intermediates (decoded
target, exponent, integer shift, fractional exponent, polynomial result, final
target, compact encoding, calculated work for every ASERT row) are in
`ratification/results-vectors.txt`.

| Vector section | Checks | Result |
|---|---|---|
| §1 compact decode (incl. sign-bit vector 8, canonicality 3/7) | 9 | all pass |
| §2 encode round trip | 6 | all pass |
| §3 comparison + endianness/reversal vector | 7 | all pass |
| §4 chain work + boundaries + monotonicity b∈[1,254] | 8 | all pass |
| §5 ASERT (8 rows, incl. both POW_LIMIT clamps) + 2 exact-halving | 10 | all pass, halving exact with no residue |
| §6 poly factors (7) + monotonic/zero/u64/margin properties | 12 | all pass; margin matches digit-for-digit |
| §7 truncating division (all 7, incl. the 4 that differ from floor) | 7 | all pass |
| §8 MTP (lower-median, sort, window-direction traps) | 6 | all pass |
| §9 timestamps (strict R1, inclusive R2, deferral, u64 max) + saturation | 8 | all pass |

Adversarial edge cases (Task 4): **42 / 42 pass** — exponent 0, ±1 half-life
exact, sub-denominator negative numerator, ±extreme exponents, min/max/zero/
above-limit targets, noncanonical encodings, mantissa and exponent boundaries
(including shift=256 and the exact-2²⁵⁶ boundary), encode rounding
(largest-representable-≤-T proven), digest ==/+1/all-zero/all-ones, explicit
byte-order reversal (two patterns), and cumulative-work saturation at 2¹²⁸−1.

## 3. ASERT first-principles review (Task 3)

Full report: `ratification/ASERT-Derivation-and-Error-Analysis.md`. Summary:
scheduling equation independently derived and matches; exponent sign gives
correct negative feedback; ±half-life is **exactly** ×2 / ×½; the polynomial
constants are an endpoint-anchored cubic fit (c₁+c₂+c₃ = 1.000004), validated
by exhaustive comparison of all 65,536 fractional inputs against a 128-bit
integer fixed-point reference (error ≤ 10⁻³⁷, no floating point):

- **maximum relative error 1.173×10⁻⁴ at f = 7057** (doc's 1.05×10⁻⁴ is the
  max over its seven tabulated rows only — see E-3);
- monotonically non-decreasing at every input; largest step 2 units — no
  discontinuities; factor continuous across the frac wrap (131071 vs 131072);
- u64 worst-case sum matches the doc digit-for-digit; margin 0.00098% of u64;
  signed-64 accumulator overflows ~2× — confirmed;
- overflow margins: product substitution unreachable at POW_LIMIT 2²³²,
  **reachable at the VeltrisHash candidate 2²⁴³** (threshold ≈ 2²³⁹) — see A-2.

## 4. Language semantics audit (Task 5)

| Trap | Covered by prose? |
|---|---|
| Python `//` floors (4 of 7 division vectors differ) | **Yes** — §11.1 names it and mandates a truncating helper. |
| C/C++ `/` on negatives | Truncates toward zero — correct as written; §11.1 says so. |
| C++ `>>` on negative signed (impl-defined pre-C++20) | **Yes** — §11.2 mandates a floor helper or C++20. |
| C/C++ shift counts ≥ width (UB) and negative shift counts | **Gap** — §10 branches on the sign of `shifts` (avoiding negative counts) but `-shifts` and `shifts` can exceed 255; primitive-type shifts are UB there. See E-2. |
| Go signed `>>` / `/` | Arithmetic / truncating — correct; §11 says so. Go `math/big` note: `Div` is Euclidean, `Quo` truncates — the exponent fits i64 so native `/` suffices, worth a footnote. |
| `exponent & 0xFFFF` on negatives | Two's-complement low bits in Rust/C/C++/Go/Python (and JS BigInt) — §11.3 correct. |
| Signed/unsigned conversion | Spec formulas never convert a negative to unsigned; `frac` is non-negative by construction. |
| Implicit literal typing | All constants < 2⁴⁸ fit i64/u64; C wants `ULL` suffixes in `poly` (E-2 note); JS `Number` would corrupt >2⁵³ — BigInt used throughout. |
| Overflow/saturation | §12 table + §2/§8 saturation rules are explicit and complete apart from A-2 wording. |
| Byte order | §7 explicit big-endian with the limb-order warning; endianness vector catches reversal. Confirmed by explicit reversal tests. |

**Conclusion:** with E-1/E-2 applied, the prose prevents every audited language
from reaching a different consensus decision.

## 5. Findings and classification (Task 6)

| ID | Class | Finding |
|---|---|---|
| **D-1** | **Specification ambiguity (missing rule)** | §5 encoding **does not terminate** for any target < 2¹⁶ (no `s` can satisfy `s ≥ 2^16`), and §10's clamp `if next == 0: next := 1` can emit exactly such a target (demonstrated: 200k blocks at 1 s spacing ⇒ next = 1). §9 then requires `encode(next)` — undefined. Practically unreachable (ancestors would need astronomically infeasible PoW), but normatively broken. |
| **A-2** | **Specification ambiguity** | §12's "on overflow, set `next := POW_LIMIT`" does not say (a) that the remaining §10 steps are **skipped** — continuing would apply `>> 16` to POW_LIMIT and produce a nonsensical harder target on a reachable path (any ~7-hour stall trips the `next << shifts` site); nor (b) that the substitution is **normative even for implementations whose wider arithmetic could compute the exact product** — divergent at the product site when POW_LIMIT > ~2²³⁹, which the VeltrisHash genesis candidate (2²⁴³) exceeds. §16's "will loosen only until it reaches POW_LIMIT" makes the terminal reading the only coherent one — this is why it is classified as wording to correct rather than a stop-condition ambiguity — but the sentence must say it. |
| **E-3 src** | Non-consensus documentation issue | Vector doc §6: "worst observed relative error 1.05×10⁻⁴" is the max over the seven tabulated rows; the full-domain max is 1.173×10⁻⁴ at f = 7057. Tabulated values themselves are exact. |
| **O-1** | Non-consensus observation | §6's `TARGET_ZERO` check is unreachable: the mantissa band guarantees target ≥ 2¹⁶. Harmless defensive redundancy; a one-line note would prevent implementers hunting for a reaching input. |
| **O-2** | Missing protocol scope (assumption) | §10's i64 arithmetic assumes MTP values ≪ 2⁶³ (true for any R2-bounded chain for ~4.5 M years). Worth one sentence. |
| **H-1** | Independent implementation defect (harness) | One edge-case *expectation* of mine was wrong (assumed a sub-denominator numerator was reachable through ASERT; the ×65536 scaling makes it helper-only). Corrected in the harness; the implementation was right and follows the spec. No spec or vector issue. |
| — | Vector defect | **None found.** All 73 checks reproduce exactly. |

No silent reinterpretation was made anywhere; D-1/A-2 paths are implemented to
the letter (with explicit guards) and flagged here instead.

### Proposed errata (exact replacement wording)

**E-1 (for D-1)** — §10, replace `if next == 0: next := 1` with:

> ```
> if next < 2^16:   next := 2^16      // smallest canonically representable target
> ```
> and append to §5: "Encoding is defined for `2^16 <= T <= POW_LIMIT`. §10
> guarantees its input is in this range: no smaller value is representable in
> the canonical mantissa band, and the §5 loop does not terminate below it."

**E-2 (for A-2 + shift-count trap)** — §12, replace the two §10 rows' rule text
with:

> "**MUST** detect; on overflow the §10 computation **terminates immediately**
> with `next := POW_LIMIT` as its final result — the remaining shift and
> `>> 16` steps are skipped and the final clamps are no-ops. This substitution
> is normative: an implementation whose arithmetic can represent the wider
> value exactly **MUST NOT** use it and **MUST** substitute `POW_LIMIT`."
>
> Add a note: "Shift counts in §10 may exceed 255 in both directions
> (`next >> (-shifts)` **MUST** yield 0 when the count ≥ the operand width;
> `next << shifts` **MUST** be treated as overflow when significant bits would
> be lost, including counts ≥ 256). In C and C++, a primitive shift by ≥ the
> type width is undefined behaviour; 256-bit types **MUST** define these
> cases. In §10's `poly`, C/C++ integer literals **SHOULD** carry `ULL`."

**E-3** — vector doc §6, replace "Worst observed relative error: 1.05×10⁻⁴"
with:

> "Worst relative error among the rows above: 1.05×10⁻⁴ (f = 8192). Worst over
> the entire domain f ∈ [0, 65535]: **1.173×10⁻⁴ at f = 7057**."

**Recommended (non-blocking) new vectors:** (i) a stall vector exercising the
`next << shifts` overflow → POW_LIMIT path (reachable at any anchor, currently
uncovered); (ii) if G-01 selects the 2²⁴³ genesis, a product-overflow vector at
that anchor; (iii) after E-1, an underflow vector pinning `next := 2^16`.

## 6. Stop-condition review (Task 7 gate)

Every stop condition was checked and none triggered: all vectors reproduce; the
spec never required consulting production source; the ASERT approximation is
monotonic; no arithmetic can overflow before a stated clamp *when implemented
as specified* (the razor-thin u64 margin holds); byte order is unambiguous and
tested by reversal; compact encoding is canonical and injective (encode∘decode
and largest-≤-T proven). The A-2 wording issue does **not** meet "two
reasonable interpretations produce different targets" because §16 rules out the
non-terminal reading — but it is exactly the kind of sentence a hostile future
implementer could exploit, hence conditional rather than full ratification.

## 7. Verification of the existing suite

Run after all independent work, with **zero production files changed**
(`git status`: only untracked `ratification/` files and this document):

- `cargo fmt --all --check` — clean
- `cargo check --all-targets` — passes (pre-existing warnings only)
- `cargo test` — 505 passed, 0 failed (264 lib + integration; 4 ignored)
- `cargo build --release` — succeeds

## 8. Decision

**B — Conditionally ratified.** The prose specification is sufficiently
precise for a from-scratch implementation in another language to reproduce
every published consensus vector with no reinterpretation and no adjustment.
The mathematics is sound (correct feedback sign, exact half-life semantics,
bounded monotone approximation, verified overflow margins). Wording corrections
E-1, E-2 and E-3 must be applied; none changes any published vector value.

**Production implementation MAY begin** once E-1/E-2 are incorporated into
Veltris-Consensus-Spec-v1.md (E-3 is documentation-only). Mathematical
limitations and external assumptions: polynomial approximation error ≤
1.173×10⁻⁴ per block (self-correcting under ASERT's absolute schedule);
timestamps/MTP assumed ≪ 2⁶³ (O-2); the E-1 lower clamp is unreachable under
physical PoW; genesis parameters remain blocked on G-01 as the spec states.
