//! fuzz-smoke: a deterministic, Windows-friendly fuzz runner (Phase 52).
//!
//! libFuzzer / `cargo fuzz` needs nightly + sanitizers and is Linux/macOS-only,
//! so on Windows (and for normal CI) this binary drives the exact same target
//! bodies (`veltris::fuzz`) over a seeded mutation stream. Every target is run
//! against the seed corpus plus N mutations; any panic/property violation is
//! recorded, the crashing input is saved under `fuzz/artifacts/`, and a
//! reproduction command is printed. Exits non-zero if anything failed.
//!
//!   fuzz-smoke [--target <name>|all|m20|shipped] [--seed <n>] [--iterations <n>] [--out <dir>]
//!   fuzz-smoke --write-corpus [--target <name>|all|m20|shipped]
//!                                      # materialize seed corpora into fuzz/corpus/
//!   fuzz-smoke --input <file> --target <name>   # replay one input (repro)
//!
//! `all` is every target. `m20` is the fourteen targets Mainnet-Criteria M-20
//! names; `shipped` is the `veltris-node` targets added beside them.

use std::path::PathBuf;
use std::process::ExitCode;

use veltris::fuzz;

struct Args {
    target: String,
    seed: u64,
    iterations: u64,
    out: PathBuf,
    write_corpus: bool,
    input: Option<PathBuf>,
}

fn parse(argv: &[String]) -> Result<Args, String> {
    let mut a = Args {
        target: "all".to_string(),
        seed: 1,
        iterations: 500,
        out: PathBuf::from("fuzz"),
        write_corpus: false,
        input: None,
    };
    let mut it = argv.iter();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--write-corpus" => a.write_corpus = true,
            "--target" => a.target = it.next().ok_or("missing --target value")?.clone(),
            "--seed" => {
                a.seed = it
                    .next()
                    .ok_or("missing --seed value")?
                    .parse()
                    .map_err(|_| "bad seed")?
            }
            "--iterations" => {
                a.iterations = it
                    .next()
                    .ok_or("missing --iterations value")?
                    .parse()
                    .map_err(|_| "bad iterations")?
            }
            "--out" => a.out = PathBuf::from(it.next().ok_or("missing --out value")?),
            "--input" => a.input = Some(PathBuf::from(it.next().ok_or("missing --input value")?)),
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(a)
}

fn selected(all: &[fuzz::Target], name: &str) -> Result<Vec<usize>, String> {
    let m20 = fuzz::targets().len();
    match name {
        "all" => return Ok((0..all.len()).collect()),
        "m20" => return Ok((0..m20).collect()),
        "shipped" => return Ok((m20..all.len()).collect()),
        _ => {}
    }
    match all.iter().position(|t| t.name == name) {
        Some(i) => Ok(vec![i]),
        None => Err(format!(
            "unknown target '{name}'; known: {}",
            all.iter().map(|t| t.name).collect::<Vec<_>>().join(", ")
        )),
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse(&argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            eprintln!(
                "usage: fuzz-smoke [--target <name>|all|m20|shipped] [--seed <n>] [--iterations <n>] [--out <dir>]"
            );
            eprintln!("       fuzz-smoke --write-corpus [--target <name>|all|m20|shipped]");
            eprintln!("       fuzz-smoke --input <file> --target <name>");
            return ExitCode::FAILURE;
        }
    };
    let all = fuzz::all_targets();

    // Materialize the seed corpus into <out>/corpus/<target>/ for cargo-fuzz.
    if args.write_corpus {
        return match selected(&all, &args.target) {
            Ok(indices) => write_corpus(&all, &indices, &args.out),
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }

    // Replay a single input against one target (crash reproduction).
    if let Some(path) = &args.input {
        return replay(&all, &args.target, path);
    }

    let indices = match selected(&all, &args.target) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let artifacts = args.out.join("artifacts");
    let _ = std::fs::create_dir_all(&artifacts);
    println!(
        "fuzz-smoke: {} target(s), seed {}, {} mutations each",
        indices.len(),
        args.seed,
        args.iterations
    );

    // Keep intentional-panic backtraces from cluttering output; we report them
    // -- on this thread, and restored even if the sweep below unwinds. See
    // `veltris::fuzz::quiet_panics` for what the form this replaces cost.
    let quiet = veltris::fuzz::quiet_panics::Quiet::here();

    let mut total_exec = 0u64;
    let mut total_fail = 0u64;
    let mut failing_targets: Vec<String> = Vec::new();
    for &i in &indices {
        let t = &all[i];
        let report = fuzz::smoke_target(t, args.seed, args.iterations);
        total_exec += report.executions;
        if report.failures.is_empty() {
            println!("  [ok]   {:<18} {} executions", t.name, report.executions);
        } else {
            total_fail += report.failures.len() as u64;
            failing_targets.push(t.name.to_string());
            println!(
                "  [FAIL] {:<18} {} executions, {} failure(s)",
                t.name,
                report.executions,
                report.failures.len()
            );
            for (input_hex, msg) in &report.failures {
                let bytes = hex::decode(input_hex).unwrap_or_default();
                let file = artifacts.join(format!("{}-{:016x}.bin", t.name, fnv(input_hex)));
                let _ = std::fs::write(&file, &bytes);
                println!("         violation: {msg}");
                println!("         saved:     {}", file.display());
                println!(
                    "         reproduce: fuzz-smoke --target {} --input {}",
                    t.name,
                    file.display()
                );
                println!(
                    "         (linux):   cargo +nightly fuzz run {} {}",
                    t.name,
                    file.display()
                );
            }
        }
    }

    drop(quiet);

    println!(
        "\n===== fuzz-smoke {} =====",
        if total_fail == 0 { "PASS" } else { "FAIL" }
    );
    println!("  targets:     {}", indices.len());
    println!("  executions:  {total_exec}");
    println!("  failures:    {total_fail}");
    if total_fail > 0 {
        println!("  failing:     {}", failing_targets.join(", "));
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn write_corpus(all: &[fuzz::Target], indices: &[usize], out: &std::path::Path) -> ExitCode {
    let mut written = 0;
    for &i in indices {
        let t = &all[i];
        let dir = out.join("corpus").join(t.name);
        if std::fs::create_dir_all(&dir).is_err() {
            eprintln!("error: cannot create {}", dir.display());
            return ExitCode::FAILURE;
        }
        for (cat, bytes) in &fuzz::seeds_for(t.name) {
            let file = dir.join(format!("seed-{cat}.bin"));
            if std::fs::write(&file, bytes).is_ok() {
                written += 1;
            }
        }
    }
    println!(
        "wrote {written} corpus seed file(s) under {}/corpus/",
        out.display()
    );
    ExitCode::SUCCESS
}

fn replay(all: &[fuzz::Target], name: &str, path: &std::path::Path) -> ExitCode {
    let idx = match all.iter().position(|t| t.name == name) {
        Some(i) => i,
        None => {
            eprintln!("error: unknown target '{name}'");
            return ExitCode::FAILURE;
        }
    };
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: cannot read {}: {e}", path.display());
            return ExitCode::FAILURE;
        }
    };
    println!("replaying {} bytes against target '{name}'...", data.len());
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (all[idx].run)(&data)));
    match outcome {
        Ok(()) => {
            println!("no crash: input handled cleanly.");
            ExitCode::SUCCESS
        }
        Err(_) => {
            println!("CRASH reproduced on target '{name}'.");
            ExitCode::FAILURE
        }
    }
}

fn fnv(s: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}
