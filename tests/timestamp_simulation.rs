//! Phase 84A — timestamp consensus simulation.
//!
//! **This is analysis code, not a proposed implementation.** Every rule below
//! is a *model* of a candidate package, written locally in this file. Nothing
//! here is wired into consensus, and nothing in `src/` was changed. The models
//! exist so the numbers in `docs/Timestamp-Launch-Simulation.md` come from
//! execution rather than from assertion.
//!
//! The only production items used are the legacy window-retarget schedule
//! constants, so the simulation is anchored to the target interval and window
//! it was written against. They are not live mainnet consensus: legacy
//! `Network::Mainnet` values are retired, and mainnet uses the frozen economic
//! consensus path.
//!
//! Deliberately self-contained: a deterministic PRNG, an exponential
//! inter-arrival model, and per-miner clock offsets. No wall clock is read, so
//! results are reproducible.

/// The legacy target block interval this historical analysis models.
const LEGACY_TARGET_BLOCK_TIME_SECS: u64 = veltris::types::TARGET_BLOCK_TIME_SECS;

/// The legacy retarget window this historical analysis models.
const LEGACY_DIFFICULTY_WINDOW: u64 = veltris::types::DIFFICULTY_WINDOW;

// ---------------------------------------------------------------------------
// Deterministic model primitives
// ---------------------------------------------------------------------------

/// Deterministic LCG. A real PRNG is not needed; reproducibility is.
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }

    /// Uniform in (0, 1).
    fn unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64 + 1.0) / ((1u64 << 53) as f64 + 1.0)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

/// Block inter-arrival time for a Poisson process with mean `target`.
/// Proof-of-work block discovery is exponentially distributed; using a fixed
/// interval would understate how often honest timestamps are far apart.
fn interval(rng: &mut Rng, target: f64) -> f64 {
    -target * rng.unit().ln()
}

/// Median of the last `n` block timestamps (Bitcoin's median-time-past).
fn mtp(chain: &[u64], n: usize) -> u64 {
    let start = chain.len().saturating_sub(n);
    let mut window: Vec<u64> = chain[start..].to_vec();
    window.sort_unstable();
    window[window.len() / 2]
}

// ---------------------------------------------------------------------------
// Candidate rule packages (models)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Package {
    /// A: MTP(11) strict lower bound, 30-minute wall-clock future drift.
    A,
    /// B: strictly greater than the previous block, 15-minute future drift.
    B,
    /// C: A's validity rules, plus MTP retarget endpoints and a clamped span.
    /// The validity surface is identical to A; C differs in how the retarget
    /// *consumes* timestamps.
    C,
}

impl Package {
    fn future_drift_secs(self) -> u64 {
        match self {
            Package::A | Package::C => 30 * 60,
            Package::B => 15 * 60,
        }
    }

    /// Would a validator whose own clock reads `now` accept `ts` on `chain`?
    fn accepts(self, chain: &[u64], ts: u64, now: u64) -> bool {
        let lower_ok = match self {
            Package::A | Package::C => ts > mtp(chain, 11),
            Package::B => ts > *chain.last().unwrap(),
        };
        lower_ok && ts <= now.saturating_add(self.future_drift_secs())
    }
}

/// The current rule: everything is accepted.
fn current_accepts(_chain: &[u64], _ts: u64, _now: u64) -> bool {
    true
}

// ---------------------------------------------------------------------------
// Honest-network simulation
// ---------------------------------------------------------------------------

struct Scenario {
    miners: usize,
    /// Maximum absolute per-miner clock offset, seconds.
    max_skew: i64,
    /// Propagation delay applied to the validator's view, seconds.
    propagation: u64,
    blocks: usize,
}

