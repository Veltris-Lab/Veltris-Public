'use strict';
/* Phase 84D Task 3 — first-principles ASERT review.
 *
 * External reference: an INTEGER fixed-point computation of 2^(f/65536) at
 * 128 fractional bits, built from nested integer square roots — arbitrary
 * precision used ONLY as the external reference, never in consensus code.
 *
 *   c_k ~= 2^(1/2^k) * 2^128, computed as c_1 = isqrt(2 << 256),
 *   c_{k+1} = isqrt(c_k << 128).  Then 2^(f/65536) = prod c_j over the set
 *   bits of f (bit 15-j+1), each product renormalised by >> 128.
 *   Reference relative error <= ~31 * 2^-128 ~= 1e-37 — far below the
 *   ~1e-4 polynomial error being measured.
 */
const C = require('./independent_consensus.js');

const S = 128n;
const ONE = 1n << S;

function isqrt(n) {
  if (n < 0n) throw new RangeError('isqrt of negative');
  if (n < 2n) return n;
  let x = 1n << BigInt(Math.ceil(n.toString(2).length / 2) + 1);
  for (;;) { const y = (x + n / x) >> 1n; if (y >= x) return x; x = y; }
}

// c[k] ~= 2^(1/2^k) in S-bit fixed point, k = 1..16
const c = [null];
c.push(isqrt(2n << (2n * S)));                       // sqrt(2) * 2^S
for (let k = 2; k <= 16; k++) c.push(isqrt(c[k - 1] << S));

function ref2pow(f) {                                 // ~ 2^(f/65536) * 2^S
  let r = ONE;
  for (let j = 1; j <= 16; j++) {
    if ((f >> BigInt(16 - j)) & 1n) r = (r * c[j]) >> S;
  }
  return r;
}

console.log('='.repeat(72));
console.log('TASK 3 — first-principles ASERT review');
console.log('='.repeat(72));

console.log(`
[3.1] Scheduling equation (derived, not copied):
  ASERT: target(parent) = anchor_target * 2^((t_parent - t_anchor
                           - TARGET_SPACING*(h_parent - h_anchor + 1)) / HALF_LIFE)
  The spec's exponent = ((dt - ideal) * 65536) trunc-div HALF_LIFE is that
  exponent in 2^-16 units; factor/65536 * 2^shifts reconstitutes 2^exponent.

[3.2] Exponent sign (verified numerically below):
  Blocks SLOWER than schedule  => dt > ideal => exponent > 0 => target RISES
  (easier) — correct negative feedback. Blocks FASTER => target FALLS.
[3.3] Half-life direction: +HALF_LIFE seconds of accumulated lag exactly
  doubles the target; -HALF_LIFE exactly halves it (proved exact below).`);

// sign + halving demos on anchor 2^200 with wide-open limit
const L = 1n << 250n;
const A200 = 1n << 200n;
const slow = C.asertNextTarget(A200, 0n, 0n, 300n, 0n, L);   // dt=300 > ideal=150
const fast = C.asertNextTarget(A200, 0n, 0n, 0n, 0n, L);     // dt=0  < ideal=150
console.log(`  demo: dt=300 (slow)  next=2^200*x -> ${slow > A200 ? 'RISES  (easier) OK' : 'WRONG'}`);
console.log(`  demo: dt=0   (fast)  next        -> ${fast < A200 ? 'FALLS (harder) OK' : 'WRONG'}`);
const dbl = C.asertNextTarget(A200, 0n, 0n, 3750n, 0n, L);
const hlf = C.asertNextTarget(A200, 0n, 0n, -3450n, 0n, L);
console.log(`  exact doubling: ${dbl === (1n << 201n)} | exact halving: ${hlf === (1n << 199n)}`);

console.log(`
[3.4] Fixed-point scaling: exponent is Q48.16-style (units of 2^-16);
  frac = exponent mod 65536 in [0,65535]; shifts = floor(exponent/65536).
  Verified identity exponent == shifts*65536 + frac over a sweep:`);
let identOK = true;
for (let e = -300000n; e <= 300000n; e += 7n) {
  const fr = e & 0xFFFFn, sh = (e - fr) >> 16n;
  if (sh * 65536n + fr !== e || fr < 0n || fr > 65535n) identOK = false;
}
console.log(`  decomposition identity holds on [-300000, 300000]: ${identOK}`);

