//! `veltris-faucet` — a Veltris node that hands out test coins (Phase 126 M3).
//!
//! It is a node. It carries a full chain, synchronizes from peers, and serves
//! the relay listener, because that is the only way a transaction it signs can
//! reach the network: relay is pull, so **at least one peer must pull from
//! this faucet**, or nothing it pays ever leaves.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use veltris::econ_faucet::{Faucet, FaucetConfig, Readiness, server};
use veltris::econ_node::credential::{self, Sources};
use veltris::econ_node::{LEGACY_WALLET_WARNING, NodeConfig, WalletAccess, testnet};
use veltris::net_hardening::{Hardening, ServiceKind};

const USAGE: &str = "\
veltris-faucet — hand out coins on the Veltris private testnet

USAGE:
    veltris-faucet <COMMAND> [--dir <PATH>]

COMMANDS:
    init      Write faucet.toml next to an initialized node directory.
    check     Validate faucet.toml and the key file, without starting.
    serve     Run the faucet: node, relay listener, and HTTP front door.
    report    Summarize the audit trail: who asked, what was refused, and why.
    version   Print the build version, and exit.

OPTIONS:
    --dir <PATH>    The data directory (default: ./veltris-faucet)
    --window <SECS> With `report`: how far back to look (default 86400, 0 = all)
    --passphrase-fd <N>
                    With `serve` on an encrypted node wallet: read the wallet
                    passphrase from inherited descriptor N (0 = stdin). Never
                    the passphrase itself. NOT AVAILABLE ON WINDOWS, which
                    refuses it: use the credential file there. Without it: a
                    file named `veltris-wallet-passphrase` in the directory
                    named by $CREDENTIALS_DIRECTORY (a systemd credential on
                    Linux; the variable is read on every platform), else a
                    no-echo prompt when stdin is a terminal, else refused.
                    Refused for a plaintext wallet.
    -h, --help      This text.
    -V, --version   The build version.

The faucet is a full node. Prepare its directory with `veltris-node init
--wallet-encryption none|passphrase` first (an explicit choice; there is no
default), add at least one peer to node.toml, then `veltris-faucet init`.

To stop payouts without stopping the faucet, create the file faucet.disabled
in the data directory. The read routes keep answering and refusals are still
recorded; delete the file to resume.
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let mut dir = PathBuf::from("veltris-faucet");
    let mut command = None;
    let mut window_secs: u64 = 86_400;
    let mut passphrase_fd: Option<i32> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            // Answerable on a binary with no data directory and no key — the
            // first question of an upgrade (Phase 126 M4).
            "-V" | "--version" => {
                println!("{}", veltris::BUILD_VERSION);
                return Ok(());
            }
            "--dir" => {
                i += 1;
                dir = PathBuf::from(args.get(i).ok_or("--dir needs a path")?);
            }
            "--window" => {
                i += 1;
                window_secs = args
                    .get(i)
                    .ok_or("--window needs a number of seconds")?
                    .parse()
                    .map_err(|_| "--window needs a number of seconds")?;
            }
            "--passphrase-fd" => {
                i += 1;
                // The value is never echoed: a passphrase typed here by
                // mistake must not reach the terminal or a log.
                passphrase_fd = Some(
                    args.get(i)
                        .and_then(|v| v.parse::<i32>().ok())
                        .filter(|fd| *fd >= 0)
                        .ok_or("--passphrase-fd needs a descriptor number (0 = stdin)")?,
                );
            }
            // Never accepted, and never echoed back: it could be a secret.
            other if other.starts_with("--passphrase") => {
                return Err("a passphrase is never taken on the command line; use \
                            --passphrase-fd <N>, the systemd credential, or the prompt"
                    .to_string());
            }
            other if !other.starts_with('-') && command.is_none() => {
                command = Some(other.to_string());
            }
            other => return Err(format!("unknown option: {other}\n\n{USAGE}")),
        }
        i += 1;
    }
    if passphrase_fd.is_some() && command.as_deref() != Some("serve") {
        return Err(
            "--passphrase-fd applies only to `serve`; this command does not open the wallet"
                .to_string(),
        );
    }
    match command.as_deref() {
        None => {
            println!("{USAGE}");
            Ok(())
        }
        Some("version") => {
            println!("{}", veltris::BUILD_VERSION);
            Ok(())
        }
        Some("init") => init(&dir),
        Some("check") => check(&dir),
        Some("serve") => serve(&dir, passphrase_fd),
        Some("report") => report(&dir, window_secs),
        Some(other) => Err(format!("unknown command: {other}\n\n{USAGE}")),
    }
}

