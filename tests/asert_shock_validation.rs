//! Mainnet-Criteria M-07, current stack: hashrate shocks through the shipped ASERT.
//!
//! The Phase 84B simulations (`tests/difficulty_simulation.rs`) modelled ASERT
//! in floating point, before the production implementation existed. This file
//! re-runs that scenario family with **every target computed by production
//! code**, exactly as a validator and a miner compute it:
//!
//! 1. `median_time_past` over the parent and its ancestors (`veltris::types`);
//! 2. `asert_next_target` from the genesis anchor (`veltris::asert`);
//! 3. `encode_compact_target`, then `decode_compact_target` — the `nBits` a
//!    validator requires and the target the block's proof of work must meet
//!    (`veltris::compact_target`);
//! 4. the miner's timestamp rule, `candidate_timestamp`
//!    (`veltris::frozen_runtime`).
//!
//! Only block discovery is simulated: the time to the next block is drawn from
//! an exponential distribution with mean `expected_hashes / hashrate`, using the
//! same seeded generator as Phase 84B. Nothing here reimplements ASERT.
//!
//! `production_asert_shocks_stay_in_band` runs with the suite and checks only
//! structural invariants. `m07_report` prints the full deterministic report:
//!
//! ```text
//! cargo test --release --test asert_shock_validation -- --ignored --nocapture
//! ```

use veltris::asert::{HALF_LIFE, TARGET_SPACING, asert_next_target};
use veltris::block_validation::{Anchor, ConsensusParams};
use veltris::compact_target::{MIN_TARGET, decode_compact_target, encode_compact_target};
use veltris::econ_node::testnet;
use veltris::frozen_runtime::candidate_timestamp;
use veltris::genesis::GENESIS_TARGET as MAINNET_GENESIS_TARGET;
use veltris::types::median_time_past;
use veltris::u256::U256;

/// Target block interval, seconds.
const T: f64 = TARGET_SPACING as f64;
/// Phase 84B's base hashrate: 10 CPU cores at 25.08 hashes per second.
const BASE_84B: f64 = 10.0 * 25.08;
/// Phase 84B's run length and step height.
const BLOCKS: usize = 20_000;
const STEP_AT: usize = 2_000;
/// Phase 84B's recovery rule: the expected interval within 15% of target for
/// this many consecutive blocks.
const RECOVERY_BAND: f64 = 0.15;
const RECOVERY_RUN: usize = 10;
/// The mainnet genesis timestamp is an unset launch value. This stands in for
/// it; ASERT depends only on time differences from the anchor.
const SIM_MAINNET_GENESIS_TIME: i64 = 1_800_000_000;

// ---------------------------------------------------------------------------
// Simulation primitives (Phase 84B's generator, unchanged)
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
    fn exponential(&mut self, mean: f64) -> f64 {
        -mean * self.unit().ln()
    }
}

fn u256_to_f64(v: U256) -> f64 {
    v.to_be_bytes()
        .iter()
        .fold(0.0f64, |acc, &b| acc * 256.0 + b as f64)
}

/// Expected hashes to find a block at `target`: `2^256 / (target + 1)`.
fn expected_hashes(target: U256) -> f64 {
    2f64.powi(256) / (u256_to_f64(target) + 1.0)
}

fn log2(v: U256) -> f64 {
    u256_to_f64(v).log2()
}

// ---------------------------------------------------------------------------
// Networks
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Net {
    name: &'static str,
    params: ConsensusParams,
}

/// Mainnet consensus: the frozen `POW_LIMIT = GENESIS_TARGET = 2^243`, anchored
/// at genesis. Only the genesis time is a stand-in.
fn mainnet() -> Net {
    Net {
        name: "mainnet (pow_limit 2^243)",
        params: ConsensusParams::mainnet(Anchor {
            height: 0,
            target: MAINNET_GENESIS_TARGET,
            time: SIM_MAINNET_GENESIS_TIME,
        }),
    }
}

/// The shipped private testnet, from its real genesis.
fn private_testnet() -> Net {
    let spec = testnet::genesis().expect("the private testnet genesis is valid");
    Net {
        name: "private testnet (pow_limit 2^250)",
        params: *spec.params(),
    }
}

// ---------------------------------------------------------------------------
// One run
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Hashrate {
    Constant(f64),
    Step { base: f64, factor: f64, at: usize },
}