/* ---- 3.5 polynomial constants: independent characterisation ---- */
console.log(`
[3.5] Polynomial constants (NOT taken on faith from Bitcoin Cash):
  poly(f)/65536 ~ p(x) = c1*x + c2*x^2 + c3*x^3 with x = f/65536 and`);
const num = (v, scale) => Number(v) / Number(scale);
const c1 = num(C.POLY_C1, 1n << 48n);
const c2 = num(C.POLY_C2 * 65536n, 1n << 48n);
const c3 = num(C.POLY_C3 * 65536n * 65536n, 1n << 48n);
console.log(`  c1 = ${c1.toFixed(6)}  c2 = ${c2.toFixed(6)}  c3 = ${c3.toFixed(6)}  (sum = ${(c1 + c2 + c3).toFixed(6)})`);
console.log(`  Taylor of 2^x - 1: ln2=0.693147, ln2^2/2=0.240227, ln2^3/6=0.055504`);
console.log(`  -> constants are an endpoint-anchored cubic FIT (p(1) ~= 1 so the`);
console.log(`     factor is continuous across whole-exponent boundaries), not the`);
console.log(`     Taylor series. Validity is established by the exhaustive sweep:`);
// endpoint anchoring: hypothetical f=65536
const p65536 = (C.POLY_C1 * 65536n + C.POLY_C2 * 65536n ** 2n + C.POLY_C3 * 65536n ** 3n + (1n << 47n)) >> 48n;
console.log(`  p(65536) (out-of-domain endpoint) = ${p65536} (65536 would be exact doubling)`);

/* ---- 3.6 exhaustive error sweep over all 65,536 fractional inputs ---- */
console.log(`
[3.6] Exhaustive comparison of factor = 65536 + poly(f) against the
  128-bit integer reference 2^(f/65536)*65536, all f in [0, 65535]:`);
let maxRel = 0n, maxRelF = -1n, maxJump = 0n, monotone = true, prevPoly = -1n;
let signedMaxPos = 0n, signedMaxPosF = 0n, signedMaxNeg = 0n, signedMaxNegF = 0n;
const ATTO = 10n ** 18n;
for (let f = 0n; f <= 65535n; f++) {
  const p = C.poly(f);
  if (p < prevPoly) monotone = false;
  if (prevPoly >= 0n && p - prevPoly > maxJump) maxJump = p - prevPoly;
  prevPoly = p;
  const factor = 65536n + p;
  const exact = ref2pow(f);                       // ~2^(f/65536) * 2^128
  const approx = factor << (S - 16n);             // factor/65536 * 2^128
  const diff = approx - exact;
  const rel = ((diff < 0n ? -diff : diff) * ATTO) / exact;  // |rel err| in 1e-18 units
  if (rel > maxRel) { maxRel = rel; maxRelF = f; }
  if (diff > 0n) { const r = (diff * ATTO) / exact; if (r > signedMaxPos) { signedMaxPos = r; signedMaxPosF = f; } }
  else { const r = ((-diff) * ATTO) / exact; if (r > signedMaxNeg) { signedMaxNeg = r; signedMaxNegF = f; } }
}
const asFloat = (r) => (Number(r) / 1e18).toExponential(3);
console.log(`  maximum |relative error| : ${asFloat(maxRel)} at f = ${maxRelF}`);
console.log(`  max positive (approx>exact): ${asFloat(signedMaxPos)} at f = ${signedMaxPosF}`);
console.log(`  max negative (approx<exact): ${asFloat(signedMaxNeg)} at f = ${signedMaxNegF}`);
console.log(`  poly monotonically non-decreasing over the whole domain: ${monotone}`);
console.log(`  largest single-step jump poly(f+1)-poly(f): ${maxJump} (no discontinuities;`);
console.log(`  a smooth cubic quantised to integers — steps are 1 or 2 units)`);

// doc's seven reporting rows, reproduced against the integer reference
console.log('\n  vector-doc S6 table reproduced against the integer reference:');
for (const f of [0n, 1n, 8192n, 16384n, 32768n, 49152n, 65535n]) {
  const factor = 65536n + C.poly(f);
  const exact = ref2pow(f);
  const diff = (factor << (S - 16n)) - exact;
  const rel = ((diff < 0n ? -diff : diff) * ATTO) / exact;
  console.log(`   f=${String(f).padStart(5)}  factor=${factor}  rel err=${asFloat(rel)}`);
}

