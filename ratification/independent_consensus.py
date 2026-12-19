"""Phase 84D — Independent Veltris consensus subsystem implementation.

Implemented ONLY from docs/Veltris-Consensus-Spec-v1.md (the prose) and the
published vector document. No Veltris production source, no Rust vector
generator, and no prior implementation notes were consulted.

Language: Python 3. All consensus arithmetic is exact integer arithmetic.
Fixed widths (u32/i64/u64/U256) are emulated with EXPLICIT range guards that
DETECT rather than wrap (spec "Conventions"). Python's arbitrary-precision
`int` satisfies "at least at that width"; the guards supply the detection.

Python-specific trap handling (spec S11):
  - S11.1  `//` floors and is WRONG for the exponent division -> trunc_div().
  - S11.2  `>>` on a negative int floors == arithmetic shift -> correct as-is.
  - S11.3  `&` on a negative int yields two's-complement low bits -> correct.
  - S11.4  all other divisions/shifts have non-negative operands; `//` floors
           and is correct there.
"""

# ---------------------------------------------------------------- constants
U64_MAX = 2**64 - 1
I64_MAX = 2**63 - 1
I64_MIN = -(2**63)
U256_MOD = 2**256

TARGET_SPACING = 150       # seconds (S10)
HALF_LIFE = 3600           # seconds (S10)
MAX_DRIFT = 1800           # seconds (S2, S4)
MTP_WINDOW = 11            # N (S3)
MIN_CANONICAL_TARGET = 2**16   # smallest representable target (S13 band)

# Vector-document parameterisation (mainnet candidate, SHA-256): 2^232.
POW_LIMIT_VECTORS = 2**232


class ConsensusError(Exception):
    """Permanent consensus rejection with a spec S14/S18 error code."""

    def __init__(self, code: str):
        super().__init__(code)
        self.code = code


class WidthOverflow(Exception):
    """A value left its declared width where the spec demands detection."""


class UnencodableTarget(Exception):
    """S5 encode does not terminate for T < 2^16 (documented spec gap D-1).

    The S5 loop requires s >= 2^16, but for T < 2^16 every s = T >> shift is
    < 2^16, so no exponent ever satisfies the exit condition. Raised instead
    of looping forever; see the ratification report, defect D-1.
    """


def _check_i64(x: int, site: str) -> int:
    if not (I64_MIN <= x <= I64_MAX):
        raise WidthOverflow(f"i64 overflow at {site}: {x}")
    return x


def _check_u64(x: int, site: str) -> int:
    if not (0 <= x <= U64_MAX):
        raise WidthOverflow(f"u64 overflow at {site}: {x}")
    return x


# ---------------------------------------------------------------- S11.1
def trunc_div(a: int, b: int) -> int:
    """Integer division rounding toward zero (S11.1). Python // floors, so an
    explicit helper is mandatory here."""
    if b == 0:
        raise ZeroDivisionError
    q = abs(a) // abs(b)
    return -q if (a < 0) != (b < 0) else q


# ---------------------------------------------------------------- S2 helpers
def sat_add_u64(a: int, b: int) -> int:
    """Saturating u64 addition (S2: `now + MAX_DRIFT` MUST saturate)."""
    _check_u64(a, "sat_add lhs")
    _check_u64(b, "sat_add rhs")
    return min(a + b, U64_MAX)