/// Fraction of honest blocks a validator would reject. Each miner holds a fixed
/// clock offset; the validator holds offset zero and sees the block after
/// `propagation` seconds, which *helps* a future-drift bound (real time has
/// advanced) and is therefore modelled explicitly rather than assumed away.
fn honest_rejection_rate(pkg: Option<Package>, sc: &Scenario, target: f64, seed: u64) -> f64 {
    let mut rng = Rng(seed);
    let offsets: Vec<i64> = (0..sc.miners)
        .map(|_| {
            if sc.max_skew == 0 {
                0
            } else {
                (rng.unit() * 2.0 * sc.max_skew as f64) as i64 - sc.max_skew
            }
        })
        .collect();

    let genesis = 1_800_000_000u64;
    let mut chain = vec![genesis];
    let mut true_time = genesis as f64;
    let mut rejected = 0usize;

    for _ in 0..sc.blocks {
        true_time += interval(&mut rng, target);
        let miner = rng.below(sc.miners);
        let stamped = (true_time as i64 + offsets[miner]).max(0) as u64;
        let validator_now = true_time as u64 + sc.propagation;

        let ok = match pkg {
            Some(p) => p.accepts(&chain, stamped, validator_now),
            None => current_accepts(&chain, stamped, validator_now),
        };
        if ok {
            chain.push(stamped);
        } else {
            rejected += 1;
            // A rejected block is simply not extended onto; the honest miner
            // retries. True time has already advanced, which is the cost.
        }
    }
    rejected as f64 / sc.blocks as f64
}

// ---------------------------------------------------------------------------
// Manipulation simulation
// ---------------------------------------------------------------------------

/// Which way the attacker pushes the retarget input.
#[derive(Clone, Copy)]
enum Push {
    /// Stamp as late as permitted: the retarget is told blocks were slow, so
    /// difficulty falls.
    Forward,
    /// Stamp as early as permitted: difficulty rises, stalling competitors.
    Backward,
}

/// How far a miner can drag the retarget's measured span away from truth.
///
/// Returns `measured_span / true_span` for one difficulty window. The attack
/// requires mining the block at the window boundary — that is the block whose
/// timestamp the retarget reads — so this models the **worst case in which the
/// attacker does mine it**. The opportunity arises with probability equal to
/// the attacker's hashrate share per window, which is reported separately
/// rather than averaged into the ratio (averaging would understate a threat
/// that is fully available whenever it occurs).
fn span_manipulation(pkg: Option<Package>, push: Push, window: u64, target: f64) -> f64 {
    let mut rng = Rng(0xC0FFEE);
    let genesis = 1_800_000_000u64;
    let mut chain = vec![genesis];
    let mut true_time = genesis as f64;

    // Honest miners fill the window truthfully...
    for _ in 0..window - 1 {
        true_time += interval(&mut rng, target);
        chain.push(true_time as u64);
    }
    // ...then the attacker mines the boundary block and stamps it extremally.
    true_time += interval(&mut rng, target);
    let now = true_time as u64;
    let stamped = match (pkg, push) {
        // Today there is no bound in either direction.
        (None, Push::Forward) => u64::MAX / 2,
        (None, Push::Backward) => 0,
        (Some(p), Push::Forward) => now + p.future_drift_secs(),
        // The lower bound is the tightest value the package still accepts.
        (Some(p), Push::Backward) => match p {
            Package::A | Package::C => mtp(&chain, 11) + 1,
            Package::B => *chain.last().unwrap() + 1,
        },
    };
    chain.push(stamped);

    let true_span = true_time - genesis as f64;
    let measured = match pkg {
        // C reads MTP at both ends instead of the raw endpoints, so a single
        // block cannot move either endpoint.
        Some(Package::C) => {
            let hi = mtp(&chain, 11) as f64;
            let lo = mtp(&chain[..12.min(chain.len())], 11) as f64;
            (hi - lo).max(0.0)
        }
        _ => (*chain.last().unwrap() as f64 - genesis as f64).max(0.0),
    };
    measured / true_span
}

/// Package C additionally clamps the span the retarget consumes into
/// `[W*T/4, 4*W*T]`, bounding the difficulty response regardless of what the
/// permitted timestamps say.
fn clamped_span(span: f64, window: u64, target: f64) -> f64 {
    let nominal = window as f64 * target;
    span.clamp(nominal / 4.0, nominal * 4.0)
}

// ---------------------------------------------------------------------------
// Tests / reported measurements
// ---------------------------------------------------------------------------

