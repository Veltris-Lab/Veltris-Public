"""Phase 84D — run every published vector from docs/Veltris-Consensus-Vectors-v1.md
against the independent implementation. Stops on first mismatch (nonzero exit).
"""
import sys
from independent_consensus import (
    ConsensusError, POW_LIMIT_VECTORS, U256_MOD,
    asert_next_target, be256, block_work, classify_timestamp, decode_nbits,
    encode_target, mtp, poly, sat_accumulate_work, trunc_div, valid_pow,
    TIMESTAMP_TOO_OLD, TOO_FAR_IN_FUTURE, VALID, U64_MAX,
)

PASS = 0
FAIL = 0


def h256(x: int) -> str:
    return f"{x:064x}"


def report(section, num, inputs, expected, got, extra=""):
    global PASS, FAIL
    ok = expected == got
    PASS += ok
    FAIL += not ok
    mark = "PASS" if ok else "FAIL"
    print(f"[{mark}] {section} #{num}")
    print(f"       input   : {inputs}")
    print(f"       expected: {expected}")
    print(f"       got     : {got}")
    if extra:
        print(f"       trace   : {extra}")
    if not ok:
        print("\n*** MISMATCH — stopping immediately (Task 2 stop rule). ***")
        sys.exit(1)


def decode_result(nbits, pow_limit=None):
    try:
        return "OK " + h256(decode_nbits(nbits, pow_limit=pow_limit))
    except ConsensusError as e:
        return e.code


# ================================================================ S1 decode
print("=" * 72)
print("Vector section 1 — compact target decode (spec S6), no POW_LIMIT ceiling")
print("=" * 72)
DECODE_VECTORS = [
    (1, 0x1E010000, "OK " + h256(2**232)),
    (2, 0x1F080000, "OK " + h256(2**243)),
    (3, 0x0300FFFF, "NON_CANONICAL_MANTISSA"),
    (4, 0x03010000, "OK " + h256(2**16)),
    (5, 0x20010000, "OK " + h256(2**248)),
    (6, 0x21010000, "TARGET_OVERFLOW"),
    (7, 0x1E00FFFF, "NON_CANONICAL_MANTISSA"),
    (8, 0x1E800000, "OK " + h256(0x800000 << 216)),
    (9, 0x1EFFFFFF, "OK " + h256(0xFFFFFF << 216)),
]
for num, nbits, exp in DECODE_VECTORS:
    report("S1 decode", num, f"nbits=0x{nbits:08x}", exp, decode_result(nbits))

# expected hex strings from the vector doc, cross-checked verbatim:
assert h256(0x800000 << 216).startswith("00008000")
assert h256(0xFFFFFF << 216).startswith("0000ffffff")

# ================================================================ S2 encode
print("\n" + "=" * 72)
print("Vector section 2 — compact target encode round trip (spec S5)")
print("=" * 72)
ENCODE_VECTORS = [
    (1, 2**232, 0x1E010000),
    (2, 2**243, 0x1F080000),
    (3, 2**16, 0x03010000),
    (4, 2**24, 0x04010000),
    (5, 2**255, 0x20800000),
    (6, 2**100, 0x0D100000),
]
for num, t, exp_nbits in ENCODE_VECTORS:
    got = encode_target(t)
    back = decode_nbits(got)
    report("S2 encode", num, f"target=2^{t.bit_length()-1}",
           f"nbits=0x{exp_nbits:08x} roundtrip=True",
           f"nbits=0x{got:08x} roundtrip={back == t}")

# ================================================================ S3 compare
print("\n" + "=" * 72)
print("Vector section 3 — target comparison (spec S7), target 2^232")
print("=" * 72)
T232 = 2**232
CMP_VECTORS = [
    (1, bytes(32), True, "all zero"),
    (2, (2**232).to_bytes(32, "big"), True, "digest == target (inclusive)"),
    (3, (2**232 - 1).to_bytes(32, "big"), True, "target - 1"),
    (4, (2**232 + 1).to_bytes(32, "big"), False, "target + 1"),
    (5, b"\xff" * 32, False, "all ones"),
]
for num, digest, exp, note in CMP_VECTORS:
    report("S3 compare", num, f"digest={digest.hex()[:16]}..., note={note}",
           exp, valid_pow(digest, T232))

# Endianness conformance vector: only H[31] = 0x01.
d = bytearray(32)
d[31] = 0x01
d = bytes(d)
report("S3 endianness", "be", "digest with only H[31]=0x01, read big-endian",
       True, valid_pow(d, T232), extra=f"be256={be256(d)}")
