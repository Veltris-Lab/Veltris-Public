# Timestamp Consensus — Attack Analysis

Phase 84A Task 4. Each attack is assessed against the current rules (none) and
against packages A, B and C from
[Timestamp-Candidate-Designs.md](Timestamp-Candidate-Designs.md).

Scoring: **Open** (fully available), **Bounded** (available but limited),
**Closed** (not available), **N/A**.

## Attack matrix

| # | Attack | Current | A | B | C |
|---|---|---|---|---|---|
| 1 | Future timestamp — inflate retarget span, crash difficulty | **Open** | Bounded | Bounded | **Closed** |
| 2 | Past timestamp — deflate span, spike difficulty, stall rivals | **Open** | Bounded | Bounded | **Closed** |
| 3 | Time warp — sustained boundary manipulation across windows | **Open** | Bounded | Bounded | **Closed** |
| 4 | Selfish mining, timestamp-assisted | Bounded | Bounded | Bounded | Bounded |
| 5 | Malicious clock skew on a validator | N/A | **Open** | **Open** | **Open** |
| 6 | NTP manipulation against honest nodes | N/A | Bounded | **Open** | Bounded |
| 7 | Network partition with divergent clocks | Bounded | Bounded | **Open** | Bounded |
| 8 | Isolated / slow-clocked honest miner exclusion | Closed | **Open** | **Open** | **Open** |
| 9 | Single-miner launch stall | Closed | Bounded | Bounded | Bounded |
| 10 | Few-miner collusion on the retarget | **Open** | **Open** | **Open** | Bounded |
| 11 | Colluding majority — chain clock runaway | **Open** | Bounded | Bounded | Bounded |

**Note the inversion at rows 5–8.** Adding timestamp rules *closes* rows 1–3 and
*opens* rows 5–8. Veltris today has no clock-based failure modes because it has
no clock-based rules. This is the real trade, and it is not one-directional.

## Detail

### 1–3. Retarget manipulation (future, past, time warp)

**Today.** Fully open and unbounded in both directions: measured 6.8×10¹⁴ forward
inflation and total collapse backward, from a single boundary block. This is
finding T-1.

**Under A or B.** The envelope shrinks to the drift tolerance. A boundary-block
attacker moves the measured span by at most `+drift` forward or down to the
lower bound backward — measured at 1.13× and 0.95× for A. Sustained across
windows this is still a real time-warp: each window's ±1 difficulty step is
cheap, and the destination (MIN_DIFFICULTY) is unchanged, only the rate is
bounded. **This is precisely Bitcoin's unfixed wart.**

**Under C.** Closed for a single miner. Moving an MTP endpoint requires 6 of 11
consecutive blocks at that endpoint — an actual hashrate majority sustained
across a specific window — and even then C4's 4× clamp bounds the resulting
difficulty response. Measured effect of a boundary-block attacker: **zero**.

### 4. Selfish mining interaction

Timestamps are a weak auxiliary to selfish mining in all four cases. A selfish
miner withholding blocks already controls their timestamps, and can stamp them
to look slow. Under C the effect is diluted by the median. **No package makes
selfish mining meaningfully worse or better**; it is dominated by hashrate share
and propagation, not timestamps.

### 5. Malicious clock skew on a validator

**A new attack class introduced by every package.** An attacker who can move a
victim node's clock (host compromise, hypervisor, malicious NTP) can make that
node reject blocks the rest of the network accepts — a targeted eclipse.

Not mitigable by consensus rules. The mitigations are operational: run
authenticated time (NTS), monitor clock offset, and alert on it. Because
Veltris has **no network-adjusted time** (see the inventory), it has no
in-protocol dampener the way Bitcoin does. Adding one is a networking-format
change and is out of scope here.

### 6. NTP manipulation at scale

Under A or C the 30-minute tolerance is far wider than any plausible NTP drift,
so a broad attack must move clocks by more than 30 minutes to have effect —
loud and easily detected. Under **B**, a 15-minute tolerance combined with strict
monotonicity makes moderate NTP interference immediately disruptive.