/// Honest blocks must not be rejected in normal operation. This is the
/// operational cost of each package, measured rather than assumed.
#[test]
fn honest_rejection_rates_are_measured() {
    let target = LEGACY_TARGET_BLOCK_TIME_SECS as f64;
    let scenarios = [
        ("1 miner,   no skew", 1, 0i64, 0u64),
        ("5 miners,  +/-5 min", 5, 300, 2),
        ("5 miners,  +/-30 min", 5, 1800, 2),
        ("50 miners, +/-5 min", 50, 300, 5),
        ("50 miners, +/-30 min", 50, 1800, 5),
    ];

    println!("\n=== honest rejection rate (legacy target {target}s, 5000 blocks) ===");
    println!(
        "{:<24} {:>10} {:>10} {:>10} {:>10}",
        "scenario", "current", "A", "B", "C"
    );

    for (name, miners, max_skew, propagation) in scenarios {
        let sc = Scenario {
            miners,
            max_skew,
            propagation,
            blocks: 5000,
        };
        let cur = honest_rejection_rate(None, &sc, target, 1);
        let a = honest_rejection_rate(Some(Package::A), &sc, target, 1);
        let b = honest_rejection_rate(Some(Package::B), &sc, target, 1);
        let c = honest_rejection_rate(Some(Package::C), &sc, target, 1);
        println!(
            "{name:<24} {cur:>9.2}% {:>9.2}% {:>9.2}% {:>9.2}%",
            a * 100.0,
            b * 100.0,
            c * 100.0
        );

        // The current rule never rejects, by construction.
        assert_eq!(cur, 0.0);
        // A and C share a validity surface, so they must agree exactly.
        assert_eq!(a, c, "A and C have identical validity rules");
    }

    // At realistic skew, a median-based lower bound costs nothing.
    let tight = Scenario {
        miners: 50,
        max_skew: 300,
        propagation: 5,
        blocks: 5000,
    };
    assert!(
        honest_rejection_rate(Some(Package::A), &tight, target, 1) < 0.01,
        "package A must not reject >1% of honest blocks at +/-5 min skew"
    );
}

/// Strict monotonicity (package B) is materially more fragile than a median
/// lower bound once several miners hold different clocks — the property that
/// separates B from A.
#[test]
fn strict_monotonicity_is_more_fragile_than_median() {
    let target = LEGACY_TARGET_BLOCK_TIME_SECS as f64;
    let sc = Scenario {
        miners: 50,
        max_skew: 300,
        propagation: 5,
        blocks: 5000,
    };
    let a = honest_rejection_rate(Some(Package::A), &sc, target, 1);
    let b = honest_rejection_rate(Some(Package::B), &sc, target, 1);
    println!(
        "\nmedian lower bound {:.2}% vs strict monotonic {:.2}%",
        a * 100.0,
        b * 100.0
    );
    assert!(
        b > a,
        "strict monotonicity should reject at least as often as a median bound"
    );
}

/// The retarget input under each package, as a multiple of the true elapsed
/// time. This is the quantity finding T-1 is about.
#[test]
fn retarget_manipulation_is_bounded_by_the_packages() {
    let target = LEGACY_TARGET_BLOCK_TIME_SECS as f64;
    let window = LEGACY_DIFFICULTY_WINDOW;

    println!(
        "\n=== measured span / true span, attacker mines the boundary block \
         (legacy window {window} blocks, target {target}s) ==="
    );
    println!(
        "{:<12} {:>14} {:>9} {:>9} {:>9}",
        "push", "current", "A", "B", "C"
    );

    for (name, push) in [("forward", Push::Forward), ("backward", Push::Backward)] {
        let cur = span_manipulation(None, push, window, target);
        let a = span_manipulation(Some(Package::A), push, window, target);
        let b = span_manipulation(Some(Package::B), push, window, target);
        let c_raw = span_manipulation(Some(Package::C), push, window, target);
        let c =
            clamped_span(c_raw * window as f64 * target, window, target) / (window as f64 * target);
        println!("{name:<12} {cur:>14.3e} {a:>8.2}x {b:>8.2}x {c:>8.2}x");

        // Today the retarget input is effectively unbounded upward and can be
        // driven to zero downward.
        match push {
            Push::Forward => assert!(cur > 1e6, "current rules leave the input unbounded"),
            Push::Backward => assert!(cur < 0.01, "current rules allow the input to collapse"),
        }

        // Every package confines it to a small multiple of the truth.
        for (pkg, v) in [("A", a), ("B", b), ("C", c)] {
            assert!(
                (0.5..=2.0).contains(&v),
                "package {pkg} failed to bound the retarget input under {name} push: {v}x"
            );
        }
    }

    // The opportunity itself is proportional to hashrate: the attack needs the
    // boundary block, so an attacker with share f gets it f of the time.
    println!("\nboundary-block opportunity per window = attacker hashrate share");
}