impl Hashrate {
    fn at(self, block: usize) -> f64 {
        match self {
            Hashrate::Constant(h) => h,
            Hashrate::Step { base, factor, at } => {
                if block >= at {
                    base * factor
                } else {
                    base
                }
            }
        }
    }
    fn step_at(self) -> Option<usize> {
        match self {
            Hashrate::Step { at, .. } => Some(at),
            Hashrate::Constant(_) => None,
        }
    }
}

#[derive(Debug, PartialEq)]
struct Run {
    /// Blocks from genesis until the expected interval first holds within the
    /// band for `RECOVERY_RUN` blocks.
    bootstrap: Option<usize>,
    /// Phase 84B's recovery count after the step.
    recovery: Option<usize>,
    /// Interval statistics over the second half of the run, as multiples of T.
    tail_mean: f64,
    tail_median: f64,
    tail_stdev: f64,
    /// Mean actual interval over the 10 blocks after the step, multiples of T.
    first10_after_step: f64,
    /// Mean and median actual interval from the step to recovery, multiples of T.
    recovery_mean: f64,
    recovery_median: f64,
    /// Largest and smallest expected interval after the step, multiples of T.
    peak_expected_after_step: f64,
    least_expected_after_step: f64,
    /// Blocks whose ASERT output equalled `pow_limit` / `MIN_TARGET`.
    at_pow_limit: usize,
    at_min_target: usize,
    /// Same, counted only after the step.
    at_pow_limit_after_step: usize,
    /// Range of block targets, as log2.
    min_target_log2: f64,
    max_target_log2: f64,
}

fn simulate(net: Net, hr: Hashrate, blocks: usize, seed: u64) -> Run {
    let anchor = net.params.anchor();
    let pow_limit = net.params.pow_limit();
    let mut rng = Rng(seed);
    let mut stamps: Vec<u64> = vec![anchor.time as u64];
    let mut clock = anchor.time as f64;
    let mut intervals: Vec<f64> = Vec::with_capacity(blocks);
    let mut expected: Vec<f64> = Vec::with_capacity(blocks);
    let (mut at_pow_limit, mut at_min_target, mut at_pow_limit_after_step) = (0, 0, 0);
    let (mut min_t, mut max_t) = (pow_limit, MIN_TARGET);

    for i in 0..blocks {
        let parent_height = i as u64;
        let mtp = median_time_past(&stamps);
        let target = asert_next_target(
            anchor.target,
            anchor.height,
            anchor.time,
            parent_height,
            mtp as i64,
            pow_limit,
        );
        let nbits = encode_compact_target(target).expect("every ASERT output is encodable");
        let block_target =
            decode_compact_target(nbits, pow_limit).expect("the required nBits decodes");
        assert!(
            block_target >= MIN_TARGET && block_target <= pow_limit,
            "block target left [MIN_TARGET, pow_limit] at block {}",
            i + 1
        );
        if target == pow_limit {
            at_pow_limit += 1;
            if hr.step_at().is_some_and(|s| i >= s) {
                at_pow_limit_after_step += 1;
            }
        }
        if target == MIN_TARGET {
            at_min_target += 1;
        }
        min_t = min_t.min(block_target);
        max_t = max_t.max(block_target);

        let mean = expected_hashes(block_target) / hr.at(i);
        let interval = rng.exponential(mean);
        clock += interval;
        let stamp = candidate_timestamp(clock.floor() as u64, *stamps.last().unwrap(), mtp);
        stamps.push(stamp);
        intervals.push(interval);
        expected.push(mean);
    }

    let first_stable_run = |from: usize| -> Option<usize> {
        let mut run = 0;
        for (k, &e) in expected.iter().enumerate().skip(from) {
            if (e - T).abs() / T < RECOVERY_BAND {
                run += 1;
                if run >= RECOVERY_RUN {
                    return Some(k + 1 - RECOVERY_RUN);
                }
            } else {
                run = 0;
            }
        }
        None
    };
    // Height of the first block of the first stable run after genesis.
    let bootstrap = first_stable_run(0).map(|k| k + 1);
    // Phase 84B's count exactly: it tracks blocks strictly after the step and,
    // when the run reaches its tenth block at index `k + 9`, records
    // `(k + 9) - step - 10`, i.e. `k - step - 1`.
    let recovery = hr
        .step_at()
        .and_then(|s| first_stable_run(s + 1).map(|k| k - s - 1));

    let tail = &intervals[intervals.len() / 2..];
    let (tail_mean, tail_median, tail_stdev) = stats(tail);
    let (first10, rec_mean, rec_median, peak, least) = match hr.step_at() {
        Some(s) => {
            let end = recovery.map_or(blocks, |r| (s + r + 1).min(blocks));
            let (m, md, _) = stats(&intervals[s..end]);
            let after = &expected[s..];
            (
                intervals[s..s + 10].iter().sum::<f64>() / 10.0 / T,
                m,
                md,
                after.iter().cloned().fold(f64::MIN, f64::max) / T,
                after.iter().cloned().fold(f64::MAX, f64::min) / T,
            )
        }
        None => (0.0, 0.0, 0.0, 0.0, 0.0),
    };

    Run {
        bootstrap,
        recovery,
        tail_mean,
        tail_median,
        tail_stdev,
        first10_after_step: first10,
        recovery_mean: rec_mean,
        recovery_median: rec_median,
        peak_expected_after_step: peak,
        least_expected_after_step: least,
        at_pow_limit,
        at_min_target,
        at_pow_limit_after_step,
        min_target_log2: log2(min_t),
        max_target_log2: log2(max_t),
    }
}

