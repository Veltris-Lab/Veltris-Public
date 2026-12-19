'use strict';
/* Phase 84D — run EVERY published vector from docs/Veltris-Consensus-Vectors-v1.md
 * against the independent implementation. Stops on first mismatch (exit 1). */
const C = require('./independent_consensus.js');

let PASS = 0, FAIL = 0;
const h256 = (x) => x.toString(16).padStart(64, '0');
const eq = (a, b) => JSON.stringify(a, (k, v) => typeof v === 'bigint' ? v.toString() : v)
                 === JSON.stringify(b, (k, v) => typeof v === 'bigint' ? v.toString() : v);

function report(section, num, inputs, expected, got, extra = '') {
  const ok = eq(expected, got);
  ok ? PASS++ : FAIL++;
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${section} #${num}`);
  console.log(`       input   : ${inputs}`);
  console.log(`       expected: ${JSON.stringify(expected, (k, v) => typeof v === 'bigint' ? v.toString() : v)}`);
  console.log(`       got     : ${JSON.stringify(got, (k, v) => typeof v === 'bigint' ? v.toString() : v)}`);
  if (extra) console.log(`       trace   : ${extra}`);
  if (!ok) {
    console.log('\n*** MISMATCH — stopping immediately (Task 2 stop rule). ***');
    process.exit(1);
  }
}

function decodeResult(nbits, powLimit = null) {
  try { return 'OK ' + h256(C.decodeNbits(nbits, powLimit)); }
  catch (e) { if (e instanceof C.ConsensusError) return e.code; throw e; }
}

/* ================================================== S1 decode */
console.log('='.repeat(72));
console.log('Vector section 1 — compact target decode (spec S6), no POW_LIMIT ceiling');
console.log('='.repeat(72));
const DECODE = [
  [1, 0x1E010000n, 'OK ' + h256(1n << 232n)],
  [2, 0x1F080000n, 'OK ' + h256(1n << 243n)],
  [3, 0x0300FFFFn, 'NON_CANONICAL_MANTISSA'],
  [4, 0x03010000n, 'OK ' + h256(1n << 16n)],
  [5, 0x20010000n, 'OK ' + h256(1n << 248n)],
  [6, 0x21010000n, 'TARGET_OVERFLOW'],
  [7, 0x1E00FFFFn, 'NON_CANONICAL_MANTISSA'],
  [8, 0x1E800000n, 'OK ' + h256(0x800000n << 216n)],
  [9, 0x1EFFFFFFn, 'OK ' + h256(0xFFFFFFn << 216n)],
];
// The two doc-published hex strings for vectors 8 and 9, verbatim:
if (h256(0x800000n << 216n) !== '0000800000000000000000000000000000000000000000000000000000000000') throw new Error('v8 hex mismatch with doc');
if (h256(0xFFFFFFn << 216n) !== '0000ffffff000000000000000000000000000000000000000000000000000000') throw new Error('v9 hex mismatch with doc');
for (const [num, nbits, exp] of DECODE)
  report('S1 decode', num, `nbits=0x${nbits.toString(16).padStart(8, '0')}`, exp, decodeResult(nbits));

/* ================================================== S2 encode */
console.log('\n' + '='.repeat(72));
console.log('Vector section 2 — compact target encode round trip (spec S5)');
console.log('='.repeat(72));
const ENCODE = [
  [1, 232n, 0x1E010000n], [2, 243n, 0x1F080000n], [3, 16n, 0x03010000n],
  [4, 24n, 0x04010000n], [5, 255n, 0x20800000n], [6, 100n, 0x0D100000n],
];
for (const [num, b, expNbits] of ENCODE) {
  const t = 1n << b;
  const got = C.encodeTarget(t);
  const back = C.decodeNbits(got);
  report('S2 encode', num, `target=2^${b}`,
    `nbits=0x${expNbits.toString(16).padStart(8, '0')} roundtrip=true`,
    `nbits=0x${got.toString(16).padStart(8, '0')} roundtrip=${back === t}`);
}

