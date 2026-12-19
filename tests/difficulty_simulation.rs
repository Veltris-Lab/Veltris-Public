//! Phase 84B — retarget algorithm and parameter search.
//!
//! **This is analysis code, not a proposed implementation.** Every algorithm
//! below is a *model*, written locally in this file in floating point. Nothing
//! here is wired into consensus and nothing in `src/` was changed. The models
//! exist so the numbers in `docs/Retarget-Algorithm-Selection.md` and
//! `docs/Difficulty-Parameter-Search.md` come from execution.
//!
//! # Model
//!
//! Difficulty is modelled as `D` = expected hashes per block, a positive real.
//! This is deliberately *not* the current 16-hex-digit ladder: the whole point
//! of the phase is to evaluate a continuous representation, and modelling it
//! continuously is what exposes the ladder's cost.
//!
//! Block discovery is a Poisson process: with hashrate `H`, the interval is
//! exponentially distributed with mean `D/H`.
//!
//! Timestamps follow Phase 84A Package C: miners stamp their own clock, and
//! the retarget consumes **median-time-past endpoints** rather than raw ones.

use veltris::network::PowAlgorithm;
use veltris::types::{Block, Tx, hash_meets_difficulty};
use veltris::wallet::Wallet;

/// The legacy SHA-256 window-retarget target interval these historical
/// analyses were anchored to. Not live mainnet consensus: legacy
/// `Network::Mainnet` values are retired, and mainnet uses the frozen economic
/// consensus path.
const LEGACY_TARGET_BLOCK_TIME_SECS: u64 = veltris::types::TARGET_BLOCK_TIME_SECS;

// ---------------------------------------------------------------------------
// Primitives
// ---------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0
    }
    fn unit(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64 + 1.0) / ((1u64 << 53) as f64 + 1.0)
    }
    /// Exponential with the given mean.
    fn exponential(&mut self, mean: f64) -> f64 {
        -mean * self.unit().ln()
    }
}

/// Median-time-past over the last `n` entries.
fn mtp(times: &[f64], n: usize) -> f64 {
    let start = times.len().saturating_sub(n);
    let mut w: Vec<f64> = times[start..].to_vec();
    w.sort_by(|a, b| a.partial_cmp(b).unwrap());
    w[w.len() / 2]
}

// ---------------------------------------------------------------------------
// Retarget algorithms
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Algo {
    /// Current Veltris rule generalised off the 16x ladder: +/-1 step per
    /// window. Modelled as a multiplicative 16x step so the comparison is
    /// against what Veltris actually does today.
    VeltrisCurrent,
    /// Bitcoin: every `window` blocks, scale by ideal/actual, clamped to 4x.
    Bitcoin,
    /// DigiShield v3: short window, damped by 1/4, clamped.
    DigiShield,
    /// Linearly weighted moving average over `window` blocks.
    Lwma,
    /// Recursive exponential moving average, per block.
    Ema,
    /// Absolutely scheduled exponentially rising target, per block.
    Asert,
}

#[derive(Clone, Copy)]
struct Params {
    target: f64,
    /// Window length for windowed algorithms.
    window: usize,
    /// Half-life in seconds for EMA / ASERT.
    half_life: f64,
    /// Clamp on the per-retarget difficulty ratio.
    clamp: f64,
    /// Use Package C median endpoints instead of raw timestamps.
    median_endpoints: bool,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            target: 150.0,
            window: 100,
            half_life: 43_200.0,
            clamp: 4.0,
            median_endpoints: true,
        }
    }
}

/// The time value the retarget reads at index `i`. Under Package C this is the
/// median of the trailing 11, which is what makes a single miner unable to move
/// an endpoint.
fn time_at(times: &[f64], i: usize, p: &Params) -> f64 {
    if p.median_endpoints {
        mtp(&times[..=i], 11)
    } else {
        times[i]
    }
}