/// Mean, median and standard deviation of `xs`, as multiples of T.
fn stats(xs: &[f64]) -> (f64, f64, f64) {
    let mut s = xs.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = xs.iter().sum::<f64>() / xs.len() as f64;
    let var = xs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / xs.len() as f64;
    (mean / T, s[s.len() / 2] / T, var.sqrt() / T)
}

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

fn opt(v: Option<usize>) -> String {
    v.map_or("never".to_string(), |b| b.to_string())
}

fn scenario_lines(out: &mut String, net: Net, base: f64, seed: u64) {
    let steady = simulate(net, Hashrate::Constant(base), BLOCKS, seed);
    out.push_str(&format!(
        "  steady   {base:>9.1} H/s  bootstrap {:>5}  tail mean {:.3}x median {:.3}x stdev {:.3}x  \
         at pow_limit {:>5}  at MIN_TARGET {}  target log2 [{:.2}, {:.2}]\n",
        opt(steady.bootstrap),
        steady.tail_mean,
        steady.tail_median,
        steady.tail_stdev,
        steady.at_pow_limit,
        steady.at_min_target,
        steady.min_target_log2,
        steady.max_target_log2,
    ));
    for (label, factor) in [("+10x", 10.0), ("-90%", 0.1)] {
        let r = simulate(
            net,
            Hashrate::Step {
                base,
                factor,
                at: STEP_AT,
            },
            BLOCKS,
            seed,
        );
        out.push_str(&format!(
            "  {label}     {base:>9.1} H/s  bootstrap {:>5}  recovery {:>5}  first 10 after step {:.3}x  \
             step-to-recovery mean {:.3}x median {:.3}x  expected after step [{:.3}x, {:.3}x]  \
             tail mean {:.3}x stdev {:.3}x  at pow_limit after step {:>5}  at MIN_TARGET {}  \
             target log2 [{:.2}, {:.2}]\n",
            opt(r.bootstrap),
            opt(r.recovery),
            r.first10_after_step,
            r.recovery_mean,
            r.recovery_median,
            r.least_expected_after_step,
            r.peak_expected_after_step,
            r.tail_mean,
            r.tail_stdev,
            r.at_pow_limit_after_step,
            r.at_min_target,
            r.min_target_log2,
            r.max_target_log2,
        ));
    }
}

fn seed_sweep(out: &mut String, net: Net, base: f64) {
    for (label, factor) in [("+10x", 10.0), ("-90%", 0.1)] {
        let mut rec: Vec<Option<usize>> = (1..=20u64)
            .map(|seed| {
                simulate(
                    net,
                    Hashrate::Step {
                        base,
                        factor,
                        at: STEP_AT,
                    },
                    BLOCKS,
                    seed,
                )
                .recovery
            })
            .collect();
        let never = rec.iter().filter(|r| r.is_none()).count();
        let mut got: Vec<usize> = rec.drain(..).flatten().collect();
        got.sort_unstable();
        let line = if got.is_empty() {
            "none recovered".to_string()
        } else {
            format!(
                "min {} median {} max {}",
                got[0],
                got[got.len() / 2],
                got[got.len() - 1]
            )
        };
        out.push_str(&format!(
            "  {}, seeds 1-20, {label} at {base:.1} H/s: recovery {line}; never recovered {never}\n",
            net.name
        ));
    }
}