/* ================================================== S3 compare */
console.log('\n' + '='.repeat(72));
console.log('Vector section 3 — target comparison (spec S7), target 2^232');
console.log('='.repeat(72));
const T232 = 1n << 232n;
const beBytes = (v) => { const b = new Uint8Array(32); let x = v; for (let i = 31; i >= 0; i--) { b[i] = Number(x & 0xFFn); x >>= 8n; } return b; };
const CMP = [
  [1, new Uint8Array(32), true, 'all zero'],
  [2, beBytes(1n << 232n), true, 'digest == target (inclusive <=)'],
  [3, beBytes((1n << 232n) - 1n), true, 'target - 1'],
  [4, beBytes((1n << 232n) + 1n), false, 'target + 1'],
  [5, new Uint8Array(32).fill(0xFF), false, 'all ones'],
];
for (const [num, digest, exp, note] of CMP)
  report('S3 compare', num, `note=${note}`, exp, C.validPow(digest, T232));

// Endianness conformance vector: only H[31] = 0x01.
const d = new Uint8Array(32); d[31] = 0x01;
report('S3 endianness', 'be', 'digest with only H[31]=0x01, big-endian read',
  true, C.validPow(d, T232), `be256=${C.be256(d)}`);
const rev = Uint8Array.from(d).reverse();
report('S3 endianness', 'le', 'same bytes reversed (little-endian reading)',
  false, C.validPow(rev, T232), `reversed value=2^${C.be256(rev).toString(2).length - 1} > 2^232`);

/* ================================================== S4 work */
console.log('\n' + '='.repeat(72));
console.log('Vector section 4 — chain work (spec S8)');
console.log('='.repeat(72));
const WORK = [
  [1, 232n, (1n << 24n) - 1n], [2, 243n, (1n << 13n) - 1n],
  [3, 224n, (1n << 32n) - 1n], [4, 200n, (1n << 56n) - 1n], [5, 255n, 1n],
];
for (const [num, b, exp] of WORK)
  report('S4 work', num, `target=2^${b}`, exp, C.blockWork(1n << b));
report('S4 boundary', 't=1', 'target=1', 1n << 255n, C.blockWork(1n));
report('S4 boundary', 't=max', 'target=2^256-1', 1n, C.blockWork(C.U256_MOD - 1n));
let monoW = true;
for (let b = 1n; b < 254n; b++) if (C.blockWork(1n << b) < C.blockWork(1n << (b + 1n))) monoW = false;
report('S4 monotonicity', 'b in [1,254]', 'work never increases as target increases', true, monoW);