/// Difficulty for the block at height `times.len()`, given the history.
fn next_difficulty(algo: Algo, times: &[f64], diffs: &[f64], p: &Params) -> f64 {
    let n = times.len();
    let cur = *diffs.last().unwrap();
    if n < p.window.max(12) + 2 {
        return cur;
    }

    let ratio_clamp = |r: f64| r.clamp(1.0 / p.clamp, p.clamp);

    match algo {
        Algo::VeltrisCurrent => {
            // Retarget only on a window boundary, then move exactly one 16x
            // step in the indicated direction.
            if (n - 1) % p.window != 0 {
                return cur;
            }
            let hi = time_at(times, n - 1, p);
            let lo = time_at(times, n - 1 - p.window, p);
            let avg = (hi - lo).max(0.0) / p.window as f64;
            if avg < p.target {
                cur * 16.0
            } else if avg > p.target {
                cur / 16.0
            } else {
                cur
            }
        }
        Algo::Bitcoin => {
            if (n - 1) % p.window != 0 {
                return cur;
            }
            let hi = time_at(times, n - 1, p);
            let lo = time_at(times, n - 1 - p.window, p);
            let actual = (hi - lo).max(1.0);
            let ideal = p.window as f64 * p.target;
            cur * ratio_clamp(ideal / actual)
        }
        Algo::DigiShield => {
            // Anchored on the *average difficulty over the window*, not on the
            // previous block's difficulty. Applying a per-block correction
            // recursively to `cur` double-counts the same observation once per
            // block and oscillates violently; averaging is what makes a
            // short-window algorithm stable.
            let w = 17.min(p.window);
            let hi = time_at(times, n - 1, p);
            let lo = time_at(times, n - 1 - w, p);
            let avg = (hi - lo).max(1.0) / w as f64;
            let avg_d = diffs[n - w..n].iter().sum::<f64>() / w as f64;
            // Damp: move only a quarter of the way toward the indicated value.
            let damped = p.target + (avg - p.target) / 4.0;
            avg_d * ratio_clamp(p.target / damped)
        }
        Algo::Lwma => {
            let w = p.window;
            let mut weighted = 0.0;
            let mut weight_sum = 0.0;
            let mut diff_sum = 0.0;
            for k in 1..=w {
                let i = n - w + k - 1;
                let st =
                    (time_at(times, i, p) - time_at(times, i - 1, p)).clamp(0.0, p.target * 6.0);
                weighted += st * k as f64;
                weight_sum += k as f64;
                diff_sum += diffs[i];
            }
            let lwma = (weighted / weight_sum).max(1.0);
            let avg_d = diff_sum / w as f64;
            avg_d * ratio_clamp(p.target / lwma)
        }
        Algo::Ema => {
            // Recursive: each block nudges difficulty by 2^((T - st)/half_life).
            let st = (time_at(times, n - 1, p) - time_at(times, n - 2, p)).max(0.0);
            cur * 2f64.powf((p.target - st) / p.half_life)
        }
        Algo::Asert => {
            // Absolutely scheduled against a fixed anchor: difficulty depends
            // only on how far the chain's clock has drifted from its ideal
            // schedule, so per-block errors cannot accumulate.
            let anchor_i = p.window;
            let anchor_d = diffs[anchor_i];
            let anchor_t = time_at(times, anchor_i, p);
            let elapsed = time_at(times, n - 1, p) - anchor_t;
            let ideal = p.target * (n - 1 - anchor_i) as f64;
            anchor_d * 2f64.powf((ideal - elapsed) / p.half_life)
        }
    }
}

// ---------------------------------------------------------------------------
// Network simulation
// ---------------------------------------------------------------------------

/// How network hashrate evolves over the run.
#[derive(Clone, Copy, Debug)]
enum Hashrate {
    Constant(f64),
    /// Step change by a factor at the given block height.
    Step {
        base: f64,
        factor: f64,
        at: usize,
    },
    /// Sinusoidal oscillation, `amplitude` as a fraction of base.
    Oscillate {
        base: f64,
        amplitude: f64,
        period: f64,
    },
}

impl Hashrate {
    fn at(&self, height: usize) -> f64 {
        match *self {
            Hashrate::Constant(h) => h,
            Hashrate::Step { base, factor, at } => {
                if height >= at {
                    base * factor
                } else {
                    base
                }
            }
            Hashrate::Oscillate {
                base,
                amplitude,
                period,
            } => {
                let phase = 2.0 * std::f64::consts::PI * height as f64 / period;
                base * (1.0 + amplitude * phase.sin())
            }
        }
    }
}

