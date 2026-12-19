//! `veltris-frozen-node`: standalone runtime for the frozen VeltrisHash testnet
//! (Phase 99d1 / 99d2). Local runtime plus a real TCP transport (Phase 99d2).
//! No wallet/transactions/RPC/explorer, and no coupling to the legacy node.
//!
//!   veltris-frozen-node init         --network frozen-testnet --data-dir <dir>
//!   veltris-frozen-node status       --network frozen-testnet --data-dir <dir>
//!   veltris-frozen-node mine         --network frozen-testnet --data-dir <dir> --blocks <n>
//!   veltris-frozen-node verify-store --network frozen-testnet --data-dir <dir>
//!   veltris-frozen-node serve        --network frozen-testnet --data-dir <dir> --listen <addr> [--mine <n>] [--serve-secs <n>]
//!   veltris-frozen-node connect      --network frozen-testnet --data-dir <dir> --peer <addr>
//!
//! Only `--network frozen-testnet` is accepted (a frozen mainnet is unavailable
//! while its genesis is Unset). `mine` requires a bounded `--blocks`; there is no
//! indefinite-mining default. `serve`/`connect` transport the existing frozen
//! header protocol over TCP; peers are supplied explicitly by address (no
//! discovery).

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use veltris::frozen_net::{FrozenServer, NetLimits, connect_and_sync_runtime};
use veltris::frozen_p2p::{Limits, SyncOutcome};
use veltris::frozen_runtime::{FrozenNetwork, FrozenRuntime, verify_published_testnet_genesis};
use veltris::{COIN_NAME, TICKER};

/// Default cap on `serve` runtime so a stranded server never runs forever.
const DEFAULT_SERVE_SECS: u64 = 120;

// Process exit-code contract (documented in the operator guide).
/// Success.
const EXIT_OK: u8 = 0;
/// General/internal error.
const EXIT_GENERAL: u8 = 1;
/// Usage error: missing/bad arguments or an unsupported network name.
const EXIT_USAGE: u8 = 2;
/// Network/transport failure (connect, bind, sync transport).
const EXIT_NETWORK: u8 = 3;
/// The peer was incompatible or the sync was rejected.
const EXIT_PEER: u8 = 4;
/// Store or genesis error (corrupt/wrong-network store, lock held, bad genesis).
const EXIT_STORE: u8 = 5;

#[derive(Debug)]
enum Command {
    Init,
    Status,
    Mine {
        blocks: usize,
    },
    VerifyStore,
    Serve {
        listen: String,
        mine: usize,
        serve_secs: u64,
    },
    Connect {
        peer: String,
    },
    Help,
}

