'use strict';
/* Phase 84D — Independent Veltris consensus subsystem implementation.
 *
 * Implemented ONLY from docs/Veltris-Consensus-Spec-v1.md (the prose) and the
 * published vector document. No Veltris production source, no Rust vector
 * generator, and no prior implementation notes were consulted.
 *
 * Language: JavaScript (Node.js) using BigInt exclusively in every consensus
 * path — no IEEE-754 Number ever touches a consensus value. Fixed widths
 * (u32/i64/u64/U256) are emulated with EXPLICIT range guards that DETECT
 * rather than wrap (spec Conventions). BigInt is "at least at that width";
 * the guards supply the detection.
 *
 * Language-trap alignment (spec S11):
 *   S11.1  BigInt `/` truncates toward zero (like C/Go/Rust) and is correct;
 *          an explicit truncDiv helper is used anyway and cross-asserted.
 *   S11.2  BigInt `>>` on a negative value is an arithmetic (flooring) shift.
 *   S11.3  BigInt `&` on a negative value yields two's-complement low bits.
 *   S11.4  All other divisions/shifts have non-negative operands.
 */

const U64_MAX = (1n << 64n) - 1n;
const I64_MAX = (1n << 63n) - 1n;
const I64_MIN = -(1n << 63n);
const U256_MOD = 1n << 256n;

const TARGET_SPACING = 150n;            // seconds (S10)
const HALF_LIFE = 3600n;                // seconds (S10)
const MAX_DRIFT = 1800n;                // seconds (S2, S4)
const MTP_WINDOW = 11;                  // N (S3)
const MIN_CANONICAL_TARGET = 1n << 16n; // smallest representable target (S13)
const POW_LIMIT_VECTORS = 1n << 232n;   // vector-document parameterisation

class ConsensusError extends Error {
  constructor(code) { super(code); this.code = code; }
}
class WidthOverflow extends Error {}
/* S5 encode does not terminate for T < 2^16 (spec defect D-1 in the
 * ratification report): every s = T >> shift is < 2^16, so the exit
 * condition `s >= 2^16` can never hold. Raised instead of looping. */
class UnencodableTarget extends Error {}

function checkI64(x, site) {
  if (x < I64_MIN || x > I64_MAX) throw new WidthOverflow(`i64 overflow at ${site}: ${x}`);
  return x;
}
function checkU64(x, site) {
  if (x < 0n || x > U64_MAX) throw new WidthOverflow(`u64 overflow at ${site}: ${x}`);
  return x;
}

/* ---------------------------------------------------------------- S11.1 */
function truncDiv(a, b) {
  if (b === 0n) throw new RangeError('division by zero');
  const q = (a < 0n ? -a : a) / (b < 0n ? -b : b);
  const r = (a < 0n) !== (b < 0n) ? -q : q;
  // BigInt `/` itself truncates toward zero; cross-assert the helper.
  if (r !== a / b) throw new Error('truncDiv self-check failed');
  return r;
}

/* ---------------------------------------------------------------- S2 */
function satAddU64(a, b) {
  checkU64(a, 'satAdd lhs'); checkU64(b, 'satAdd rhs');
  const s = a + b;
  return s > U64_MAX ? U64_MAX : s;      // MUST saturate (S2)
}

/* ---------------------------------------------------------------- S3 */
function mtp(ancestorTimestamps) {
  // Chain order, oldest first, parent LAST. At least one ancestor required.
  const a = ancestorTimestamps.map(BigInt);
  if (a.length === 0) throw new RangeError('MTP needs >= 1 ancestor (genesis exempt)');
  const n = Math.min(a.length, MTP_WINDOW);
  const w = a.slice(a.length - n);                       // the LAST min(|A|,N)
  const s = [...w].sort((x, y) => (x < y ? -1 : x > y ? 1 : 0)); // MUST sort
  return s[Math.floor((s.length - 1) / 2)];              // LOWER median
}

/* ---------------------------------------------------------------- S2 rules */
const VALID = 'VALID';
const TIMESTAMP_TOO_OLD = 'TIMESTAMP_TOO_OLD';   // R1, permanent
const TOO_FAR_IN_FUTURE = 'TOO_FAR_IN_FUTURE';   // R2, DEFERRED, not invalid

function classifyTimestamp(ts, mtpValue, now) {
  checkU64(ts, 'ts'); checkU64(mtpValue, 'mtp'); checkU64(now, 'now');
  if (!(ts > mtpValue)) return TIMESTAMP_TOO_OLD;        // R1 strict, first (S17)
  if (ts > satAddU64(now, MAX_DRIFT)) return TOO_FAR_IN_FUTURE; // R2 inclusive
  return VALID;
}

/* ---------------------------------------------------------------- S6 */
function decodeNbits(nbits, powLimit = null) {
  nbits = BigInt(nbits);
  if (nbits < 0n || nbits > 0xFFFFFFFFn) throw new WidthOverflow('nbits is u32');
  const e = nbits >> 24n;
  const m = nbits & 0x00FFFFFFn;
  if (m < (1n << 16n) || m >= (1n << 24n)) throw new ConsensusError('NON_CANONICAL_MANTISSA');
  if (e < 3n) throw new ConsensusError('INVALID_EXPONENT');
  const shift = 8n * (e - 3n);
  if (shift >= 256n) throw new ConsensusError('TARGET_OVERFLOW');
  // BigInt cannot wrap, so compute-then-compare IS the mandated detection
  // "before or during the shift": no significant bit is ever lost.
  const target = m << shift;
  if (target >= U256_MOD) throw new ConsensusError('TARGET_OVERFLOW');
  if (target === 0n) throw new ConsensusError('TARGET_ZERO'); // unreachable, kept per spec (O-1)
  if (powLimit !== null && target > powLimit) throw new ConsensusError('TARGET_ABOVE_LIMIT');
  return target;
}