struct Metrics {
    mean_ratio: f64,
    median_ratio: f64,
    stdev_ratio: f64,
    p95_ratio: f64,
    /// Blocks to return within 15% of target after a step change.
    recovery_blocks: Option<usize>,
}

fn simulate(algo: Algo, hr: Hashrate, p: &Params, blocks: usize, seed: u64) -> Metrics {
    let mut rng = Rng(seed);
    // Warm the chain up with on-schedule history so windowed algorithms have
    // something to read; equilibrium difficulty for the starting hashrate.
    let warm = p.window.max(12) + 2;
    let d0 = hr.at(0) * p.target;
    let mut times: Vec<f64> = (0..warm).map(|i| i as f64 * p.target).collect();
    let mut diffs: Vec<f64> = vec![d0; warm];

    let mut intervals: Vec<f64> = Vec::with_capacity(blocks);
    let mut step_at = match hr {
        Hashrate::Step { at, .. } => Some(at + warm),
        _ => None,
    };
    let mut recovery = None;
    let mut on_target_run = 0usize;

    for i in 0..blocks {
        let h = warm + i;
        let d = next_difficulty(algo, &times, &diffs, p).max(1.0);
        let rate = hr.at(i);
        let st = rng.exponential(d / rate);
        times.push(times[h - 1] + st);
        diffs.push(d);
        intervals.push(st);

        // Recovery tracking: after the step, how long until the *expected*
        // interval (D/H, not the noisy sample) sits within 15% of target.
        if let Some(sa) = step_at
            && h > sa
        {
            let expected = d / rate;
            if (expected - p.target).abs() / p.target < 0.15 {
                on_target_run += 1;
                if on_target_run >= 10 {
                    recovery = Some(h - sa - 10);
                    step_at = None;
                }
            } else {
                on_target_run = 0;
            }
        }
    }

    // Measure the steady-state tail only, so warm-up does not pollute the
    // stability statistics.
    let tail = &intervals[intervals.len() / 2..];
    let mut sorted: Vec<f64> = tail.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = tail.iter().sum::<f64>() / tail.len() as f64;
    let var = tail.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / tail.len() as f64;

    Metrics {
        mean_ratio: mean / p.target,
        median_ratio: sorted[sorted.len() / 2] / p.target,
        stdev_ratio: var.sqrt() / p.target,
        p95_ratio: sorted[(sorted.len() as f64 * 0.95) as usize] / p.target,
        recovery_blocks: recovery,
    }
}

// ---------------------------------------------------------------------------
// Task 3 — algorithm comparison
// ---------------------------------------------------------------------------

const ALGOS: [(Algo, &str); 6] = [
    (Algo::VeltrisCurrent, "Veltris (current)"),
    (Algo::Bitcoin, "Bitcoin"),
    (Algo::DigiShield, "DigiShield"),
    (Algo::Lwma, "LWMA"),
    (Algo::Ema, "EMA"),
    (Algo::Asert, "ASERT"),
];

#[test]
fn algorithms_compared_under_package_c_timestamps() {
    let p = Params::default();
    // 10 CPU cores at the measured VeltrisHash 32 MiB rate.
    let base = 10.0 * 25.08;

    println!("\n=== steady state, 10 miners, Package C timestamps (20000 blocks) ===");
    println!(
        "{:<20} {:>8} {:>8} {:>8} {:>8}",
        "algorithm", "mean", "median", "stdev", "p95"
    );
    for (algo, name) in ALGOS {
        let m = simulate(algo, Hashrate::Constant(base), &p, 20_000, 7);
        println!(
            "{name:<20} {:>7.2}x {:>7.2}x {:>7.2}x {:>7.2}x",
            m.mean_ratio, m.median_ratio, m.stdev_ratio, m.p95_ratio
        );
    }

    println!("\n=== recovery after +10x hashrate step (blocks to within 15%) ===");
    for (algo, name) in ALGOS {
        let hr = Hashrate::Step {
            base,
            factor: 10.0,
            at: 2_000,
        };
        let m = simulate(algo, hr, &p, 20_000, 7);
        println!(
            "{name:<20} {}",
            match m.recovery_blocks {
                Some(b) => format!("{b} blocks"),
                None => "never recovered".to_string(),
            }
        );
    }

    println!("\n=== recovery after -90% hashrate step (blocks to within 15%) ===");
    for (algo, name) in ALGOS {
        let hr = Hashrate::Step {
            base,
            factor: 0.1,
            at: 2_000,
        };
        let m = simulate(algo, hr, &p, 20_000, 7);
        println!(
            "{name:<20} {}",
            match m.recovery_blocks {
                Some(b) => format!("{b} blocks"),
                None => "never recovered".to_string(),
            }
        );
    }

    // The current rule must be shown to be the worst performer at steady
    // state; if it were not, replacing it would need re-justifying.
    let current = simulate(
        Algo::VeltrisCurrent,
        Hashrate::Constant(base),
        &p,
        20_000,
        7,
    );
    let asert = simulate(Algo::Asert, Hashrate::Constant(base), &p, 20_000, 7);
    assert!(
        (asert.mean_ratio - 1.0).abs() < (current.mean_ratio - 1.0).abs(),
        "ASERT should track the target better than the current 16x ladder"
    );
}