fn init(dir: &std::path::Path) -> Result<(), String> {
    if !NodeConfig::path_in(dir).exists() {
        return Err(format!(
            "there is no node.toml in {}. Run `veltris-node init --dir {} \
             --wallet-encryption none|passphrase` first — the faucet is a node, and \
             needs a node's data directory, with an explicit wallet encryption choice.",
            dir.display(),
            dir.display()
        ));
    }
    let path = FaucetConfig::path_in(dir);
    if path.exists() {
        println!("faucet.toml already exists at {}", path.display());
    } else {
        FaucetConfig::default()
            .save(&path)
            .map_err(|e| format!("{e}"))?;
        println!("wrote {}", path.display());
    }
    let cfg = FaucetConfig::load(&path).map_err(|e| format!("{e}"))?;
    let key = dir.join(&cfg.key_file);
    if key.exists() {
        println!("key file  {}", key.display());
    } else {
        println!("key file  {} (MISSING)", key.display());
        println!();
        println!("The faucet will not start without it, and there is no compiled-in");
        println!("fallback. Put 64 hex characters of signing key in that file, and");
        println!("make sure only this account can read it.");
    }
    println!();
    println!("Next: add at least one peer to node.toml, then `veltris-faucet check`.");
    Ok(())
}

fn check(dir: &std::path::Path) -> Result<(), String> {
    let cfg = FaucetConfig::load(&FaucetConfig::path_in(dir)).map_err(|e| format!("{e}"))?;
    let key_path = if cfg.key_file.is_absolute() {
        cfg.key_file.clone()
    } else {
        dir.join(&cfg.key_file)
    };
    Faucet::read_key(&key_path).map_err(|e| format!("{e}"))?;
    let node = NodeConfig::load(&NodeConfig::path_in(dir)).map_err(|e| format!("{e}"))?;

    println!("config    {}", FaucetConfig::path_in(dir).display());
    println!("key file  {} (readable)", key_path.display());
    println!("front door http://{}:{}", cfg.bind, cfg.port);
    println!(
        "payout    {} stardust per request",
        cfg.limits.payout_stardust
    );
    println!(
        "limits    address {}s, source {}s, window {} per {}s, lifetime {}",
        cfg.limits.per_address_cooldown_secs,
        cfg.limits.per_ip_cooldown_secs,
        cfg.limits.window_max_stardust,
        cfg.limits.window_secs,
        if cfg.limits.lifetime_max_stardust == 0 {
            "unbounded".to_string()
        } else {
            cfg.limits.lifetime_max_stardust.to_string()
        }
    );
    println!("dry run   {}", if cfg.dry_run { "yes" } else { "no" });
    println!(
        "retention {}",
        if cfg.limits.audit_max_age_secs == 0 {
            format!(
                "no age bound; at most {} records",
                cfg.limits.audit_retention
            )
        } else {
            format!(
                "{}s maximum age, at most {} records",
                cfg.limits.audit_max_age_secs, cfg.limits.audit_retention
            )
        }
    );
    println!(
        "front door limits {} burst, {}/s per client",
        cfg.front_door.request_burst, cfg.front_door.requests_per_sec
    );
    match cfg.forwarded_header.header_name() {
        None => println!("attribution the direct peer address; no forwarded header is read"),
        Some(h) => println!(
            "attribution {h} from {} trusted proxy address(es), rightmost untrusted entry",
            cfg.trusted_proxies.len()
        ),
    }
    let disabled = dir.join(veltris::econ_faucet::DISABLED_FILE);
    println!(
        "kill switch {} ({})",
        disabled.display(),
        if disabled.exists() {
            "PRESENT - payouts are switched off"
        } else {
            "absent - payouts are permitted"
        }
    );

    let mut warnings = Vec::new();
    if node.all_peers().is_empty() {
        warnings.push(
            "no peers are configured. Relay is pull-based, so with no peer there is \
             nothing to pull this faucet's transactions and no payout can ever reach \
             the network."
                .to_string(),
        );
    }
    if !node.services.relay_enabled {
        warnings.push(
            "services.relay_enabled is false, so peers cannot fetch transactions from \
             this faucet at all."
                .to_string(),
        );
    }
    if cfg
        .bind
        .parse::<std::net::IpAddr>()
        .map(|ip| !ip.is_loopback())
        .unwrap_or(false)
    {
        warnings.push(format!(
            "the front door binds {}, so it is reachable from outside this host. \
             Put a reverse proxy in front of it for TLS and coarse rate limiting.",
            cfg.bind
        ));
    }
    if cfg.limits.lifetime_max_stardust == 0 {
        warnings.push(
            "lifetime_max_stardust is 0, which means unbounded. The faucet will keep \
             paying until its coins run out."
                .to_string(),
        );
    }
    println!();
    for w in &warnings {
        println!("warning   {w}");
    }
    if warnings.is_empty() {
        println!("faucet.toml is valid, with nothing worth flagging.");
    } else {
        println!(
            "\nfaucet.toml is valid. {} warning(s) above.",
            warnings.len()
        );
        println!(
            "Note that configuration cannot prove a peer will actually pull from \
             this faucet — only traffic can. Watch veltris_faucet_completed_total."
        );
    }
    Ok(())
}

