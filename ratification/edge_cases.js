'use strict';
/* Phase 84D Task 4 — adversarial edge cases (beyond the published vectors). */
const C = require('./independent_consensus.js');

let PASS = 0, FAIL = 0;
const h = (x) => '0x' + x.toString(16);
function check(name, expected, got, note = '') {
  const ok = (typeof expected === 'bigint' || typeof got === 'bigint')
    ? BigInt(expected) === BigInt(got) : expected === got;
  ok ? PASS++ : FAIL++;
  console.log(`[${ok ? 'PASS' : 'FAIL'}] ${name}`);
  console.log(`       expected=${expected}  got=${got}${note ? '  | ' + note : ''}`);
  if (!ok) { console.log('*** EDGE-CASE FAILURE — stopping. ***'); process.exit(1); }
}
const decodeCode = (nbits, lim = null) => {
  try { return 'OK:' + C.decodeNbits(nbits, lim).toString(16); }
  catch (e) { if (e instanceof C.ConsensusError) return e.code; throw e; }
};
const L232 = 1n << 232n, L250 = 1n << 250n, A200 = 1n << 200n;
const tr = () => ({});

console.log('== ASERT exponent edges ==');
let t = tr();
C.asertNextTarget(A200, 0n, 0n, 150n, 0n, L250, t);
check('exponent exactly zero -> target unchanged', A200,
  t.nextTarget, `exponent=${t.exponent} factor=${t.factor}`);

t = tr();
C.asertNextTarget(A200, 0n, 0n, 3750n, 0n, L250, t);
check('exactly one half-life ahead -> exact doubling', 1n << 201n, t.nextTarget,
  `exponent=${t.exponent} shifts=${t.shifts} frac=${t.frac}`);

t = tr();
C.asertNextTarget(A200, 0n, 0n, -3450n, 0n, L250, t);
check('exactly one half-life behind -> exact halving', 1n << 199n, t.nextTarget,
  `exponent=${t.exponent} shifts=${t.shifts} frac=${t.frac}`);

// Negative numerator smaller than the denominator: reachable only on the raw
// helper — via ASERT the numerator is (dt-ideal)*65536, whose magnitude is
// >= 65536 > 3600 whenever dt != ideal. (Original expectation of exponent 0
// for dt-ideal=-3 was an independent-HARNESS defect, corrected; see report.)
check('negative numerator smaller than denominator: trunc_div(-3,3600) = 0',
  0n, C.truncDiv(-3n, 3600n), 'floor gives -1; four of seven S7 vectors differ');
t = tr();
C.asertNextTarget(A200, 0n, 0n, 147n, 0n, L250, t);  // dt-ideal = -3 seconds
check('ASERT path for dt-ideal=-3: exponent_num=-196608, trunc exponent=-54',
  -54n, t.exponent, `floor would give -55; frac=${t.frac} shifts=${t.shifts}`);
check('  ...and the target shrinks slightly (harder)', true, t.nextTarget < A200);

// largest positive exponent that i64 permits on the input side:
t = tr();
const bigSlow = C.asertNextTarget(A200, 0n, 0n, 3600n * 1000n + 150n, 0n, L250, t);
check('large positive exponent (1000 half-lives) -> << overflow -> POW_LIMIT',
  L250, bigSlow, `shifts=${t.shifts} overflowSubstituted=${t.overflowSubstituted}`);

t = tr();
const bigFast = C.asertNextTarget(A200, 0n, 0n, 200000n, 200000n, L250, t);
check('large negative exponent (fast chain, 200k blocks at 1s) -> underflow clamp to 1',
  1n, bigFast, `shifts=${t.shifts} (right shift far beyond 256 bits -> 0 -> clamp 1)`);
let unencodable = false;
try { C.encodeTarget(bigFast); } catch (e) { unencodable = e instanceof C.UnencodableTarget; }
check('  ...clamped value 1 is NOT canonically encodable (defect D-1)', true, unencodable);

console.log('\n== compact-target edges ==');
check('minimum canonical target decodes', 'OK:10000', decodeCode(0x03010000n));
check('minimum canonical target encodes', 0x03010000n, C.encodeTarget(1n << 16n));
check('maximum permitted target (POW_LIMIT 2^232) decodes under limit',
  'OK:' + (1n << 232n).toString(16), decodeCode(0x1E010000n, L232));
check('target above POW_LIMIT rejected', 'TARGET_ABOVE_LIMIT', decodeCode(0x1F080000n, L232));
check('doc note: decode vector 5 fails limit in consensus', 'TARGET_ABOVE_LIMIT',
  decodeCode(0x20010000n, L232));
check('doc note: decode vector 9 fails limit in consensus', 'TARGET_ABOVE_LIMIT',
  decodeCode(0x1EFFFFFFn, L232));
check('zero target unreachable: m=0 hits mantissa rule first',
  'NON_CANONICAL_MANTISSA', decodeCode(0x1E000000n),
  'TARGET_ZERO is dead code given the mantissa band (observation O-1)');