/* ---------------------------------------------------------------- S5 */
function encodeTarget(t) {
  if (t < 1n || t >= U256_MOD) throw new WidthOverflow('encode input out of range');
  if (t < MIN_CANONICAL_TARGET) {
    throw new UnencodableTarget(`S5 loop cannot terminate for T=${t} < 2^16 (defect D-1)`);
  }
  let e = 3n;
  for (;;) {
    const s = t >> (8n * (e - 3n));
    if (s >= (1n << 16n) && s < (1n << 24n)) return (e << 24n) | s;
    e += 1n;
  }
}

function isCanonicalNbits(nbits, powLimit) {
  try { decodeNbits(nbits, powLimit); return true; }
  catch (err) { if (err instanceof ConsensusError) return false; throw err; }
}

/* ---------------------------------------------------------------- S7 */
function be256(bytes) {
  if (bytes.length !== 32) throw new RangeError('digest must be 32 bytes');
  let v = 0n;
  for (const b of bytes) v = (v << 8n) | BigInt(b);      // H[0] is MSB
  return v;
}
function validPow(bytes, target) { return be256(bytes) <= target; } // inclusive

/* ---------------------------------------------------------------- S8 */
function blockWork(target) {
  if (target < 1n || target >= U256_MOD) throw new WidthOverflow('work target out of range');
  // S8 identity: floor((2^256 - 1 - target)/(target + 1)) + 1 — exact, stays
  // in 256 bits; also yields 1 for target == 2^256 - 1 (total function).
  return (U256_MOD - 1n - target) / (target + 1n) + 1n;
}

function satAccumulateWork(works, widthBits = 128n) {
  const cap = (1n << widthBits) - 1n;                    // saturate, >=128 bits
  let acc = 0n;
  for (const w of works) { acc += w; if (acc > cap) acc = cap; }
  return acc;
}

/* ---------------------------------------------------------------- S10 poly */
const POLY_C1 = 195766423245049n;
const POLY_C2 = 971821376n;
const POLY_C3 = 5127n;
const POLY_BIAS = 1n << 47n;

function poly(f) {
  if (f < 0n || f > 65535n) throw new WidthOverflow('poly input out of [0,65535]');
  // Exact term order of S10; every partial sum asserted to fit u64,
  // verifying the S12 claim that this order stays in range.
  let acc = POLY_C1 * f;                 checkU64(acc, 'poly c1*f');
  acc += POLY_C2 * f * f;                checkU64(acc, 'poly +c2*f^2');
  acc += POLY_C3 * f * f * f;            checkU64(acc, 'poly +c3*f^3');
  acc += POLY_BIAS;                      checkU64(acc, 'poly +2^47');
  return acc >> 48n;
}

/* ---------------------------------------------------------------- S10 ASERT */
function asertNextTarget(anchorTarget, tAnchor, anchorHeight,
                         tParent, parentHeight, powLimit, trace = null) {
  const dt = checkI64(BigInt(tParent) - BigInt(tAnchor), 'delta_t'); // MAY be negative
  const dh = BigInt(parentHeight) - BigInt(anchorHeight);
  if (dh < 0n) throw new RangeError('parent below anchor');
  checkI64(dh, 'delta_h');
  const ideal = checkI64(TARGET_SPACING * (dh + 1n), 'ideal');
  const exponentNum = checkI64((dt - ideal) * 65536n, 'exponent_num');
  const exponent = truncDiv(exponentNum, HALF_LIFE);     // S11.1 trunc
  const frac = exponent & 0xFFFFn;                       // S11.3, in [0,65535]
  const shifts = (exponent - frac) >> 16n;               // S11.2 arithmetic
  const factor = 65536n + poly(frac);                    // u64
  checkU64(factor, 'factor');

  let overflowed = false;
  let next = anchorTarget * factor;
  if (next >= U256_MOD) {                                // S12: product site
    next = powLimit; overflowed = true;                  // terminal substitution (A-2)
  }
  if (!overflowed) {
    if (shifts < 0n) {
      next = next >> (-shifts);          // BigInt: shift >= bit length -> 0
    } else {
      next = next << shifts;
      if (next >= U256_MOD) { next = powLimit; overflowed = true; } // S12: shift site
    }
    if (!overflowed) next = next >> 16n;
  }
  if (next === 0n) next = 1n;
  if (next > powLimit) next = powLimit;

  if (trace) Object.assign(trace, {
    dt, dh, ideal, exponentNum, exponent, frac, shifts, factor,
    overflowSubstituted: overflowed, nextTarget: next,
  });
  return next;
}

function expectedNbits(anchorTarget, tAnchor, anchorHeight,
                       tParent, parentHeight, powLimit) {
  // S9: every non-genesis block's nbits MUST equal this exactly.
  return encodeTarget(asertNextTarget(anchorTarget, tAnchor, anchorHeight,
                                      tParent, parentHeight, powLimit));
}

module.exports = {
  U64_MAX, I64_MAX, I64_MIN, U256_MOD,
  TARGET_SPACING, HALF_LIFE, MAX_DRIFT, MTP_WINDOW,
  MIN_CANONICAL_TARGET, POW_LIMIT_VECTORS,
  ConsensusError, WidthOverflow, UnencodableTarget,
  truncDiv, satAddU64, mtp,
  VALID, TIMESTAMP_TOO_OLD, TOO_FAR_IN_FUTURE, classifyTimestamp,
  decodeNbits, encodeTarget, isCanonicalNbits,
  be256, validPow, blockWork, satAccumulateWork,
  POLY_C1, POLY_C2, POLY_C3, POLY_BIAS, poly,
  asertNextTarget, expectedNbits,
};