/// Summarize the audit trail. Read-only: it opens the ledger file, never the
/// node, so it works while the faucet is running and while it is not.
fn report(dir: &std::path::Path, window_secs: u64) -> Result<(), String> {
    let cfg = FaucetConfig::load(&FaucetConfig::path_in(dir)).map_err(|e| format!("{e}"))?;
    let path = dir.join(veltris::econ_faucet::LEDGER_FILE);
    let ledger = veltris::econ_faucet::limits::Ledger::load(&path)?;
    let now = unix_now();
    let r = ledger.abuse_report(now, window_secs);

    println!("ledger    {}", path.display());
    if window_secs == 0 {
        println!("window    everything retained");
    } else {
        println!("window    last {window_secs}s");
    }
    println!("records   {}", r.considered);
    println!(
        "retention {}",
        if cfg.limits.audit_max_age_secs == 0 {
            "no age bound; audit_retention is the only limit".to_string()
        } else {
            format!(
                "{}s maximum age, at most {} records",
                cfg.limits.audit_max_age_secs, cfg.limits.audit_retention
            )
        }
    );
    if r.considered == 0 {
        println!();
        println!("Nothing in this window. That is a fact about the window, not about the");
        println!("faucet: records older than the retention period no longer exist.");
        return Ok(());
    }

    println!();
    println!("refusals by reason");
    if r.denials_by_reason.is_empty() {
        println!("  (none)");
    }
    for (reason, count) in &r.denials_by_reason {
        println!("  {reason:<20} {count}");
    }

    let show = |title: &str, rows: &[(String, veltris::econ_faucet::limits::Activity)]| {
        println!();
        println!("{title}");
        println!("  {:<52} {:>7} {:>7}", "", "granted", "refused");
        for (key, a) in rows.iter().take(10) {
            println!(
                "  {:<52} {:>7} {:>7}",
                shorten(key, 52),
                a.granted,
                a.denied
            );
        }
        if rows.len() > 10 {
            println!("  ... and {} more", rows.len() - 10);
        }
    };
    show("busiest sources", &r.sources);
    show("busiest addresses", &r.addresses);

    println!();
    println!("A single busy source is the ordinary shape of a faucet behind a reverse");
    println!("proxy, not evidence of abuse. Check trusted_proxies in faucet.toml before");
    println!("reading anything into it.");
    Ok(())
}

fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max - 1).collect();
    format!("{head}~")
}