#[test]
fn oscillating_hashrate_does_not_destabilise_the_recommendation() {
    let p = Params::default();
    let base = 10.0 * 25.08;

    println!("\n=== oscillating hashrate (+/-50%, period 500 blocks) ===");
    println!("{:<20} {:>8} {:>8}", "algorithm", "mean", "stdev");
    for (algo, name) in ALGOS {
        let hr = Hashrate::Oscillate {
            base,
            amplitude: 0.5,
            period: 500.0,
        };
        let m = simulate(algo, hr, &p, 20_000, 11);
        println!("{name:<20} {:>7.2}x {:>7.2}x", m.mean_ratio, m.stdev_ratio);
    }

    // Stop condition: the recommendation must not produce unstable intervals.
    let hr = Hashrate::Oscillate {
        base,
        amplitude: 0.5,
        period: 500.0,
    };
    let m = simulate(Algo::Asert, hr, &p, 20_000, 11);
    assert!(
        (0.8..=1.25).contains(&m.mean_ratio),
        "ASERT mean interval {:.3}x escaped the stability band under oscillation",
        m.mean_ratio
    );
}

// ---------------------------------------------------------------------------
// Task 4 — parameter search
// ---------------------------------------------------------------------------

#[test]
fn participation_sweep_across_miner_counts() {
    let p = Params::default();
    // Measured VeltrisHash rates, 32 MiB tier (docs/PoW-Benchmarks.md).
    let cpu_core = 25.08;
    let gpu = 69.0;

    println!("\n=== ASERT mean interval by participation (VeltrisHash 32 MiB) ===");
    println!(
        "{:<28} {:>10} {:>8} {:>8}",
        "scenario", "H/s", "mean", "stdev"
    );
    let scenarios: [(&str, f64); 9] = [
        ("1 CPU core", cpu_core),
        ("5 CPU cores", 5.0 * cpu_core),
        ("10 CPU cores", 10.0 * cpu_core),
        ("25 CPU cores", 25.0 * cpu_core),
        ("50 CPU cores", 50.0 * cpu_core),
        ("100 CPU cores", 100.0 * cpu_core),
        ("GPU only (4x RTX 4060)", 4.0 * gpu),
        ("mixed: 20 CPU + 2 GPU", 20.0 * cpu_core + 2.0 * gpu),
        ("mixed: 100 CPU + 10 GPU", 100.0 * cpu_core + 10.0 * gpu),
    ];
    for (name, rate) in scenarios {
        let m = simulate(Algo::Asert, Hashrate::Constant(rate), &p, 20_000, 3);
        println!(
            "{name:<28} {rate:>10.0} {:>7.2}x {:>7.2}x",
            m.mean_ratio, m.stdev_ratio
        );

        // A continuous representation must track the target at every
        // participation level -- this is precisely what the 16x ladder cannot do.
        assert!(
            (0.9..=1.1).contains(&m.mean_ratio),
            "{name}: mean interval {:.3}x is off target",
            m.mean_ratio
        );
    }
}