report("S3 endianness", "le", "same bytes reversed (little-endian reading)",
       False, valid_pow(d[::-1], T232),
       extra=f"reversed value=2^{be256(d[::-1]).bit_length()-1}")

# ================================================================ S4 work
print("\n" + "=" * 72)
print("Vector section 4 — chain work (spec S8)")
print("=" * 72)
WORK_VECTORS = [
    (1, 2**232, 2**24 - 1),
    (2, 2**243, 2**13 - 1),
    (3, 2**224, 2**32 - 1),
    (4, 2**200, 2**56 - 1),
    (5, 2**255, 1),
]
for num, t, exp in WORK_VECTORS:
    report("S4 work", num, f"target=2^{t.bit_length()-1}", exp, block_work(t))
report("S4 boundary", "t=1", "target=1", 2**255, block_work(1))
report("S4 boundary", "t=max", "target=2^256-1", 1, block_work(U256_MOD - 1))

mono_ok = all(block_work(2**b) >= block_work(2**(b + 1)) for b in range(1, 254))
report("S4 monotonicity", "b in [1,254]",
       "work(2^b) never increases as target increases", True, mono_ok)

# ================================================================ S5 ASERT
print("\n" + "=" * 72)
print("Vector section 5 — ASERT adjustment (spec S10), anchor 2^232")
print("=" * 72)
ANCHOR = 2**232
ASERT_VECTORS = [
    # (num, dt, dh, exp_num, exp, shifts, frac, factor, next_hex, scenario)
    (1, 150, 0, 0, 0, 0, 0, 65536, h256(2**232), "exactly on schedule"),
    (2, 0, 0, -9830400, -2730, -1, 62806, 127349,
     "000000f8ba800000000000000000000000000000000000000000000000000000",
     "instant block"),
    (3, 3750, 0, 235929600, 65536, 1, 0, 65536, h256(2**232),
     "one half-life slow (clamped at POW_LIMIT)"),
    (4, -3450, 0, -235929600, -65536, -1, 0, 65536, h256(2**231),
     "one half-life fast"),
    (5, 15000, 99, 0, 0, 0, 0, 65536, h256(2**232), "100 blocks on schedule"),
    (6, 7500, 99, -491520000, -136533, -3, 60075, 123728,
     "0000003c6a000000000000000000000000000000000000000000000000000000",
     "100 blocks at 2x speed"),
    (7, 30000, 99, 983040000, 273066, 4, 10922, 73568, h256(2**232),
     "100 blocks at half speed (clamped)"),
    (8, 0, 99, -983040000, -273066, -5, 54614, 116785,
     "0000000e41880000000000000000000000000000000000000000000000000000",
     "100 blocks in zero time"),
]
for (num, dt, dh, e_num, e_exp, e_sh, e_fr, e_fac, e_next, scen) in ASERT_VECTORS:
    tr = {}
    nxt = asert_next_target(ANCHOR, 0, 0, dt, dh, POW_LIMIT_VECTORS, trace=tr)
    nb = encode_target(nxt)
    got = (tr["exponent_num"], tr["exponent"], tr["shifts"], tr["frac"],
           tr["factor"], h256(nxt))
    exp = (e_num, e_exp, e_sh, e_fr, e_fac, e_next)
    report("S5 asert", num, f"dt={dt} dh={dh} ({scen})", exp, got,
           extra=(f"decoded anchor={h256(ANCHOR)} | exponent_num={tr['exponent_num']} "
                  f"| exponent={tr['exponent']} | integer shift={tr['shifts']} "
                  f"| frac={tr['frac']} | poly(frac)={tr['factor']-65536} "
                  f"| factor={tr['factor']} | final target={h256(nxt)} "
                  f"| nbits=0x{nb:08x} | work={block_work(nxt)}"))

print("\n--- exact-halving vectors, anchor 2^200, POW_LIMIT 2^232 ---")
HALVING = [
    ("half-life slow", 3750, 0, 65536, 1, 0, 2**201),
    ("half-life fast", -3450, 0, -65536, -1, 0, 2**199),
]
for (name, dt, dh, e_exp, e_sh, e_fr, e_next) in HALVING:
    tr = {}
    nxt = asert_next_target(2**200, 0, 0, dt, dh, POW_LIMIT_VECTORS, trace=tr)
    report("S5 halving", name, f"dt={dt} dh={dh} anchor=2^200",
           (e_exp, e_sh, e_fr, h256(e_next)),
           (tr["exponent"], tr["shifts"], tr["frac"], h256(nxt)),
           extra=f"factor={tr['factor']} nbits=0x{encode_target(nxt):08x} (EXACT, no residue)")