### 7. Network partition with divergent clocks

Under A and C, partitions heal normally: the median absorbs divergence, and the
lower bound is chain-relative rather than clock-relative. Under **B**, two
partitions whose chains advance at different clock rates produce blocks that the
other side rejects on rejoin, converting a temporary partition into a
persistent one.

### 8. Slow-clocked honest miner exclusion — the cost of the lower bound

**This is the most important row, and it is a cost of the fix, not of the bug.**

A miner whose clock is slow relative to the network stamps below the chain's
recent median and is rejected — permanently, silently, and with all of its work
wasted. Measured honest exclusion under package A's lower bound (50 miners,
mainnet target):

| Clock skew | Excluded |
|---|---|
| ±5 min | 0.08% |
| ±15 min | 5.30% |
| ±30 min | 23.48% |

Raising the future-drift tolerance **does not help at all** — the drift bound
never binds for honest miners in any measured scenario. This is finding TS-2,
and it means the widely repeated claim that a median lower bound is "free
because it never reads the clock" is wrong. It does not read the clock at
validation time; it still requires miners' clocks to be roughly correct, and
enforces that by exclusion instead of by an explicit error.

Combined with **TS-1**, this is severe: an excluded miner's peers ban it
instantly at the first rejected block, so it loses connectivity as well as
rewards, with no diagnostic. Any implementing phase must ship a clear operator
error and a `veltris doctor` clock check.

### 9. Single-miner launch stall

With one miner, packages A and C are self-consistent: the miner's own clock
defines the median, so it can always satisfy `ts > MTP(11)` by advancing its own
stamp. No stall. Bounded rather than Closed only because a miner whose clock
jumps *backwards* (a correction, a VM restore) will be locked out until real
time catches up to its own previous stamps.

That last case deserves emphasis for a small launch: **a single operator fixing
their clock can stall the chain** for the size of the correction.

### 10. Few-miner collusion

With 5 miners, two colluding miners hold ~40% of blocks and can frequently
control 6 of 11 consecutive blocks by luck alone. Under A and B they control the
retarget outright. Under **C** they must still pass the 4× span clamp, so the
damage per window is bounded to the existing ±1 step — which is why C is scored
Bounded rather than Open.

This row is the strongest argument for C specifically at Veltris's expected
launch scale.

### 11. Colluding majority — chain clock runaway

A sustained majority stamping maximally forward drags the chain's median ahead
of real time. Once the median exceeds real time, **honest miners using correct
clocks are excluded** (row 8 becomes universal), and the chain is captured until
real time catches up.

Bounded under all packages, because the future-drift bound limits the rate to
`drift` per block relative to *validators'* clocks — honest validators simply
will not accept blocks stamped beyond `now + 30 min`, so the median cannot
outrun real time by more than the tolerance. **This is the reason a purely
clock-free rule set is not viable**, and it is why no surveyed chain ships one.

## Package ranking

| Rank | Package | Rationale |
|---|---|---|
| **1** | **C** | The only package that closes rows 1–3 outright and bounds row 10. Its added cost over A is implementation complexity and a genesis-timing constraint, not new attack surface — its validity rules are identical to A's. |
| 2 | A | Closes nothing outright but bounds the severe rows, is well understood, and has the lowest risk of specification error. Leaves Bitcoin's time-warp residue and is fully exposed at row 10. |
| 3 | B | Bounds the same rows as A but at an unacceptable operational cost (26–37% honest rejection) and makes rows 6 and 7 materially worse. **Not recommended under any weighting.** |
| — | Current | Rows 1–3 fully open. Not a viable mainnet position. |

## What no package fixes

- **Row 5** is not fixable in consensus. It is an operational control.
- **Row 8** is *introduced* by every package and can only be mitigated with
  diagnostics, not eliminated.
- **The ±1-per-window difficulty step** is untouched by all of this. Timestamp
  rules bound the retarget *input*; they do nothing about the 16× granularity
  that Phase 84 found. Both must be fixed, and G-07 remains open regardless of
  which package is chosen.