/* ================================================== S5 ASERT */
console.log('\n' + '='.repeat(72));
console.log('Vector section 5 — ASERT adjustment (spec S10), anchor 2^232');
console.log('='.repeat(72));
const ANCHOR = 1n << 232n;
const ASERT = [
  [1, 150n, 0n, 0n, 0n, 0n, 0n, 65536n, h256(1n << 232n), 'exactly on schedule'],
  [2, 0n, 0n, -9830400n, -2730n, -1n, 62806n, 127349n,
   '000000f8ba800000000000000000000000000000000000000000000000000000', 'instant block'],
  [3, 3750n, 0n, 235929600n, 65536n, 1n, 0n, 65536n, h256(1n << 232n),
   'one half-life slow (clamped at POW_LIMIT)'],
  [4, -3450n, 0n, -235929600n, -65536n, -1n, 0n, 65536n, h256(1n << 231n), 'one half-life fast'],
  [5, 15000n, 99n, 0n, 0n, 0n, 0n, 65536n, h256(1n << 232n), '100 blocks on schedule'],
  [6, 7500n, 99n, -491520000n, -136533n, -3n, 60075n, 123728n,
   '0000003c6a000000000000000000000000000000000000000000000000000000', '100 blocks at 2x speed'],
  [7, 30000n, 99n, 983040000n, 273066n, 4n, 10922n, 73568n, h256(1n << 232n),
   '100 blocks at half speed (clamped)'],
  [8, 0n, 99n, -983040000n, -273066n, -5n, 54614n, 116785n,
   '0000000e41880000000000000000000000000000000000000000000000000000', '100 blocks in zero time'],
];
for (const [num, dt, dh, eNum, eExp, eSh, eFr, eFac, eNext, scen] of ASERT) {
  const tr = {};
  const nxt = C.asertNextTarget(ANCHOR, 0n, 0n, dt, dh, C.POW_LIMIT_VECTORS, tr);
  const nb = C.encodeTarget(nxt);
  report('S5 asert', num, `dt=${dt} dh=${dh} (${scen})`,
    [eNum, eExp, eSh, eFr, eFac, eNext],
    [tr.exponentNum, tr.exponent, tr.shifts, tr.frac, tr.factor, h256(nxt)],
    `decoded anchor=${h256(ANCHOR)} | exponent_num=${tr.exponentNum} | exponent=${tr.exponent}` +
    ` | integer shift=${tr.shifts} | frac=${tr.frac} | poly(frac)=${tr.factor - 65536n}` +
    ` | factor=${tr.factor} | final target=${h256(nxt)} | nbits=0x${nb.toString(16).padStart(8, '0')}` +
    ` | work=${C.blockWork(nxt)}`);
}

console.log('\n--- exact-halving vectors, anchor 2^200, POW_LIMIT 2^232 ---');
const HALVING = [
  ['half-life slow', 3750n, 0n, 65536n, 1n, 0n, 1n << 201n],
  ['half-life fast', -3450n, 0n, -65536n, -1n, 0n, 1n << 199n],
];
for (const [name, dt, dh, eExp, eSh, eFr, eNext] of HALVING) {
  const tr = {};
  const nxt = C.asertNextTarget(1n << 200n, 0n, 0n, dt, dh, C.POW_LIMIT_VECTORS, tr);
  report('S5 halving', name, `dt=${dt} dh=${dh} anchor=2^200`,
    [eExp, eSh, eFr, h256(eNext)], [tr.exponent, tr.shifts, tr.frac, h256(nxt)],
    `factor=${tr.factor} nbits=0x${C.encodeTarget(nxt).toString(16).padStart(8, '0')} (EXACT, no residue)`);
}

/* ================================================== S6 poly */
console.log('\n' + '='.repeat(72));
console.log('Vector section 6 — ASERT fractional factor (spec S10 poly)');
console.log('='.repeat(72));
const POLYV = [[0n, 65536n], [1n, 65537n], [8192n, 71475n], [16384n, 77938n],
               [32768n, 92674n], [49152n, 110225n], [65535n, 131071n]];
for (const [f, expFactor] of POLYV)
  report('S6 poly', `f=${f}`, `f=${f}`, expFactor, 65536n + C.poly(f));

let monoP = true, prev = C.poly(0n);
for (let f = 1n; f <= 65535n; f++) { const p = C.poly(f); if (p < prev) monoP = false; prev = p; }
report('S6 property', 'monotonic', 'poly non-decreasing over all 65536 inputs', true, monoP);
report('S6 property', 'poly(0)', 'on-schedule adjustment is exactly neutral', 0n, C.poly(0n));

const worst = C.POLY_C1 * 65535n + C.POLY_C2 * 65535n ** 2n + C.POLY_C3 * 65535n ** 3n + (1n << 47n);
report('S6 margin', 'sum@65535', 'worst-case pre-shift sum', 18446563080438344768n, worst,
  `u64::MAX=${C.U64_MAX} margin=${C.U64_MAX - worst}`);