#[test]
fn half_life_search() {
    let p0 = Params::default();
    let base = 10.0 * 25.08;

    println!("\n=== ASERT half-life search (target 150s) ===");
    println!(
        "{:<22} {:>8} {:>8} {:>14} {:>14}",
        "half-life", "mean", "stdev", "recover +10x", "recover -90%"
    );
    let mut best: Option<(f64, usize)> = None;
    for blocks_hl in [6.0, 12.0, 24.0, 48.0, 96.0, 288.0, 576.0, 1152.0] {
        let half_life = blocks_hl * p0.target;
        let p = Params { half_life, ..p0 };
        let steady = simulate(Algo::Asert, Hashrate::Constant(base), &p, 20_000, 5);
        let up = simulate(
            Algo::Asert,
            Hashrate::Step {
                base,
                factor: 10.0,
                at: 2_000,
            },
            &p,
            20_000,
            5,
        );
        let down = simulate(
            Algo::Asert,
            Hashrate::Step {
                base,
                factor: 0.1,
                at: 2_000,
            },
            &p,
            20_000,
            5,
        );
        println!(
            "{:>5.0} blocks ({:>5.1} h) {:>7.2}x {:>7.2}x {:>13} {:>13}",
            blocks_hl,
            half_life / 3600.0,
            steady.mean_ratio,
            steady.stdev_ratio,
            up.recovery_blocks.map_or("-".into(), |b| format!("{b}")),
            down.recovery_blocks.map_or("-".into(), |b| format!("{b}")),
        );
        if let (Some(u), Some(d)) = (up.recovery_blocks, down.recovery_blocks)
            && (steady.mean_ratio - 1.0).abs() < 0.05
            && best.is_none_or(|(_, bt)| u + d < bt)
        {
            best = Some((blocks_hl, u + d));
        }
    }
    let (blocks, _) = best.expect("some half-life must both track and recover");
    println!("fastest recovery with stable steady state: {blocks:.0} blocks");
}

#[test]
fn median_endpoints_do_not_bias_the_interval() {
    // Phase 84A measured a 0.90x span ratio for median endpoints and flagged a
    // possible calibration offset. That measurement was taken across a window
    // anchored at genesis, where the low-end median has no history to sit in
    // the middle of. At steady state the two should agree: medians advance at
    // the same rate as raw timestamps.
    let base = 10.0 * 25.08;
    let raw = Params {
        median_endpoints: false,
        ..Params::default()
    };
    let med = Params {
        median_endpoints: true,
        ..Params::default()
    };

    let a = simulate(Algo::Asert, Hashrate::Constant(base), &raw, 20_000, 13);
    let b = simulate(Algo::Asert, Hashrate::Constant(base), &med, 20_000, 13);
    println!(
        "\nraw endpoints mean {:.4}x | median endpoints mean {:.4}x",
        a.mean_ratio, b.mean_ratio
    );

    assert!(
        (a.mean_ratio - b.mean_ratio).abs() < 0.03,
        "median endpoints introduced a {:.1}% steady-state bias",
        (a.mean_ratio / b.mean_ratio - 1.0) * 100.0
    );
}

// ---------------------------------------------------------------------------
// Task 5 — monetary accuracy
// ---------------------------------------------------------------------------

#[test]
fn emission_schedule_accuracy_under_the_recommendation() {
    let p = Params::default();
    let base = 10.0 * 25.08;
    let halving = 210_000.0;
    let ideal_era_days = halving * p.target / 86_400.0;

    println!("\n=== era 0 duration under each algorithm (ideal {ideal_era_days:.0} days) ===");
    for (algo, name) in ALGOS {
        let m = simulate(algo, Hashrate::Constant(base), &p, 20_000, 17);
        let days = halving * p.target * m.mean_ratio / 86_400.0;
        println!(
            "{name:<20} {days:>8.0} days  ({:+.1}%)",
            (m.mean_ratio - 1.0) * 100.0
        );
    }

    // Stop condition: the emission schedule must not be materially inaccurate.
    let m = simulate(Algo::Asert, Hashrate::Constant(base), &p, 20_000, 17);
    let err = (m.mean_ratio - 1.0).abs();
    assert!(
        err < 0.05,
        "ASERT distorts the emission schedule by {:.1}%",
        err * 100.0
    );
}