# ================================================================ S6 poly
print("\n" + "=" * 72)
print("Vector section 6 — ASERT fractional factor (spec S10 poly)")
print("=" * 72)
POLY_VECTORS = [(0, 65536), (1, 65537), (8192, 71475), (16384, 77938),
                (32768, 92674), (49152, 110225), (65535, 131071)]
for f, exp_factor in POLY_VECTORS:
    report("S6 poly", f"f={f}", f"f={f}", exp_factor, 65536 + poly(f))

mono = all(poly(f + 1) >= poly(f) for f in range(65535))
report("S6 property", "monotonic", "poly non-decreasing over all 65536 inputs",
       True, mono)
report("S6 property", "poly(0)", "on-schedule factor exactly 65536",
       0, poly(0))
worst = 195766423245049 * 65535 + 971821376 * 65535**2 + 5127 * 65535**3 + 2**47
report("S6 margin", "sum@65535", "worst-case pre-shift sum",
       18446563080438344768, worst,
       extra=f"u64::MAX={U64_MAX} margin={U64_MAX - worst}")
report("S6 margin", "delta", "margin to u64::MAX", 180993271206847,
       U64_MAX - worst)
no_overflow = True
for f in range(65536):
    poly(f)  # raises WidthOverflow if any partial sum leaves u64
report("S6 property", "u64", "no intermediate value overflows u64 at any input",
       True, no_overflow)

# ================================================================ S7 trunc
print("\n" + "=" * 72)
print("Vector section 7 — truncating vs flooring division (spec S11.1)")
print("=" * 72)
TRUNC_VECTORS = [(-65536, -18, -19), (-65535, -18, -19), (-100000, -27, -28),
                 (-3, 0, -1), (3, 0, 0), (100000, 27, 27), (65535, 18, 18)]
for n, exp_trunc, exp_floor in TRUNC_VECTORS:
    report("S7 trunc", f"n={n}", f"trunc_div({n}, 3600)",
           (exp_trunc, exp_floor), (trunc_div(n, 3600), n // 3600),
           extra="(normative, python-floor) — implementation uses the trunc column")

# ================================================================ S8 MTP
print("\n" + "=" * 72)
print("Vector section 8 — median time past (spec S3)")
print("=" * 72)
MTP_VECTORS = [
    (1, [100], 100, "single block"),
    (2, [100, 200], 100, "even count — lower median"),
    (3, [100, 200, 300], 200, "three blocks"),
    (4, [300, 100, 200], 200, "unsorted input — must sort"),
    (5, list(range(1, 12)), 6, "full window"),
    (6, list(range(1, 13)), 7, "window takes the LAST 11"),
]
for num, anc, exp, note in MTP_VECTORS:
    report("S8 mtp", num, f"ancestors={anc} ({note})", exp, mtp(anc))

# ================================================================ S9 stamps
print("\n" + "=" * 72)
print("Vector section 9 — timestamp validation (spec S2)")
print("=" * 72)
ANCESTORS = [1800000150 + 150 * k for k in range(11)]
M = mtp(ANCESTORS)
report("S9 setup", "mtp", f"ancestors 1800000150..1800001650 step 150",
       1800000900, M)
NOW = 1800002000
TS_VECTORS = [
    (1, 1800000900, TIMESTAMP_TOO_OLD, "equal to MTP — strict bound"),
    (2, 1800000901, VALID, "one second above MTP"),
    (3, 1800000899, TIMESTAMP_TOO_OLD, "below MTP"),
    (4, 1800003800, VALID, "exactly at drift limit — inclusive"),
    (5, 1800003801, TOO_FAR_IN_FUTURE, "one second past — deferred"),
    (6, 18446744073709551615, TOO_FAR_IN_FUTURE, "maximum u64"),
]
for num, ts, exp, note in TS_VECTORS:
    report("S9 timestamp", num, f"ts={ts} now={NOW} ({note})", exp,
           classify_timestamp(ts, M, NOW))
report("S9 saturation", "u64max", "ts=u64::MAX and now=u64::MAX",
       VALID, classify_timestamp(U64_MAX, M, U64_MAX),
       extra="now+MAX_DRIFT saturates to u64::MAX; wrapping impls misclassify")

# ================================================================ summary
print("\n" + "=" * 72)
print(f"RESULT: {PASS} vector checks passed, {FAIL} failed.")
print("=" * 72)
sys.exit(0 if FAIL == 0 else 1)