/// **Finding TS-2.** Honest rejections under a median-time-past rule come from
/// the *lower* bound, not the future-drift bound — and raising the drift
/// tolerance does not help at all.
///
/// A miner whose clock runs slow stamps below the chain's recent median and is
/// excluded. This is the rule that D-03 recommends precisely *because* it never
/// reads the clock; the simulation shows it still imposes a clock-correctness
/// requirement, enforced by silent exclusion rather than by an explicit bound.
#[test]
fn median_lower_bound_excludes_slow_clocked_miners() {
    let target = LEGACY_TARGET_BLOCK_TIME_SECS as f64;

    println!("\n=== rejection cause decomposition (50 miners, package A rules) ===");
    println!(
        "{:<12} {:>10} {:>12} {:>12}",
        "max skew", "total", "below MTP", "above drift"
    );

    let mut by_skew = Vec::new();
    for max_skew in [300i64, 900, 1800] {
        for tolerance in [1800u64, 7200] {
            let mut rng = Rng(1);
            let offsets: Vec<i64> = (0..50)
                .map(|_| (rng.unit() * 2.0 * max_skew as f64) as i64 - max_skew)
                .collect();
            let genesis = 1_800_000_000u64;
            let mut chain = vec![genesis];
            let mut true_time = genesis as f64;
            let (mut low, mut high) = (0usize, 0usize);
            let blocks = 5000;

            for _ in 0..blocks {
                true_time += interval(&mut rng, target);
                let stamped = (true_time as i64 + offsets[rng.below(50)]).max(0) as u64;
                let now = true_time as u64 + 5;
                let below = stamped <= mtp(&chain, 11);
                let above = stamped > now + tolerance;
                if below {
                    low += 1;
                } else if above {
                    high += 1;
                } else {
                    chain.push(stamped);
                }
            }
            println!(
                "+/-{:>4} min  drift {:>3} min {:>8.2}% {:>11.2}% {:>11.2}%",
                max_skew / 60,
                tolerance / 60,
                (low + high) as f64 / blocks as f64 * 100.0,
                low as f64 / blocks as f64 * 100.0,
                high as f64 / blocks as f64 * 100.0,
            );
            by_skew.push((max_skew, tolerance, low, high));
        }
    }

    // The future-drift bound is never the binding constraint here: miners run
    // fast by at most `max_skew`, and propagation only adds real time.
    for (_, _, _, high) in &by_skew {
        assert_eq!(
            *high, 0,
            "the drift bound should not bind for honest miners"
        );
    }

    // Raising the tolerance 4x changes nothing, because the lower bound binds.
    let tight = by_skew
        .iter()
        .find(|(s, t, _, _)| *s == 1800 && *t == 1800)
        .unwrap();
    let loose = by_skew
        .iter()
        .find(|(s, t, _, _)| *s == 1800 && *t == 7200)
        .unwrap();
    assert_eq!(
        tight.2, loose.2,
        "drift tolerance must not affect lower-bound rejections"
    );

    // Exclusion scales with skew: this is the cost of the clock-free rule.
    let small = by_skew
        .iter()
        .find(|(s, t, _, _)| *s == 300 && *t == 1800)
        .unwrap()
        .2;
    let large = by_skew
        .iter()
        .find(|(s, t, _, _)| *s == 1800 && *t == 1800)
        .unwrap()
        .2;
    assert!(
        large > small * 10,
        "slow-clock exclusion must grow sharply with skew ({small} -> {large})"
    );
}

/// The span clamp in package C bounds the retarget input on both sides even if
/// the timestamps feeding it are adversarial within the permitted envelope.
#[test]
fn the_span_clamp_bounds_both_directions() {
    let target = LEGACY_TARGET_BLOCK_TIME_SECS as f64;
    let window = LEGACY_DIFFICULTY_WINDOW;
    let nominal = window as f64 * target;

    assert_eq!(clamped_span(0.0, window, target), nominal / 4.0);
    assert_eq!(clamped_span(f64::MAX, window, target), nominal * 4.0);
    assert_eq!(clamped_span(nominal, window, target), nominal);

    // A clamped span keeps the *implied* average interval within 4x of target
    // in both directions, so one window can never justify more than the
    // existing +/-1 difficulty step regardless of timestamps.
    for raw in [0.0, nominal / 100.0, nominal, nominal * 1000.0] {
        let avg = clamped_span(raw, window, target) / window as f64;
        assert!(
            (target / 4.0..=target * 4.0).contains(&avg),
            "clamped average interval {avg} escaped the 4x envelope"
        );
    }
}