#[derive(Debug)]
struct Args {
    command: Command,
    network: Option<String>,
    data_dir: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut iter = args.iter();
    let sub = match iter.next() {
        Some(s) => s.as_str(),
        None => {
            return Ok(Args {
                command: Command::Help,
                network: None,
                data_dir: None,
            });
        }
    };
    let mut network = None;
    let mut data_dir = None;
    let mut blocks: Option<usize> = None;
    let mut listen: Option<String> = None;
    let mut peer: Option<String> = None;
    let mut mine: Option<usize> = None;
    let mut serve_secs: Option<u64> = None;
    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--network" => {
                network = Some(iter.next().ok_or("missing value for --network")?.clone());
            }
            "--data-dir" => {
                data_dir = Some(PathBuf::from(
                    iter.next().ok_or("missing value for --data-dir")?,
                ));
            }
            "--blocks" => {
                let v = iter.next().ok_or("missing value for --blocks")?;
                blocks = Some(v.parse().map_err(|_| format!("bad --blocks: {v}"))?);
            }
            "--listen" => {
                listen = Some(iter.next().ok_or("missing value for --listen")?.clone());
            }
            "--peer" => {
                peer = Some(iter.next().ok_or("missing value for --peer")?.clone());
            }
            "--mine" => {
                let v = iter.next().ok_or("missing value for --mine")?;
                mine = Some(v.parse().map_err(|_| format!("bad --mine: {v}"))?);
            }
            "--serve-secs" => {
                let v = iter.next().ok_or("missing value for --serve-secs")?;
                serve_secs = Some(v.parse().map_err(|_| format!("bad --serve-secs: {v}"))?);
            }
            other => return Err(format!("unknown flag {other}")),
        }
    }
    let command = match sub {
        "init" => Command::Init,
        "status" => Command::Status,
        "verify-store" => Command::VerifyStore,
        "mine" => {
            let n = blocks.ok_or("mine requires --blocks <n> (bounded; no indefinite mining)")?;
            if n == 0 {
                return Err("--blocks must be at least 1".to_string());
            }
            Command::Mine { blocks: n }
        }
        "serve" => {
            let listen = listen.ok_or("serve requires --listen <addr>")?;
            Command::Serve {
                listen,
                mine: mine.unwrap_or(0),
                serve_secs: serve_secs.unwrap_or(DEFAULT_SERVE_SECS),
            }
        }
        "connect" => {
            let peer = peer.ok_or("connect requires --peer <addr>")?;
            Command::Connect { peer }
        }
        "help" | "-h" | "--help" => Command::Help,
        other => return Err(format!("unknown command '{other}'")),
    };
    Ok(Args {
        command,
        network,
        data_dir,
    })
}