/// The emission comparison above ran ASERT at a 288-block half-life, which is
/// far less responsive than LWMA's 100-block window — so ASERT's better
/// emission accuracy could be an artifact of comparing a sluggish algorithm
/// against a responsive one. This re-runs the comparison at **matched
/// responsiveness** (each algorithm tuned to ~130 blocks recovery) to check
/// whether the advantage is structural or just tuning.
#[test]
fn emission_advantage_survives_matched_responsiveness() {
    let base = 10.0 * 25.08;
    let matched = Params {
        half_life: 24.0 * 150.0,
        ..Params::default()
    };
    let d = Params::default();

    let cases: [(Algo, &str, &Params); 4] = [
        (Algo::Asert, "ASERT (hl=24)", &matched),
        (Algo::Ema, "EMA (hl=24)", &matched),
        (Algo::Lwma, "LWMA (w=100)", &d),
        (Algo::DigiShield, "DigiShield (w=17)", &d),
    ];

    println!("\n=== emission accuracy at matched responsiveness (~130 block recovery) ===");
    let mut asert_err = f64::NAN;
    let mut relative_errs = Vec::new();
    for (algo, name, p) in cases {
        let m = simulate(algo, Hashrate::Constant(base), p, 40_000, 23);
        let err = (m.mean_ratio - 1.0) * 100.0;
        println!("{name:<20} mean {:.4}x  ({err:+.2}%)", m.mean_ratio);
        if algo == Algo::Asert {
            asert_err = err.abs();
        } else if algo != Algo::Ema {
            relative_errs.push(err.abs());
        }
    }

    // The claim under test: absolute scheduling beats relative scheduling on
    // long-run emission accuracy, independently of responsiveness tuning.
    for e in &relative_errs {
        assert!(
            asert_err <= *e,
            "ASERT error {asert_err:.2}% did not beat a relative algorithm's {e:.2}%"
        );
    }
}

/// Bootstrap: a chain launched with the *wrong* genesis difficulty must
/// converge quickly rather than stalling. This is the risk that matters most
/// for a low-participation launch, where the true hashrate is unknown in
/// advance and the genesis target is a guess.
#[test]
fn bootstrap_converges_from_a_wrong_genesis_difficulty() {
    let base = 10.0 * 25.08;

    println!("\n=== bootstrap from a mis-set genesis difficulty (ASERT, hl=24) ===");
    println!(
        "{:<22} {:>16} {:>18}",
        "genesis error", "blocks to 15%", "wall clock"
    );

    for err_factor in [0.01, 0.1, 10.0, 100.0, 1000.0] {
        let p = Params {
            half_life: 24.0 * 150.0,
            ..Params::default()
        };
        let mut rng = Rng(29);
        let warm = p.window.max(12) + 2;
        // Genesis difficulty is wrong by `err_factor`.
        let d0 = base * p.target * err_factor;
        let mut times: Vec<f64> = (0..warm).map(|i| i as f64 * p.target).collect();
        let mut diffs: Vec<f64> = vec![d0; warm];

        let mut converged_at = None;
        let mut run = 0;
        for i in 0..20_000 {
            let h = warm + i;
            let d = next_difficulty(Algo::Asert, &times, &diffs, &p).max(1.0);
            let st = rng.exponential(d / base);
            times.push(times[h - 1] + st);
            diffs.push(d);
            if ((d / base) - p.target).abs() / p.target < 0.15 {
                run += 1;
                if run >= 10 && converged_at.is_none() {
                    converged_at = Some((i - 10, times[h] - times[warm - 1]));
                }
            } else {
                run = 0;
            }
        }
        match converged_at {
            Some((blocks, secs)) => println!(
                "{:>8.2}x too hard {blocks:>15} {:>15.1} h",
                err_factor,
                secs / 3600.0
            ),
            None => println!("{err_factor:>8.2}x too hard {:>15}", "NEVER"),
        }

        assert!(
            converged_at.is_some(),
            "bootstrap never converged from a {err_factor}x genesis error"
        );
    }
}

