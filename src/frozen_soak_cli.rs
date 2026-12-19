//! `frozen-soak`: Phase 99d3 soak / fault-injection driver for the frozen
//! runtime and TCP transport. Testing and hardening only.
//!
//!   frozen-soak --rounds <n> [--nodes <n>] [--blocks-per-round <n>] [--workdir <dir>]
//!   frozen-soak --secs   <n> [--nodes <n>] [--blocks-per-round <n>] [--workdir <dir>]
//!
//! Runs a fleet of frozen nodes (one continuous miner + followers) over real
//! loopback TCP and real on-disk stores, injecting disconnects, restarts,
//! kill-during-mine/sync, and network stress, and verifying convergence,
//! determinism, and monotone chain-work growth each round. Prints metrics and a
//! readiness gate. An operator can run `--secs 86400` for a 24 h soak.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use veltris::frozen_soak::{SoakConfig, SoakReport, run_soak};

struct Args {
    rounds: Option<usize>,
    secs: Option<u64>,
    nodes: usize,
    blocks_per_round: usize,
    workdir: Option<PathBuf>,
    help: bool,
}

fn parse(argv: &[String]) -> Result<Args, String> {
    let mut a = Args {
        rounds: None,
        secs: None,
        nodes: 3,
        blocks_per_round: 2,
        workdir: None,
        help: false,
    };
    let mut it = argv.iter();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--rounds" => {
                let v = it.next().ok_or("missing value for --rounds")?;
                a.rounds = Some(v.parse().map_err(|_| format!("bad --rounds: {v}"))?);
            }
            "--secs" => {
                let v = it.next().ok_or("missing value for --secs")?;
                a.secs = Some(v.parse().map_err(|_| format!("bad --secs: {v}"))?);
            }
            "--nodes" => {
                let v = it.next().ok_or("missing value for --nodes")?;
                a.nodes = v.parse().map_err(|_| format!("bad --nodes: {v}"))?;
            }
            "--blocks-per-round" => {
                let v = it.next().ok_or("missing value for --blocks-per-round")?;
                a.blocks_per_round = v
                    .parse()
                    .map_err(|_| format!("bad --blocks-per-round: {v}"))?;
            }
            "--workdir" => {
                a.workdir = Some(PathBuf::from(
                    it.next().ok_or("missing value for --workdir")?,
                ));
            }
            "-h" | "--help" | "help" => a.help = true,
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(a)
}

fn print_help() {
    println!("frozen-soak — Veltris frozen runtime/transport soak (testing only)");
    println!("usage:");
    println!("  frozen-soak --rounds <n> [--nodes <n>] [--blocks-per-round <n>] [--workdir <dir>]");
    println!("  frozen-soak --secs   <n> [--nodes <n>] [--blocks-per-round <n>] [--workdir <dir>]");
}

fn workdir_for(base: &Option<PathBuf>, tag: &str) -> PathBuf {
    let root = base
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join("frozen-soak"));
    root.join(format!("{}_{tag}", std::process::id()))
}

/// Fold a chunk report into an aggregate.
fn accumulate(agg: &mut SoakReport, r: &SoakReport) {
    agg.rounds += r.rounds;
    agg.blocks_mined += r.blocks_mined;
    agg.faults_injected += r.faults_injected;
    agg.syncs_ok += r.syncs_ok;
    agg.sync_time += r.sync_time;
    agg.restart_time += r.restart_time;
    agg.restarts += r.restarts;
    agg.verify_time += r.verify_time;
    agg.verifies += r.verifies;
    agg.persist_time += r.persist_time;
    agg.persists += r.persists;
    agg.stress_survived += r.stress_survived;
    agg.converged = agg.converged && r.converged;
    // Keep the latest chunk's final identity/height.
    agg.genesis_hex = r.genesis_hex.clone();
    agg.tip_hex = r.tip_hex.clone();
    agg.work_hex = r.work_hex.clone();
    agg.height = r.height;
}