check('noncanonical: m just below band', 'NON_CANONICAL_MANTISSA', decodeCode(0x1E00FFFFn));
check('noncanonical: Bitcoin-style low mantissa', 'NON_CANONICAL_MANTISSA', decodeCode(0x0300FFFFn));
check('exponent below 3', 'INVALID_EXPONENT', decodeCode(0x02010000n));
check('check order: bad mantissa AND bad exponent -> mantissa reported first',
  'NON_CANONICAL_MANTISSA', decodeCode(0x0200FFFFn), 'S6 lists the mantissa check first');
check('mantissa boundary 0x010000 ok', 'OK:10000', decodeCode(0x03010000n));
check('mantissa boundary 0xFFFFFF ok', 'OK:' + (0xFFFFFFn << 216n).toString(16),
  decodeCode(0x1EFFFFFFn));
check('exponent boundary: shift == 256 rejected', 'TARGET_OVERFLOW', decodeCode(0x23010000n),
  'e=35 -> shift 8*(35-3)=256');
check('exponent boundary: e=33 m=2^16 -> exactly 2^256 -> overflow',
  'TARGET_OVERFLOW', decodeCode(0x21010000n));
check('exponent boundary: e=32 m=0xFFFFFF largest representable, decodes',
  'OK:' + (0xFFFFFFn << 232n).toString(16), decodeCode(0x20FFFFFFn),
  'top byte of the 256-bit value is 0xFF');
check('encode truncates toward harder: encode(2^24+1) -> 0x04010000',
  0x04010000n, C.encodeTarget((1n << 24n) + 1n));
check('  decoded-back value does not exceed the input', true,
  C.decodeNbits(C.encodeTarget((1n << 24n) + 1n)) <= (1n << 24n) + 1n);
{ // largest representable not exceeding T, for a value with low bits set
  const T = (0xABCDEFn << 100n) | 0x12345n;
  const enc = C.encodeTarget(T);
  const dec = C.decodeNbits(enc);
  const m = enc & 0xFFFFFFn, e = enc >> 24n;
  const bumped = m + 1n < (1n << 24n) ? ((m + 1n) << (8n * (e - 3n))) : ((1n << 16n) << (8n * (e - 2n)));
  check('encode(T) is the largest representable <= T', true, dec <= T && bumped > T,
    `T=${h(T)} enc=${h(enc)} dec=${h(dec)}`);
}

console.log('\n== PoW comparison edges ==');
const bytes = (v) => { const b = new Uint8Array(32); let x = v; for (let i = 31; i >= 0; i--) { b[i] = Number(x & 0xFFn); x >>= 8n; } return b; };
check('digest exactly equal to target -> valid', true, C.validPow(bytes(L232), L232));
check('digest one greater than target -> invalid', false, C.validPow(bytes(L232 + 1n), L232));
check('all-zero digest -> valid', true, C.validPow(new Uint8Array(32), L232));
check('all-ones digest -> invalid', false, C.validPow(new Uint8Array(32).fill(255), L232));
{ // byte-order reversal, second pattern: H[0]=0x01 vs H[31]=0x01
  const lo = new Uint8Array(32); lo[31] = 1;         // big-endian value 1
  const hi = new Uint8Array(32); hi[0] = 1;          // big-endian value 2^248
  check('H[31]=01 read big-endian is 1 -> valid', true, C.validPow(lo, L232));
  check('H[0]=01 read big-endian is 2^248 -> invalid', false, C.validPow(hi, L232));
  check('explicit reversal flips the verdict', false,
    C.validPow(Uint8Array.from(lo).reverse(), L232));
}

console.log('\n== work / accumulation edges ==');
check('W(1) = 2^255', 1n << 255n, C.blockWork(1n));
check('W(2^256-1) = 1 (total function)', 1n, C.blockWork(C.U256_MOD - 1n));
check('W(2^232) = 2^24 - 1 (the -1 matters)', (1n << 24n) - 1n, C.blockWork(1n << 232n));
check('cumulative-work saturation at 2^128-1', (1n << 128n) - 1n,
  C.satAccumulateWork([1n << 127n, 1n << 127n, 5n]),
  'wrapping accumulation is a chain-split condition (S8)');
check('cumulative-work below cap is exact', (1n << 127n) + 7n,
  C.satAccumulateWork([1n << 127n, 7n]));

console.log('\n== timestamp edges ==');
check('now near u64::MAX saturates (wraps would misclassify)', C.VALID,
  C.classifyTimestamp(C.U64_MAX, 100n, C.U64_MAX));
check('R1 checked before R2: too-old AND too-future reports TOO_OLD',
  C.TIMESTAMP_TOO_OLD, C.classifyTimestamp(50n, 100n, 0n),
  'S17: permanently-invalid must not be deferred forever');

console.log(`\nEDGE-CASE RESULT: ${PASS} passed, ${FAIL} failed.`);
process.exit(FAIL === 0 ? 0 : 1);