report('S6 margin', 'delta', 'margin to u64::MAX', 180993271206847n, C.U64_MAX - worst);
let noOvf = true;
try { for (let f = 0n; f <= 65535n; f++) C.poly(f); } catch (e) { noOvf = false; }
report('S6 property', 'u64', 'no intermediate overflows u64 at any input', true, noOvf);

/* ================================================== S7 trunc */
console.log('\n' + '='.repeat(72));
console.log('Vector section 7 — truncating vs flooring division (spec S11.1)');
console.log('='.repeat(72));
const floorDiv = (a, b) => { const q = a / b; return (a % b !== 0n && (a < 0n) !== (b < 0n)) ? q - 1n : q; };
const TRUNC = [[-65536n, -18n, -19n], [-65535n, -18n, -19n], [-100000n, -27n, -28n],
               [-3n, 0n, -1n], [3n, 0n, 0n], [100000n, 27n, 27n], [65535n, 18n, 18n]];
for (const [n, eT, eF] of TRUNC)
  report('S7 trunc', `n=${n}`, `divide ${n} by 3600 (trunc-normative, floor-for-contrast)`,
    [eT, eF], [C.truncDiv(n, 3600n), floorDiv(n, 3600n)],
    'implementation uses the trunc column in the exponent division');

/* ================================================== S8 MTP */
console.log('\n' + '='.repeat(72));
console.log('Vector section 8 — median time past (spec S3)');
console.log('='.repeat(72));
const range = (a, b) => Array.from({ length: b - a + 1 }, (_, i) => BigInt(a + i));
const MTPV = [
  [1, [100n], 100n, 'single block'],
  [2, [100n, 200n], 100n, 'even count — lower median'],
  [3, [100n, 200n, 300n], 200n, 'three blocks'],
  [4, [300n, 100n, 200n], 200n, 'unsorted input — must sort first'],
  [5, range(1, 11), 6n, 'full window'],
  [6, range(1, 12), 7n, 'window takes the LAST 11, not the first'],
];
for (const [num, anc, exp, note] of MTPV)
  report('S8 mtp', num, `ancestors=[${anc}] (${note})`, exp, C.mtp(anc));

/* ================================================== S9 timestamps */
console.log('\n' + '='.repeat(72));
console.log('Vector section 9 — timestamp validation (spec S2)');
console.log('='.repeat(72));
const ANCESTORS = Array.from({ length: 11 }, (_, k) => 1800000150n + 150n * BigInt(k));
const M = C.mtp(ANCESTORS);
report('S9 setup', 'mtp', 'ancestors 1800000150..1800001650 step 150', 1800000900n, M);
const NOW = 1800002000n;
const TSV = [
  [1, 1800000900n, C.TIMESTAMP_TOO_OLD, 'equal to MTP — strict bound'],
  [2, 1800000901n, C.VALID, 'one second above MTP'],
  [3, 1800000899n, C.TIMESTAMP_TOO_OLD, 'below MTP'],
  [4, 1800003800n, C.VALID, 'exactly at the drift limit — inclusive'],
  [5, 1800003801n, C.TOO_FAR_IN_FUTURE, 'one second past — deferred, not invalid'],
  [6, 18446744073709551615n, C.TOO_FAR_IN_FUTURE, 'maximum u64'],
];
for (const [num, ts, exp, note] of TSV)
  report('S9 timestamp', num, `ts=${ts} now=${NOW} (${note})`, exp, C.classifyTimestamp(ts, M, NOW));
report('S9 saturation', 'u64max', 'ts=u64::MAX and now=u64::MAX', C.VALID,
  C.classifyTimestamp(C.U64_MAX, M, C.U64_MAX),
  'now+MAX_DRIFT saturates at u64::MAX; a wrapping implementation misclassifies');

/* ================================================== summary */
console.log('\n' + '='.repeat(72));
console.log(`RESULT: ${PASS} vector checks passed, ${FAIL} failed.`);
console.log('='.repeat(72));
process.exit(FAIL === 0 ? 0 : 1);