fn print_help() {
    println!("{COIN_NAME} ({TICKER}) — frozen VeltrisHash testnet runtime (local only)");
    println!("usage:");
    println!("  veltris-frozen-node init         --network frozen-testnet --data-dir <dir>");
    println!("  veltris-frozen-node status       --network frozen-testnet --data-dir <dir>");
    println!(
        "  veltris-frozen-node mine         --network frozen-testnet --data-dir <dir> --blocks <n>"
    );
    println!("  veltris-frozen-node verify-store --network frozen-testnet --data-dir <dir>");
    println!(
        "  veltris-frozen-node serve        --network frozen-testnet --data-dir <dir> --listen <addr> [--mine <n>] [--serve-secs <n>]"
    );
    println!(
        "  veltris-frozen-node connect      --network frozen-testnet --data-dir <dir> --peer <addr>"
    );
    println!();
    println!("Only frozen-testnet is supported. serve/connect transport frozen headers over TCP");
    println!("(peers supplied explicitly by address; no discovery). No wallet or RPC.");
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A CLI failure carrying the process exit code to return. See the operator
/// guide for the exit-code contract.
struct RunError {
    code: u8,
    msg: String,
}

impl RunError {
    fn new(code: u8, msg: impl Into<String>) -> RunError {
        RunError {
            code,
            msg: msg.into(),
        }
    }
}

// A bare string/`?` maps to the general-error code; specific sites use typed codes.
impl From<String> for RunError {
    fn from(m: String) -> RunError {
        RunError::new(EXIT_GENERAL, m)
    }
}
impl From<&str> for RunError {
    fn from(m: &str) -> RunError {
        RunError::new(EXIT_GENERAL, m.to_string())
    }
}

fn run(args: Args) -> Result<ExitCode, RunError> {
    if let Command::Help = args.command {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }
    let network_str = args
        .network
        .ok_or_else(|| RunError::new(EXIT_USAGE, "missing required --network"))?;
    let network =
        FrozenNetwork::parse(&network_str).map_err(|e| RunError::new(EXIT_USAGE, e.to_string()))?;
    let data_dir = args
        .data_dir
        .ok_or_else(|| RunError::new(EXIT_USAGE, "missing required --data-dir"))?;

    // Build and verify the immutable published genesis before any I/O (fail-closed).
    let spec = network
        .genesis_spec()
        .map_err(|e| RunError::new(EXIT_STORE, format!("genesis: {e}")))?;
    let genesis_hash = verify_published_testnet_genesis(&spec)
        .map_err(|e| RunError::new(EXIT_STORE, format!("genesis verification failed: {e}")))?;

    match args.command {
        Command::Init => {
            let rt = FrozenRuntime::open(spec, &data_dir, network.name())
                .map_err(|e| RunError::new(EXIT_STORE, e.to_string()))?;
            let s = rt.status();
            println!("initialized {}", s.network);
            println!("genesis:    {}", s.genesis_hash);
            println!("height:     {}", s.height);
            println!("store:      {}", s.store_path);
            Ok(ExitCode::SUCCESS)
        }
        Command::Status => {
            // Read-only: no write lock, so `status` works on a live serving node.
            let rt = FrozenRuntime::open_readonly(spec, &data_dir, network.name())
                .map_err(|e| RunError::new(EXIT_STORE, e.to_string()))?;
            let s = rt.status();
            println!("network:     {}", s.network);
            println!("genesis:     {}", s.genesis_hash);
            println!("height:      {}", s.height);
            println!("tip:         {}", s.tip_hash);
            println!("chain_work:  {}", s.total_work);
            println!("blocks:      {}", s.blocks);
            println!("store:       {}", s.store_path);
            Ok(ExitCode::SUCCESS)
        }
        Command::VerifyStore => {
            // Read-only: no write lock, so `verify-store` works on a live node.
            let rt = FrozenRuntime::open_readonly(spec.clone(), &data_dir, network.name())
                .map_err(|e| RunError::new(EXIT_STORE, e.to_string()))?;
            let height = rt
                .verify_store(&spec)
                .map_err(|e| RunError::new(EXIT_STORE, e.to_string()))?;
            println!(
                "verify-store OK: reloaded + revalidated {} block(s)",
                height + 1
            );
            println!("genesis: {}", veltris_hex(&genesis_hash));
            println!("tip:     {}", rt.status().tip_hash);
            Ok(ExitCode::SUCCESS)
        }
        Command::Mine { blocks } => {
            let mut rt = FrozenRuntime::open(spec, &data_dir, network.name())
                .map_err(|e| RunError::new(EXIT_STORE, e.to_string()))?;
            let stop = Arc::new(AtomicBool::new(false));
            let sh = Arc::clone(&stop);
            if let Err(e) = ctrlc::set_handler(move || sh.store(true, Ordering::SeqCst)) {
                eprintln!("warning: could not install Ctrl-C handler: {e}");
            }
            eprintln!("mining up to {blocks} header(s) on {}...", network.name());
            let report = rt
                .mine(blocks, now_unix, &stop)
                .map_err(|e| RunError::new(EXIT_STORE, e.to_string()))?;
            for m in &report.mined {
                println!(
                    "height={} nonce={} timestamp={} nbits={:#010x} hashes={} hash={} work={}",
                    m.height,
                    m.nonce,
                    m.timestamp,
                    m.nbits,
                    m.hashes,
                    veltris_hex(&m.hash),
                    m.total_work.to_hex()
                );
            }
            let secs = report.elapsed.as_secs_f64();
            let total_hashes: u64 = report.mined.iter().map(|m| m.hashes).sum();
            let rate = if secs > 0.0 {
                total_hashes as f64 / secs
            } else {
                0.0
            };
            println!(
                "mined {} block(s){} in {:.2}s ({:.1} hashes/s)",
                report.mined.len(),
                if report.interrupted {
                    " (interrupted)"
                } else {
                    ""
                },
                secs,
                rate
            );
            // A clean interruption before any block is a success (no partial
            // write); exit 0 rather than a failure code.
            Ok(ExitCode::SUCCESS)
        }
        Command::Serve {
            listen,
            mine,
            serve_secs,
        } => {
            let mut rt = FrozenRuntime::open(spec, &data_dir, network.name())
                .map_err(|e| RunError::new(EXIT_STORE, e.to_string()))?;
            // Optional bounded local mining before serving a fixed snapshot.
            if mine > 0 {
                let stop = Arc::new(AtomicBool::new(false));
                let report = rt
                    .mine(mine, now_unix, &stop)
                    .map_err(|e| RunError::new(EXIT_STORE, e.to_string()))?;
                eprintln!("mined {} block(s) before serving", report.mined.len());
            }
            let snapshot = Arc::new(rt.chain().clone());
            let s = rt.status();
            let server = FrozenServer::bind(listen.as_str(), snapshot, NetLimits::default())
                .map_err(|e| RunError::new(EXIT_NETWORK, e.to_string()))?;
            // Machine-readable lines a supervising process/test can parse.
            println!("LISTENING {}", server.local_addr());
            println!(
                "TIP genesis={} tip={} height={}",
                s.genesis_hash, s.tip_hash, s.height
            );
            {
                use std::io::Write as _;
                let _ = std::io::stdout().flush();
            }
            // Hold the data-directory lock and serve until Ctrl-C or the cap.
            let stop = Arc::new(AtomicBool::new(false));
            let sh = Arc::clone(&stop);
            if let Err(e) = ctrlc::set_handler(move || sh.store(true, Ordering::SeqCst)) {
                eprintln!("warning: could not install Ctrl-C handler: {e}");
            }
            let start = Instant::now();
            let cap = Duration::from_secs(serve_secs);
            while !stop.load(Ordering::SeqCst) && start.elapsed() < cap {
                std::thread::sleep(Duration::from_millis(100));
            }
            server.shutdown();
            eprintln!("served {}s; shutting down", start.elapsed().as_secs());
            Ok(ExitCode::SUCCESS)
        }
        Command::Connect { peer } => {
            let peer_addr: SocketAddr = peer
                .parse()
                .map_err(|_| RunError::new(EXIT_USAGE, format!("bad --peer address: {peer}")))?;
            let mut rt = FrozenRuntime::open(spec, &data_dir, network.name())
                .map_err(|e| RunError::new(EXIT_STORE, e.to_string()))?;
            let before = rt.status().height;
            let outcome = connect_and_sync_runtime(
                &mut rt,
                peer_addr,
                &Limits::default(),
                &NetLimits::default(),
            )
            .map_err(|e| RunError::new(EXIT_NETWORK, format!("sync transport error: {e}")))?;
            let s = rt.status();
            println!(
                "SYNC outcome={:?} height={} tip={} work={} was_height={}",
                outcome, s.height, s.tip_hash, s.total_work, before
            );
            // An incompatible/misbehaving peer is a distinct, non-zero outcome so
            // operators can script it; a deferred fork is not an error.
            let code = match outcome {
                SyncOutcome::Synced | SyncOutcome::ForkDeferred => EXIT_OK,
                SyncOutcome::Rejected(_) => EXIT_PEER,
            };
            Ok(ExitCode::from(code))
        }
        Command::Help => {
            print_help();
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn veltris_hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse(&args) {
        Ok(a) => match run(a) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("error: {}", e.msg);
                ExitCode::from(e.code)
            }
        },
        Err(e) => {
            eprintln!("error: {e}");
            print_help();
            ExitCode::from(EXIT_USAGE)
        }
    }
}

#[cfg(test)]
mod tests {
    //! Adversarial CLI-argument coverage (Phase 99d1.5 audit): the parser must
    //! return typed `Err(String)` messages and never panic on malformed input.
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn no_args_is_help() {
        assert!(matches!(parse(&args(&[])).unwrap().command, Command::Help));
    }

    #[test]
    fn well_formed_commands_parse() {
        let a = parse(&args(&[
            "mine",
            "--network",
            "frozen-testnet",
            "--data-dir",
            "d",
            "--blocks",
            "3",
        ]))
        .unwrap();
        assert!(matches!(a.command, Command::Mine { blocks: 3 }));
        assert_eq!(a.network.as_deref(), Some("frozen-testnet"));
        assert!(matches!(
            parse(&args(&["status"])).unwrap().command,
            Command::Status
        ));
        assert!(matches!(
            parse(&args(&["verify-store"])).unwrap().command,
            Command::VerifyStore
        ));
    }

    #[test]
    fn mine_requires_a_bounded_block_count() {
        // No --blocks: rejected (no indefinite-mining default).
        let e = parse(&args(&["mine", "--network", "frozen-testnet"])).unwrap_err();
        assert!(e.contains("--blocks"), "{e}");
        // Zero blocks: rejected.
        let e0 = parse(&args(&["mine", "--blocks", "0"])).unwrap_err();
        assert!(e0.contains("at least 1"), "{e0}");
    }

    #[test]
    fn malformed_block_count_is_a_typed_error_not_a_panic() {
        for bad in ["-5", "abc", "3.5", "99999999999999999999999999"] {
            let e = parse(&args(&["mine", "--blocks", bad])).unwrap_err();
            assert!(e.contains("bad --blocks"), "value {bad}: {e}");
        }
    }

    #[test]
    fn unknown_command_and_unknown_flag_are_typed_errors() {
        assert!(
            parse(&args(&["frobnicate"]))
                .unwrap_err()
                .contains("unknown command")
        );
        assert!(
            parse(&args(&["status", "--wat", "x"]))
                .unwrap_err()
                .contains("unknown flag")
        );
    }

    #[test]
    fn missing_flag_values_are_typed_errors() {
        assert!(
            parse(&args(&["status", "--network"]))
                .unwrap_err()
                .contains("--network")
        );
        assert!(
            parse(&args(&["status", "--data-dir"]))
                .unwrap_err()
                .contains("--data-dir")
        );
        assert!(
            parse(&args(&["mine", "--blocks"]))
                .unwrap_err()
                .contains("--blocks")
        );
    }

    // -- Phase 99d2 networking subcommands --

    #[test]
    fn serve_parses_listen_mine_and_serve_secs() {
        let a = parse(&args(&[
            "serve",
            "--network",
            "frozen-testnet",
            "--data-dir",
            "d",
            "--listen",
            "127.0.0.1:0",
            "--mine",
            "2",
            "--serve-secs",
            "5",
        ]))
        .unwrap();
        match a.command {
            Command::Serve {
                listen,
                mine,
                serve_secs,
            } => {
                assert_eq!(listen, "127.0.0.1:0");
                assert_eq!(mine, 2);
                assert_eq!(serve_secs, 5);
            }
            other => panic!("expected Serve, got {other:?}"),
        }
    }

    #[test]
    fn serve_defaults_mine_zero_and_capped_secs() {
        let a = parse(&args(&["serve", "--listen", "127.0.0.1:9"])).unwrap();
        match a.command {
            Command::Serve {
                mine, serve_secs, ..
            } => {
                assert_eq!(mine, 0);
                assert_eq!(serve_secs, DEFAULT_SERVE_SECS);
            }
            other => panic!("expected Serve, got {other:?}"),
        }
    }

    #[test]
    fn serve_requires_listen() {
        assert!(
            parse(&args(&["serve", "--data-dir", "d"]))
                .unwrap_err()
                .contains("--listen")
        );
    }

    #[test]
    fn connect_requires_peer() {
        assert!(
            parse(&args(&["connect", "--data-dir", "d"]))
                .unwrap_err()
                .contains("--peer")
        );
        let a = parse(&args(&["connect", "--peer", "127.0.0.1:5"])).unwrap();
        assert!(matches!(a.command, Command::Connect { .. }));
    }

    #[test]
    fn malformed_networking_numbers_are_typed_errors() {
        assert!(
            parse(&args(&["serve", "--listen", "x", "--mine", "abc"]))
                .unwrap_err()
                .contains("bad --mine")
        );
        assert!(
            parse(&args(&["serve", "--listen", "x", "--serve-secs", "-1"]))
                .unwrap_err()
                .contains("bad --serve-secs")
        );
    }
}