# ---------------------------------------------------------------- S3 MTP
def mtp(ancestor_timestamps) -> int:
    """Median Time Past (S3). `ancestor_timestamps` is in chain order,
    oldest first, parent LAST. Requires at least one ancestor."""
    a = list(ancestor_timestamps)
    if not a:
        raise ValueError("MTP requires at least one ancestor (genesis exempt)")
    w = a[-min(len(a), MTP_WINDOW):]          # the LAST min(|A|, N) elements
    s = sorted(w)                              # MUST sort before indexing
    return s[(len(s) - 1) // 2]                # floor((|S|-1)/2): LOWER median


# ---------------------------------------------------------------- S2 rules
VALID = "VALID"
TIMESTAMP_TOO_OLD = "TIMESTAMP_TOO_OLD"        # R1, permanent
TOO_FAR_IN_FUTURE = "TOO_FAR_IN_FUTURE"        # R2, DEFERRED (not invalid)


def classify_timestamp(ts: int, mtp_value: int, now: int) -> str:
    """S2 R1/R2 in S17 order (R1 strictly before R2)."""
    _check_u64(ts, "ts")
    _check_u64(mtp_value, "mtp")
    _check_u64(now, "now")
    if not (ts > mtp_value):                   # R1: strict lower bound
        return TIMESTAMP_TOO_OLD
    if ts > sat_add_u64(now, MAX_DRIFT):       # R2: inclusive, saturating
        return TOO_FAR_IN_FUTURE
    return VALID


# ---------------------------------------------------------------- S6 decode
def decode_nbits(nbits: int, pow_limit=None) -> int:
    """Compact-target decode (S6), in the exact check order given.

    pow_limit=None reproduces the vector-document evaluation mode (S1 decode
    vectors are exercised without the POW_LIMIT ceiling); pass a limit for
    full consensus behaviour.
    """
    if not (0 <= nbits <= 0xFFFFFFFF):
        raise WidthOverflow("nbits is u32")
    e = nbits >> 24
    m = nbits & 0x00FFFFFF
    if m < 2**16 or m >= 2**24:
        raise ConsensusError("NON_CANONICAL_MANTISSA")
    if e < 3:
        raise ConsensusError("INVALID_EXPONENT")
    shift = 8 * (e - 3)
    if shift >= 256:
        raise ConsensusError("TARGET_OVERFLOW")
    # Python ints cannot wrap, so compute-then-compare IS the mandated
    # "before or during the shift" detection: no significant bit is lost.
    target = m << shift
    if target >= U256_MOD:
        raise ConsensusError("TARGET_OVERFLOW")
    if target == 0:
        # Unreachable: m >= 2^16 guarantees target >= 2^16. Kept because the
        # spec lists the check; see report observation O-1.
        raise ConsensusError("TARGET_ZERO")
    if pow_limit is not None and target > pow_limit:
        raise ConsensusError("TARGET_ABOVE_LIMIT")
    return target


# ---------------------------------------------------------------- S5 encode
def encode_target(t: int) -> int:
    """Compact-target encode (S5). Truncates toward a HARDER target.

    Defined by the spec only for representable magnitudes: the S5 loop does
    not terminate for T < 2^16 (defect D-1); guarded explicitly here.
    """
    if not (1 <= t < U256_MOD):
        raise WidthOverflow("encode input out of U256 range or zero")
    if t < MIN_CANONICAL_TARGET:
        raise UnencodableTarget(f"S5 loop cannot terminate for T={t} < 2^16")
    e = 3
    while True:
        s = t >> (8 * (e - 3))
        if 2**16 <= s < 2**24:
            return (e << 24) | s
        e += 1


def is_canonical_nbits(nbits: int, pow_limit: int) -> bool:
    """S13 canonicality."""
    try:
        decode_nbits(nbits, pow_limit=pow_limit)
        return True
    except ConsensusError:
        return False


# ---------------------------------------------------------------- S7 compare
def be256(h: bytes) -> int:
    """Big-endian interpretation of a 32-byte digest (S7). H[0] is MSB."""
    if len(h) != 32:
        raise ValueError("digest must be 32 bytes")
    return int.from_bytes(h, "big")


def valid_pow(h: bytes, target: int) -> bool:
    """S7: inclusive comparison, big-endian digest."""
    return be256(h) <= target


# ---------------------------------------------------------------- S8 work
def block_work(target: int) -> int:
    """W(target) = floor(2^256 / (target+1)) via the S8 in-width identity."""
    if not (1 <= target < U256_MOD):
        raise WidthOverflow("work target out of range")
    # Identity: floor((2^256 - 1 - target) / (target + 1)) + 1, exact for all
    # target < 2^256 - 1; for target == 2^256 - 1 it also yields 1 (total fn).
    return (U256_MOD - 1 - target) // (target + 1) + 1


def sat_accumulate_work(works, width_bits: int = 128) -> int:
    """S8 cumulative work: saturating accumulation at >= 128 bits."""
    cap = 2**width_bits - 1
    acc = 0
    for w in works:
        acc = acc + w
        if acc > cap:
            acc = cap
    return acc


# ---------------------------------------------------------------- S10 poly
POLY_C1 = 195766423245049
POLY_C2 = 971821376
POLY_C3 = 5127
POLY_BIAS = 2**47
POLY_SHIFT = 48


def poly(f: int) -> int:
    """S10 cubic approximation of (2^(f/65536) - 1) * 65536.

    Evaluated in the exact term order of S10; every partial sum is asserted
    to fit u64, verifying the S12 claim that this order stays in range.
    """
    if not (0 <= f <= 65535):
        raise WidthOverflow("poly input out of [0, 65535]")
    acc = POLY_C1 * f
    _check_u64(acc, "poly c1*f")
    acc += POLY_C2 * f * f
    _check_u64(acc, "poly + c2*f^2")
    acc += POLY_C3 * f * f * f
    _check_u64(acc, "poly + c3*f^3")
    acc += POLY_BIAS
    _check_u64(acc, "poly + 2^47")
    return acc >> POLY_SHIFT


# ---------------------------------------------------------------- S10 ASERT
def asert_next_target(anchor_target: int, t_anchor: int, anchor_height: int,
                      t_parent: int, parent_height: int, pow_limit: int,
                      trace: dict | None = None) -> int:
    """S10 ASERT. Returns the required U256 target for the candidate block.

    t_parent / t_anchor are MEDIAN TIME PAST values per S9, not raw
    timestamps. Overflow at the S12 sites substitutes POW_LIMIT terminally
    (interpretation A-2 in the ratification report: the substitution is the
    final result apart from the closing clamps, which are then no-ops).
    """
    dt = _check_i64(t_parent - t_anchor, "delta_t")          # MAY be negative
    dh = parent_height - anchor_height
    if dh < 0:
        raise ValueError("parent below anchor")
    _check_i64(dh, "delta_h")
    ideal = _check_i64(TARGET_SPACING * (dh + 1), "ideal")
    exponent_num = _check_i64((dt - ideal) * 65536, "exponent_num")
    exponent = trunc_div(exponent_num, HALF_LIFE)            # S11.1
    frac = exponent & 0xFFFF                                 # S11.3
    shifts = (exponent - frac) >> 16                         # S11.2 arithmetic
    factor = 65536 + poly(frac)                              # u64
    _check_u64(factor, "factor")

    overflowed = False
    nxt = anchor_target * factor
    if nxt >= U256_MOD:                                      # S12: product
        nxt = pow_limit
        overflowed = True
    if not overflowed:
        if shifts < 0:
            nxt = nxt >> (-shifts)     # Python: shift >= bit-length yields 0
        else:
            nxt = nxt << shifts
            if nxt >= U256_MOD:                              # S12: left shift
                nxt = pow_limit
                overflowed = True
        if not overflowed:
            nxt = nxt >> 16
    if nxt == 0:
        nxt = 1
    if nxt > pow_limit:
        nxt = pow_limit

    if trace is not None:
        trace.update(dict(dt=dt, dh=dh, ideal=ideal,
                          exponent_num=exponent_num, exponent=exponent,
                          frac=frac, shifts=shifts, factor=factor,
                          overflow_substituted=overflowed, next_target=nxt))
    return nxt


def expected_nbits(anchor_target, t_anchor, anchor_height,
                   t_parent, parent_height, pow_limit) -> int:
    """S9: the value every non-genesis block's nbits MUST equal exactly."""
    nxt = asert_next_target(anchor_target, t_anchor, anchor_height,
                            t_parent, parent_height, pow_limit)
    return encode_target(nxt)