/* ---- 3.7 continuity across the frac wrap ---- */
console.log(`
[3.7] Continuity across whole-exponent boundaries:
  factor(65535) = ${65536n + C.poly(65535n)}, 2*factor(0) = ${2n * (65536n + C.poly(0n))}
  ratio shortfall 131071/131072 = 1 - 7.6e-6 -> no material discontinuity
  at the frac wrap. Full-pipeline monotonicity check (anchor 2^200,
  exponent-equivalent sweep over [-196608, 196608], i.e. +/-3 half-lives):`);
function asertFromExponent(anchor, exponent, powLimit) {
  // analysis-only helper: replicates the S10 tail from a given exponent
  const fr = exponent & 0xFFFFn;
  const sh = (exponent - fr) >> 16n;
  const factor = 65536n + C.poly(fr);
  let next = anchor * factor;
  if (next >= C.U256_MOD) return powLimit;
  if (sh < 0n) next >>= -sh; else { next <<= sh; if (next >= C.U256_MOD) return powLimit; }
  next >>= 16n;
  if (next === 0n) next = 1n;
  if (next > powLimit) next = powLimit;
  return next;
}
let fullMono = true, prevT = -1n, discont = 0n;
for (let e = -196608n; e <= 196608n; e++) {
  const t = asertFromExponent(A200, e, 1n << 250n);
  if (prevT >= 0n && t < prevT) { fullMono = false; }
  prevT = t;
}
console.log(`  next-target non-decreasing in exponent: ${fullMono}`);

/* ---- 3.8 overflow bounds ---- */
console.log(`
[3.8] Overflow bounds:
  poly worst-case pre-shift sum @ f=65535:`);
const worst = C.POLY_C1 * 65535n + C.POLY_C2 * 65535n ** 2n + C.POLY_C3 * 65535n ** 3n + (1n << 47n);
console.log(`    ${worst}  vs u64::MAX ${C.U64_MAX}`);
console.log(`    margin ${C.U64_MAX - worst}  (${(Number(C.U64_MAX - worst) / Number(C.U64_MAX) * 100).toFixed(5)}% of u64)`);
console.log(`    i64::MAX = ${C.I64_MAX} -> a SIGNED 64-bit accumulator overflows ~2x. CONFIRMED.`);
const maxFactor = 65536n + C.poly(65535n);
console.log(`  product site anchor_target*factor: max factor = ${maxFactor} (< 2^17).`);
console.log(`    POW_LIMIT 2^232 (SHA-256 candidate):    max product 2^${(((1n << 232n) * maxFactor).toString(2).length - 1)} < 2^256 — substitution UNREACHABLE`);
console.log(`    POW_LIMIT 2^243 (VeltrisHash candidate): max product 2^${(((1n << 243n) * maxFactor).toString(2).length - 1)} > 2^256 — substitution REACHABLE (see report A-2/D-2)`);
console.log(`    reachability threshold: anchor_target > 2^256/factor_max ~= 2^${(C.U256_MOD / maxFactor).toString(2).length - 1}`);
console.log(`  exponent_num i64 bound: |dt - ideal| may be at most 2^63/65536 ~= 1.4e14 s`);
console.log(`    (~4.5 million years) — safe for any physical chain; noted as an`);
console.log(`    external assumption (timestamps/MTP values << 2^63).`);

/* ---- 3.9 min/max target behaviour ---- */
console.log(`
[3.9] Minimum / maximum target behaviour:
  upper: next > POW_LIMIT clamps to POW_LIMIT (vector S5 #3/#7 exercise it).
  lower: next == 0 -> next := 1 per S10 — but 1 < 2^16 is NOT representable
  in canonical compact form and S5 encoding does not terminate on it.
  This is defect D-1 in the ratification report (with proposed wording).`);
try {
  // adversarial-but-chain-reachable shape: minimal 1s/block timestamps for
  // 200,000 blocks => huge negative exponent => next underflows to the clamp.
  const tr = {};
  const nxt = C.asertNextTarget(1n << 232n, 0n, 0n, 200000n, 200000n, 1n << 232n, tr);
  console.log(`  demo dh=200000, dt=200000s: exponent=${tr.exponent} shifts=${tr.shifts} -> next=${nxt}`);
  C.encodeTarget(nxt);
  console.log('  encode(next) terminated (unexpected if next < 2^16)');
} catch (e) {
  console.log(`  encode(next) -> ${e.constructor.name}: ${e.message}`);
}

console.log('\nTASK 3 COMPLETE');