fn serve(dir: &std::path::Path, passphrase_fd: Option<i32>) -> Result<(), String> {
    // Classify the wallet, obtain its passphrase if it is encrypted (Stage 4:
    // from the one source this invocation has, read once), and open: one
    // startup, so any refusal along it is reported the same way.
    let opened = Faucet::wallet_access(dir)
        .map_err(|e| format!("{e}"))
        .and_then(|access| {
            credential::obtain(
                &Sources::from_process(passphrase_fd),
                access.passphrase_purpose(),
            )
            .map_err(|e| format!("{e}"))
        })
        .and_then(|passphrase| Faucet::open_with(dir, passphrase).map_err(|e| format!("{e}")));
    let mut faucet = match opened {
        Ok(f) => f,
        Err(e) => {
            // The four states, at their first opportunity to be reported: this
            // is `failed`, and it is terminal.
            eprintln!("state     failed");
            return Err(e);
        }
    };
    // Every start, like the node's own (M-13 OPEN-2).
    if faucet.node_mut().wallet_access() == WalletAccess::LegacyPlaintext {
        eprintln!("warning: {LEGACY_WALLET_WARNING}");
    }
    let bound = faucet.start().map_err(|e| format!("{e}"))?;
    let cfg = faucet.config().clone();

    println!(
        "veltris-faucet {} — {}",
        veltris::BUILD_VERSION,
        testnet::NETWORK_ID
    );
    for addr in &bound {
        println!("listening {addr}");
    }
    if cfg.dry_run {
        println!("mode      DRY RUN — transactions are signed but never submitted");
    }

    // Reconcile before serving anything: a payout left in flight by the last
    // run is decided here, not while a caller is waiting.
    let now = unix_now();
    faucet.reconcile(now).map_err(|e| format!("{e}"))?;
    let recovered = faucet.ledger().counters().recovery.clone();
    if !recovered.is_empty() {
        let mut parts: Vec<String> = recovered.iter().map(|(k, v)| format!("{k} {v}")).collect();
        parts.sort();
        println!("recovered {}", parts.join(", "));
    }
    faucet.refresh_readiness();
    report_state(faucet.readiness());

    // Enforce the retention period before serving. A faucet idle for a month
    // must not keep the month before it merely because nothing happened.
    let dropped = faucet.enforce_retention(now);
    if dropped > 0 {
        println!("retention dropped {dropped} audit record(s) past their maximum age");
    }

    // The front door's bounds come from `faucet.toml` (Phase 127 M5). They used
    // to be the compiled defaults with no route to them at all, which meant an
    // operator under attack could only narrow them by rebuilding.
    let limits = veltris::net_hardening::HardeningLimits {
        request_burst: cfg.front_door.request_burst,
        requests_per_sec: cfg.front_door.requests_per_sec,
        ..Default::default()
    };
    let policy = server::SourcePolicy::from_config(&cfg);
    let shared: server::SharedFaucet = Arc::new(Mutex::new(faucet));
    let hardening =
        Hardening::shared(ServiceKind::JsonRpc, limits).map_err(|e| format!("{e:?}"))?;
    let http = server::FaucetServer::bind_hardened(
        Arc::clone(&shared),
        &format!("{}:{}", cfg.bind, cfg.port),
        server::DEFAULT_WORKERS,
        Arc::clone(&hardening),
        policy,
    )
    .map_err(|e| format!("could not bind the faucet front door: {e}"))?;
    println!("front door http://{}", http.addr());
    println!("(press Ctrl-C to stop)");

    let running = Arc::new(AtomicBool::new(true));
    {
        let running = Arc::clone(&running);
        let _ = ctrlc::set_handler(move || running.store(false, Ordering::SeqCst));
    }

    let mut last_state = String::new();
    let mut last_reconcile = Instant::now();
    while running.load(Ordering::SeqCst) {
        {
            let mut guard = match shared.lock() {
                Ok(g) => g,
                Err(_) => break,
            };
            let synced = guard.node_mut().sync_once().is_ok();
            let _ = guard.node_mut().relay_once();
            let _ = guard.node_mut().index_once();
            guard.note_sync(synced);
            // Reconciliation is cheap and idempotent; running it periodically is
            // what turns "admitted but never propagated" into a rebroadcast
            // rather than a silent loss.
            if last_reconcile.elapsed() >= Duration::from_secs(30) {
                let _ = guard.reconcile(unix_now());
                last_reconcile = Instant::now();
            }
            let state = guard.readiness().label().to_string();
            if state != last_state {
                report_state(guard.readiness());
                last_state = state;
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }

    println!("stopping...");
    http.shutdown();
    match Arc::try_unwrap(shared) {
        Ok(m) => match m.into_inner() {
            Ok(f) => f.shutdown().map_err(|e| format!("{e}"))?,
            Err(_) => return Err("the faucet was left in an unusable state".to_string()),
        },
        Err(_) => return Err("a worker outlived the shutdown".to_string()),
    }
    println!("stopped cleanly");
    Ok(())
}

fn report_state(readiness: &Readiness) {
    match readiness {
        Readiness::Ready => println!("state     ready"),
        Readiness::Synchronizing { height, detail } => {
            println!("state     synchronizing (height {height}) — {detail}")
        }
        Readiness::Degraded { detail } => println!("state     degraded — {detail}"),
        Readiness::Failed { detail } => println!("state     failed — {detail}"),
        Readiness::Disabled { detail } => println!("state     disabled — {detail}"),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