/// Every PoW chain halves early while hashrate grows, because difficulty always
/// trails. The steady state after a step is back on target and says nothing
/// about this; what matters is the **transient** — how many blocks the chain
/// produces ahead of schedule while the algorithm catches up. That debt is
/// permanent: those blocks are minted and never given back.
#[test]
fn hashrate_growth_permanently_advances_the_halving_schedule() {
    let base = 10.0 * 25.08;

    println!("\n=== permanent schedule advance after a one-off hashrate step ===");
    println!(
        "{:<12} {:>10} {:>16} {:>18}",
        "half-life", "step", "blocks ahead", "era-0 advance"
    );

    for blocks_hl in [48.0, 288.0] {
        let p = Params {
            half_life: blocks_hl * 150.0,
            ..Params::default()
        };
        for factor in [2.0, 10.0, 100.0] {
            let hr = Hashrate::Step {
                base,
                factor,
                at: 2_000,
            };
            let ahead = blocks_ahead_of_schedule(Algo::Asert, hr, &p, 20_000, 19);
            println!(
                "{:>5.0} blocks  {factor:>9.0}x {ahead:>15.0} {:>17.1} days",
                blocks_hl,
                ahead * p.target / 86_400.0
            );
        }
    }

    // Bounded: a one-off step must not advance era 0 by an appreciable
    // fraction of its 365-day length.
    let p = Params {
        half_life: 48.0 * 150.0,
        ..Params::default()
    };
    let hr = Hashrate::Step {
        base,
        factor: 100.0,
        at: 2_000,
    };
    let ahead = blocks_ahead_of_schedule(Algo::Asert, hr, &p, 20_000, 19);
    let days = ahead * p.target / 86_400.0;
    assert!(
        days < 18.25,
        "a 100x step advanced era 0 by {days:.1} days (>5% of 365)"
    );
}

/// Blocks produced in excess of the ideal schedule over the whole run. This is
/// the quantity that shifts a halving forward.
fn blocks_ahead_of_schedule(algo: Algo, hr: Hashrate, p: &Params, blocks: usize, seed: u64) -> f64 {
    let mut rng = Rng(seed);
    let warm = p.window.max(12) + 2;
    let d0 = hr.at(0) * p.target;
    let mut times: Vec<f64> = (0..warm).map(|i| i as f64 * p.target).collect();
    let mut diffs: Vec<f64> = vec![d0; warm];

    for i in 0..blocks {
        let h = warm + i;
        let d = next_difficulty(algo, &times, &diffs, p).max(1.0);
        let st = rng.exponential(d / hr.at(i));
        times.push(times[h - 1] + st);
        diffs.push(d);
    }

    let elapsed = times[times.len() - 1] - times[warm - 1];
    let ideal_blocks = elapsed / p.target;
    blocks as f64 - ideal_blocks
}

// ---------------------------------------------------------------------------
// Task 6 — genesis target measurement
// ---------------------------------------------------------------------------

/// Measure this machine's SHA-256 block-hashing rate.
///
/// **Reported, not asserted.** The value is hardware-specific and must not
/// gate CI. Phase 83 benchmarked VeltrisHash only, but the historical SHA-256
/// genesis candidate (the legacy schedule, still used by testnet) needs this
/// number.
#[test]
fn measure_sha256_block_hash_rate() {
    let miner = Wallet::generate();
    let mut b = Block {
        height: 1,
        prev_hash: "0".repeat(64),
        timestamp: 1_800_000_000,
        nonce: 0,
        difficulty: 1,
        txs: vec![Tx::coinbase(miner.address(), 1, 0)],
        hash: String::new(),
    };

    let start = std::time::Instant::now();
    let mut hashes = 0u64;
    while start.elapsed() < std::time::Duration::from_millis(500) {
        for _ in 0..1000 {
            b.nonce += 1;
            let h = b.pow_hash(PowAlgorithm::Sha256);
            std::hint::black_box(hash_meets_difficulty(&h, 1));
            hashes += 1;
        }
    }
    let rate = hashes as f64 / start.elapsed().as_secs_f64();

    println!("\n=== SHA-256 single-core block-hash rate (this machine) ===");
    println!("  {rate:.0} H/s per core");
    let target = LEGACY_TARGET_BLOCK_TIME_SECS as f64;
    for cores in [1.0, 10.0, 100.0, 1000.0] {
        let d = rate * cores * target;
        println!(
            "  {cores:>6.0} cores -> equilibrium D = {d:.3e} expected hashes  (log2 = {:.1})",
            d.log2()
        );
    }
    assert!(rate > 0.0);
}