fn empty_report() -> SoakReport {
    SoakReport {
        rounds: 0,
        blocks_mined: 0,
        faults_injected: 0,
        syncs_ok: 0,
        sync_time: Duration::ZERO,
        restart_time: Duration::ZERO,
        restarts: 0,
        verify_time: Duration::ZERO,
        verifies: 0,
        persist_time: Duration::ZERO,
        persists: 0,
        stress_survived: 0,
        genesis_hex: String::new(),
        tip_hex: String::new(),
        work_hex: String::new(),
        height: 0,
        converged: true,
    }
}

fn print_report(rep: &SoakReport, wall: Duration) {
    println!("---- soak metrics ----");
    println!("rounds:              {}", rep.rounds);
    println!("blocks mined:        {}", rep.blocks_mined);
    println!("faults injected:     {}", rep.faults_injected);
    println!("follower syncs ok:   {}", rep.syncs_ok);
    println!("network stress ok:   {}", rep.stress_survived);
    println!("restarts:            {}", rep.restarts);
    println!("verify-store runs:   {}", rep.verifies);
    println!("avg sync latency:    {:.3} ms", rep.avg_sync_ms());
    println!("avg reconnect/restart:{:.3} ms", rep.avg_restart_ms());
    println!("avg verify-store:    {:.3} ms", rep.avg_verify_ms());
    println!("avg persistence:     {:.3} ms", rep.avg_persist_ms());
    println!("final height:        {}", rep.height);
    println!("final genesis:       {}", rep.genesis_hex);
    println!("final tip:           {}", rep.tip_hex);
    println!("final chain work:    {}", rep.work_hex);
    println!("converged:           {}", rep.converged);
    println!("wall clock:          {:.2}s", wall.as_secs_f64());
}

fn run(a: Args) -> Result<ExitCode, String> {
    if a.help || (a.rounds.is_none() && a.secs.is_none()) {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }

    // Ctrl-C stops after the current chunk.
    let stop = Arc::new(AtomicBool::new(false));
    let sh = Arc::clone(&stop);
    let _ = ctrlc::set_handler(move || sh.store(true, Ordering::SeqCst));

    let start = Instant::now();
    let mut agg = empty_report();

    if let Some(rounds) = a.rounds {
        let cfg = SoakConfig {
            nodes: a.nodes,
            rounds,
            blocks_per_round: a.blocks_per_round,
            ..SoakConfig::default()
        };
        let dir = workdir_for(&a.workdir, "r");
        let rep = run_soak(&cfg, &dir).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_dir_all(&dir);
        accumulate(&mut agg, &rep);
    } else if let Some(secs) = a.secs {
        // Continuous chunks until the deadline (or Ctrl-C). Each chunk is an
        // independent fleet; many chunks = long continuous operation.
        let deadline = start + Duration::from_secs(secs);
        let chunk = SoakConfig {
            nodes: a.nodes,
            rounds: 50,
            blocks_per_round: a.blocks_per_round,
            ..SoakConfig::default()
        };
        let mut n = 0u64;
        while Instant::now() < deadline && !stop.load(Ordering::SeqCst) {
            let dir = workdir_for(&a.workdir, &format!("c{n}"));
            let rep = run_soak(&chunk, &dir).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_dir_all(&dir);
            accumulate(&mut agg, &rep);
            n += 1;
            if n % 20 == 0 {
                eprintln!(
                    "  [{:.0}s] chunks={n} blocks={} faults={}",
                    start.elapsed().as_secs_f64(),
                    agg.blocks_mined,
                    agg.faults_injected
                );
            }
        }
    }

    print_report(&agg, start.elapsed());

    let pass = agg.converged && agg.blocks_mined > 0 && agg.rounds > 0;
    println!(
        "readiness gate:      {}",
        if pass { "PASS" } else { "FAIL" }
    );
    if pass {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(1))
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match parse(&argv) {
        Ok(a) => match run(a) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("soak error: {e}");
                ExitCode::from(2)
            }
        },
        Err(e) => {
            eprintln!("error: {e}");
            print_help();
            ExitCode::FAILURE
        }
    }
}