fn bound_analysis(out: &mut String, net: Net) {
    let pow_limit = net.params.pow_limit();
    let d_floor = expected_hashes(pow_limit);
    let d_ceiling = expected_hashes(MIN_TARGET);
    let anchor = net.params.anchor();
    out.push_str(&format!(
        "  {}: genesis target log2 {:.2}, pow_limit log2 {:.2}, MIN_TARGET log2 {:.2}\n",
        net.name,
        log2(anchor.target),
        log2(pow_limit),
        log2(MIN_TARGET)
    ));
    out.push_str(&format!(
        "    pow_limit: {:.1} expected hashes per block; reached at equilibrium below {:.3} H/s\n",
        d_floor,
        d_floor / T
    ));
    out.push_str(&format!(
        "    MIN_TARGET: {:.3e} expected hashes per block; reached at equilibrium above {:.3e} H/s\n",
        d_ceiling,
        d_ceiling / T
    ));
    // From the genesis anchor, MIN_TARGET needs the exponent to fall by
    // log2(anchor) - 16 half-lives: that much schedule lead.
    let halvings = log2(anchor.target) - 16.0;
    out.push_str(&format!(
        "    from the genesis anchor, MIN_TARGET needs {:.1} halvings = a schedule lead of {:.0} s ({:.1} days)\n",
        halvings,
        halvings * HALF_LIFE as f64,
        halvings * HALF_LIFE as f64 / 86_400.0
    ));
}

fn report() -> String {
    let mut out = String::new();
    out.push_str("M-07 current-stack ASERT shock validation\n");
    out.push_str(&format!(
        "production: asert_next_target, TARGET_SPACING {TARGET_SPACING} s, HALF_LIFE {HALF_LIFE} s, \
         MIN_TARGET 2^16; blocks {BLOCKS}, step at block {STEP_AT}, recovery = expected interval within \
         {:.0}% for {RECOVERY_RUN} blocks\n",
        RECOVERY_BAND * 100.0
    ));
    let main = mainnet();
    let test = private_testnet();

    out.push_str("\n[1] Phase 84B scale (250.8 H/s), seeds 5 and 7\n");
    for net in [main, test] {
        for seed in [5u64, 7] {
            out.push_str(&format!("{} seed {seed}\n", net.name));
            scenario_lines(&mut out, net, BASE_84B, seed);
        }
    }

    out.push_str("\n[2] Inside-bounds scale for mainnet (2508 H/s: every equilibrium inside the target bounds)\n");
    for seed in [5u64, 7] {
        out.push_str(&format!("{} seed {seed}\n", main.name));
        scenario_lines(&mut out, main, 10.0 * BASE_84B, seed);
    }

    out.push_str("\n[3] Seed sweep\n");
    seed_sweep(&mut out, main, 10.0 * BASE_84B);
    seed_sweep(&mut out, test, BASE_84B);
    seed_sweep(&mut out, main, BASE_84B);

    out.push_str("\n[4] Target bounds\n");
    bound_analysis(&mut out, main);
    bound_analysis(&mut out, test);
    for (label, factor) in [("x1,000,000 influx", 1.0e6), ("x0.000001 exodus", 1.0e-6)] {
        let r = simulate(
            main,
            Hashrate::Step {
                base: 10.0 * BASE_84B,
                factor,
                at: STEP_AT,
            },
            BLOCKS / 2,
            5,
        );
        out.push_str(&format!(
            "  mainnet {label} from 2508 H/s, seed 5, {} blocks: target log2 [{:.2}, {:.2}], \
             at MIN_TARGET {}, at pow_limit after step {}, recovery {}\n",
            BLOCKS / 2,
            r.min_target_log2,
            r.max_target_log2,
            r.at_min_target,
            r.at_pow_limit_after_step,
            opt(r.recovery)
        ));
    }
    out
}

#[test]
fn production_asert_shocks_stay_in_band() {
    // Structural invariants only: every target is in band and encodable (asserted
    // inside `simulate`), and a run is reproducible. No performance threshold.
    let net = mainnet();
    for hr in [
        Hashrate::Constant(10.0 * BASE_84B),
        Hashrate::Step {
            base: 10.0 * BASE_84B,
            factor: 10.0,
            at: 500,
        },
        Hashrate::Step {
            base: 10.0 * BASE_84B,
            factor: 0.1,
            at: 500,
        },
    ] {
        let a = simulate(net, hr, 2_000, 5);
        let b = simulate(net, hr, 2_000, 5);
        assert_eq!(a, b, "a seeded run must be reproducible");
        assert_eq!(a.at_min_target, 0);
    }
}

#[test]
#[ignore = "M-07 report: run with --ignored --nocapture"]
fn m07_report() {
    let first = report();
    let second = report();
    assert_eq!(first, second, "the M-07 report must be deterministic");
    println!("{first}");
}