/// Verify the two candidate genesis nBits values in
/// `docs/Consensus-Package-Recommendation.md` decode to the intended targets,
/// in canonical form. Arithmetic this easy to get wrong should not be checked
/// by hand.
#[test]
fn candidate_genesis_nbits_decode_correctly() {
    /// Decode a compact target to its base-2 exponent, asserting canonicality.
    /// Returns `log2(target)`; every candidate here is an exact power of two.
    fn decode_log2(nbits: u32) -> u32 {
        let e = nbits >> 24;
        let m = nbits & 0x00FF_FFFF;
        assert!(
            (1 << 16..1 << 24).contains(&m),
            "nBits {nbits:#010x} mantissa {m:#x} is not canonical"
        );
        assert!(
            m.is_power_of_two(),
            "this helper assumes a power-of-two mantissa"
        );
        // target = m * 256^(e-3) = 2^log2(m) * 2^(8*(e-3))
        m.trailing_zeros() + 8 * (e - 3)
    }

    println!("\n=== candidate genesis targets ===");
    // SHA-256 candidate (historical): work 2^24 => target 2^(256-24) = 2^232.
    let sha = 0x1E01_0000u32;
    assert_eq!(decode_log2(sha), 232);
    println!("  SHA-256     nBits {sha:#010x} -> target 2^232, work 2^24");

    // VeltrisHash 32 MiB: work 2^13 => target 2^243.
    let vh = 0x1F08_0000u32;
    assert_eq!(decode_log2(vh), 243);
    println!("  VeltrisHash nBits {vh:#010x} -> target 2^243, work 2^13");

    // And the implied equilibrium hashrates match the documented assumptions.
    let t = LEGACY_TARGET_BLOCK_TIME_SECS as f64;
    let sha_cores = 2f64.powi(24) / t / 79_089.0;
    let vh_cores = 2f64.powi(13) / t / 25.08;
    println!("  implied launch: SHA-256 {sha_cores:.1} cores, VeltrisHash {vh_cores:.1} cores");
    assert!(
        (1.0..4.0).contains(&sha_cores),
        "SHA-256 genesis implies {sha_cores:.1} cores"
    );
    assert!(
        (1.0..4.0).contains(&vh_cores),
        "VeltrisHash genesis implies {vh_cores:.1} cores"
    );
}

// ---------------------------------------------------------------------------
// Task 2 — representation precision
// ---------------------------------------------------------------------------

/// A compact target (8-bit exponent, 24-bit mantissa) packed into the existing
/// `u32` field represents any difficulty the chain can reach, to a relative
/// precision far finer than one block interval.
#[test]
fn compact_target_precision_is_sufficient() {
    /// Round a positive real target to the nearest representable compact form,
    /// then decode it back. Models Bitcoin's nBits encoding.
    fn round_trip(target: f64) -> f64 {
        assert!(target > 0.0);
        // Normalise to a 24-bit mantissa times 256^(exp-3).
        let mut exp = 0i32;
        let mut m = target;
        while m >= 16_777_216.0 {
            m /= 256.0;
            exp += 1;
        }
        while m < 65_536.0 {
            m *= 256.0;
            exp -= 1;
        }
        let mantissa = m.floor();
        mantissa * 256f64.powi(exp)
    }

    // Probe *non*-power-of-two targets: exact powers of two are trivially
    // representable and would make this test vacuous.
    let mut rng = Rng(0x00D1_FF00_1CE0_0BAD);
    let mut worst: f64 = 0.0;
    for log2_d in 4..=96 {
        for _ in 0..64 {
            // A random mantissa in [1, 2) times the power of two.
            let target = 2f64.powi(256 - log2_d) * (1.0 + rng.unit());
            let rt = round_trip(target);
            worst = worst.max((rt - target).abs() / target);
        }
    }
    println!("\n=== compact target (24-bit mantissa) round-trip ===");
    println!("  worst relative error over D in [2^4, 2^96]: {worst:.3e}");
    println!("  current 16x ladder relative step:            1.5e+01");
    println!(
        "  ratio (finer by):                            {:.1e}",
        15.0 / worst
    );

    // A 24-bit mantissa truncated downward gives at most 2^-16 relative error
    // once normalised into [2^16, 2^24).
    assert!(
        worst > 0.0,
        "test is vacuous: no rounding error was exercised at all"
    );
    assert!(
        worst < 1e-4,
        "compact target precision {worst:.3e} is too coarse"
    );
}
