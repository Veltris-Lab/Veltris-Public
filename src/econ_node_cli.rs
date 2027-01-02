//! `veltris-node` — the private economic testnet node (Phase 121).
//!
//! One binary, five verbs, no hidden state. Everything it does is
//! [`veltris::econ_node`]; this file is argument parsing, a run loop, and
//! output.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use veltris::econ_chain::ChainAccess;
use veltris::econ_node::config::LogLevel;
use veltris::econ_node::credential::{self, Sources};
use veltris::econ_node::wallet_policy::{self, WalletFile};
use veltris::econ_node::{
    LEGACY_WALLET_WARNING, NetworkProfile, Node, NodeConfig, NodeError, PassphrasePurpose,
    Transport, WalletAccess, WalletEncryption, configured_payout, testnet,
};
use veltris::econ_wallet_store::Passphrase;

const USAGE: &str = "\
veltris-node — Veltris private economic testnet

USAGE:
    veltris-node <COMMAND> [--dir <PATH>] [OPTIONS]

COMMANDS:
    init      Prepare a data directory: config, wallet, key. A new directory
              needs --wallet-encryption. Safe to re-run.
    start     Run the node: serve peers, sync, optionally mine.
    status    Print the node's state and exit.
    check     Validate node.toml and report problems, without starting.
    verify-chain
              Deeply verify the chain in this data directory and exit, without
              starting. Checks every persisted block body -- record CRC, the
              header and body decode, the Merkle binding, and that each record's
              key equals the recomputed proof-of-work hash -- and then replays
              the economic branch from genesis and requires it to reproduce the
              persisted UTXO state and issuance. Opening a chain does NOT do
              either of these: a chain can open and report a correct height and
              tip with no body ever validated. Read-only; writes nothing and
              takes the chain only as a reader. Needs the node stopped.
    export-static
              Write a publishable snapshot of this chain: --out <DIR>, and
              optionally --recent <N> blocks (default 25). Produces
              index.html and chain.json. The page is self-contained with no
              scripts and no external requests, and neither file carries a
              wallet, an address, a peer, a port or a path on this computer,
              so publishing them to a static host exposes nothing of it.
              Both say plainly that they are a snapshot and when it was
              taken. Read-only; needs the node stopped.
    genesis   Print this network's genesis and allocation, and exit.
    address   Print the node wallet's payout address, and exit.
    send      Pay from the running node's wallet: --to <ADDRESS> --amount <VLTR>.
    tx        What became of one transaction: --txid <64 hex>. Reports
              confirmed (with height and depth), in this node's mempool, or
              not found by this node. Needs the node running, and refuses
              rather than guessing if the node has no transaction index.
    wallet verify-backup
              Check a wallet BACKUP file: --file <path>. Says whether it
              opens and prints the addresses it controls, so you can compare
              them with `address`. Opens nothing else -- not your live
              wallet, not the chain -- and takes no lock. A Veltris wallet
              has no seed phrase: the file is the only copy, so this is the
              whole of recovery.
    wallet encrypt
              Encrypt an existing plaintext wallet (the node must be
              stopped). Writes a PLAINTEXT backup first, which you must
              acknowledge; then sets [wallet] encryption = \"passphrase\".
              Finishes an interrupted migration. Nothing else migrates.
    wallet decrypt
              Write an encrypted wallet back as PLAINTEXT (node stopped).
              Set [wallet] encryption = \"none\" in node.toml first; needs
              --write-plaintext. Keeps the encrypted original as
              wallet.vwlt.encrypted-backup-<UTC>. Never edits node.toml.
    version   Print the build version, and exit.

OPTIONS:
    --dir <PATH>      Data directory (default: veltris-testnet)
    --wallet-encryption <none|passphrase>
                      With `init`: how a new directory's wallet is stored.
                      Required for a new directory; there is no default.
                      `none` is a plaintext wallet. `passphrase` creates it
                      encrypted, from a passphrase given as below.
                      Never takes a passphrase itself.
    --passphrase-fd <N>
                      With `init`, `start`, `status` or `address` on an
                      encrypted wallet: read the passphrase from inherited
                      descriptor N (0 = stdin) to end of file. Never the
                      passphrase itself. NOT AVAILABLE ON WINDOWS, which
                      refuses it: use the credential file there. Without it:
                      a file named `veltris-wallet-passphrase` in the
                      directory named by $CREDENTIALS_DIRECTORY (a systemd
                      credential on Linux; the variable is read on every
                      platform), else a no-echo prompt when stdin is a
                      terminal, else refused. Refused for a plaintext wallet.
    --plaintext-backup <PATH>
                      With `wallet encrypt`: write the plaintext backup here
                      (a new file) instead of
                      wallet.vwlt.plaintext-backup-<UTC> beside the wallet.
    --acknowledge-plaintext-backup
                      With `wallet encrypt` when stdin is not a terminal:
                      acknowledge the plaintext backup. At a terminal you
                      type `write plaintext backup` instead.
    --observe         With `init`: switch the read-only operator surface on in
                      the config this run writes (/health /status /metrics,
                      bound to 127.0.0.1). The default stays off. Without it
                      `status` cannot verify a running node and reports
                      neither peers nor synchronization state. Carries no
                      address, balance or key.
    --write-plaintext With `wallet decrypt`: required, in every mode, to write
                      the wallet's keys unencrypted. At a terminal you also
                      type `write plaintext wallet`.
    --network <ID>    With `init` or `genesis`: the network. Default: the
                      public testnet (veltris-public-testnet-1) once this
                      build carries its genesis and seeds, until then
                      veltris-private-testnet-1. Other commands read it
                      from node.toml.
    --peer <ADDR>     Add a block/header peer (repeatable). Overrides the file.
    --relay-peer <A>  Add a transaction-relay peer (repeatable). Needed only
                      when a peer runs relay on a non-default port.
    --mine            Mine while running.
    --no-mine         Do not mine, whatever the config says.
    --blocks <N>      With `start`: stop after N blocks (0 = run until stopped).
    --no-hardening    Widen the connection bounds (they are never removed).
    --to <ADDRESS>    With `send`: the destination address.
    --amount <VLTR>   With `send`: the amount, at most 8 decimal places.
    --fee <VLTR>      With `send`: an explicit fee (default: the minimum relay
                      fee for the exact size; at most 1 VLTR).
    --wait <SECS>     With `send`: how long to wait for the node's answer
                      (default 30; 0 = queue and return).
    -h, --help        This text.
    -V, --version     The build version.

`start` output obeys `log_level` in node.toml — error, warn, info (default), or
debug. Every other command prints what it was asked for, whatever the level:
they are questions, not logs.

`send` needs the node to be running: it queues a request in the data
directory, and the node — the only process that holds the wallet — plans,
signs, and submits it. Run it as the account that runs the node. Exit status:
0 submitted, 1 refused or error, 2 still queued when --wait ran out.
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return;
    }
    // Before argument parsing, and without a data directory: "which build is
    // this?" must be answerable on a binary that has never been configured —
    // it is the first question of an upgrade and the last of a rollback.
    if args.iter().any(|a| a == "-V" || a == "--version") {
        print_version();
        return;
    }
    if let Err(message) = run(&args) {
        eprintln!("error: {message}");
        std::process::exit(1);
    }
}

struct Options {
    dir: PathBuf,
    network: Option<String>,
    peers: Vec<String>,
    relay_peers: Vec<String>,
    mine: Option<bool>,
    blocks: u64,
    hardening: Option<bool>,
    to: Option<String>,
    amount: Option<String>,
    fee: Option<String>,
    wait: u64,
    wallet_encryption: Option<WalletEncryption>,
    passphrase_fd: Option<i32>,
    plaintext_backup: Option<PathBuf>,
    acknowledge_plaintext_backup: bool,
    /// `init --observe`: turn the read-only operator surface on in the config
    /// this run writes.
    ///
    /// THE DEFAULT STAYS OFF. `ServicesSettings::default()` keeps
    /// `observe_enabled = false` -- "a node that nobody monitors should not be
    /// carrying a listener nobody asked for" -- and that decision is not
    /// touched here. This flag exists because a PARTICIPANT needs the
    /// opposite: with the surface off, `veltris status` can only say that
    /// something holds the port, which proves nothing about what it is, and it
    /// shows neither peer count nor synchronization state on a perfectly
    /// healthy node. Measured on 2026-12-31: with it on, the same node reports
    /// `running -- 0.1.37 up 19s`, `peers 0 configured, 0 connected` and `sync
    /// not synchronizing -- no peer is connected`.
    ///
    /// IT EXPOSES NOTHING NEW. The surface binds to 127.0.0.1, is read-only,
    /// and its whole body is network and chain telemetry -- no address, no
    /// balance, no key, nothing from the wallet. Checked against a live node
    /// rather than assumed.
    observe: bool,
    write_plaintext: bool,
    /// `--txid`, for the `tx` verb.
    txid: Option<String>,
    /// `--file`, for `wallet verify-backup`.
    verify_file: Option<PathBuf>,
    /// `--out`, for `export-static`: where the snapshot files are written.
    out_dir: Option<PathBuf>,
    /// `--recent`, for `export-static`: how many of the newest blocks to list.
    recent: Option<usize>,
}

/// How many blocks `export-static` lists when `--recent` is not given.
const DEFAULT_RECENT_BLOCKS: usize = 25;

fn parse(args: &[String]) -> Result<(String, Options), String> {
    let command = args[0].clone();
    let mut opts = Options {
        dir: PathBuf::from("veltris-testnet"),
        network: None,
        peers: Vec::new(),
        relay_peers: Vec::new(),
        mine: None,
        blocks: 0,
        hardening: None,
        to: None,
        amount: None,
        fee: None,
        wait: 30,
        wallet_encryption: None,
        passphrase_fd: None,
        plaintext_backup: None,
        acknowledge_plaintext_backup: false,
        observe: false,
        write_plaintext: false,
        txid: None,
        verify_file: None,
        out_dir: None,
        recent: None,
    };
    // `wallet` takes a sub-command: `wallet encrypt`.
    let (command, mut i) = if command == "wallet" {
        match args.get(1).map(String::as_str) {
            Some("encrypt") => ("wallet encrypt".to_string(), 2),
            Some("decrypt") => ("wallet decrypt".to_string(), 2),
            Some("verify-backup") => ("wallet verify-backup".to_string(), 2),
            _ => {
                return Err(
                    "`wallet` needs a sub-command: `wallet encrypt`, `wallet decrypt` or \
                     `wallet verify-backup`"
                        .to_string(),
                );
            }
        }
    } else {
        (command, 1)
    };
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                i += 1;
                opts.dir = PathBuf::from(args.get(i).ok_or("--dir needs a path")?);
            }
            "--network" => {
                i += 1;
                opts.network = Some(args.get(i).ok_or("--network needs an id")?.clone());
            }
            "--peer" => {
                i += 1;
                opts.peers
                    .push(args.get(i).ok_or("--peer needs an address")?.clone());
            }
            "--relay-peer" => {
                i += 1;
                opts.relay_peers
                    .push(args.get(i).ok_or("--relay-peer needs an address")?.clone());
            }
            "--blocks" => {
                i += 1;
                opts.blocks = args
                    .get(i)
                    .ok_or("--blocks needs a number")?
                    .parse()
                    .map_err(|_| "--blocks needs a number")?;
            }
            "--to" => {
                i += 1;
                opts.to = Some(args.get(i).ok_or("--to needs an address")?.clone());
            }
            "--txid" => {
                i += 1;
                opts.txid = Some(args.get(i).ok_or("--txid needs a transaction id")?.clone());
            }
            "--file" => {
                i += 1;
                opts.verify_file = Some(PathBuf::from(args.get(i).ok_or("--file needs a path")?));
            }
            "--out" => {
                i += 1;
                opts.out_dir = Some(PathBuf::from(args.get(i).ok_or("--out needs a directory")?));
            }
            "--recent" => {
                i += 1;
                let n: usize = args
                    .get(i)
                    .ok_or("--recent needs a number of blocks")?
                    .parse()
                    .map_err(|_| "--recent needs a number of blocks")?;
                if n == 0 {
                    return Err("--recent 0 would publish a chain with no blocks in it".to_string());
                }
                opts.recent = Some(n);
            }
            "--amount" => {
                i += 1;
                opts.amount = Some(args.get(i).ok_or("--amount needs a VLTR amount")?.clone());
            }
            "--fee" => {
                i += 1;
                opts.fee = Some(args.get(i).ok_or("--fee needs a VLTR amount")?.clone());
            }
            "--wait" => {
                i += 1;
                opts.wait = args
                    .get(i)
                    .ok_or("--wait needs a number of seconds")?
                    .parse()
                    .map_err(|_| "--wait needs a number of seconds")?;
            }
            "--wallet-encryption" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--wallet-encryption needs `none` or `passphrase`")?;
                opts.wallet_encryption = Some(WalletEncryption::parse(v).ok_or_else(|| {
                    format!(
                        "--wallet-encryption takes `none` or `passphrase`, not `{}`",
                        v.chars().take(32).collect::<String>()
                    )
                })?);
            }
            "--passphrase-fd" => {
                i += 1;
                // The value is never echoed: a passphrase typed here by
                // mistake must not reach the terminal or a log.
                let fd = args
                    .get(i)
                    .and_then(|v| v.parse::<i32>().ok())
                    .filter(|fd| *fd >= 0)
                    .ok_or("--passphrase-fd needs a descriptor number (0 = stdin)")?;
                opts.passphrase_fd = Some(fd);
            }
            // Never accepted, and never echoed back: it could be a secret.
            other if other.starts_with("--passphrase") => {
                return Err("a passphrase is never taken on the command line; use \
                            --passphrase-fd <N>, the systemd credential, or the prompt"
                    .to_string());
            }
            "--plaintext-backup" => {
                i += 1;
                opts.plaintext_backup = Some(PathBuf::from(
                    args.get(i).ok_or("--plaintext-backup needs a path")?,
                ));
            }
            "--acknowledge-plaintext-backup" => opts.acknowledge_plaintext_backup = true,
            "--observe" => opts.observe = true,
            "--write-plaintext" => opts.write_plaintext = true,
            "--mine" => opts.mine = Some(true),
            "--no-mine" => opts.mine = Some(false),
            "--no-hardening" => opts.hardening = Some(false),
            other => return Err(format!("unknown option: {other}")),
        }
        i += 1;
    }
    Ok((command, opts))
}

fn run(args: &[String]) -> Result<(), String> {
    let (command, opts) = parse(args)?;
    // Refused rather than ignored: on any other command it would look like it
    // chose a network, while the node actually runs whatever node.toml says.
    if opts.network.is_some() && !matches!(command.as_str(), "init" | "genesis") {
        return Err(
            "--network applies only to `init` and `genesis`; other commands read \
             the network from node.toml"
                .to_string(),
        );
    }
    if opts.wallet_encryption.is_some() && command != "init" {
        return Err(
            "--wallet-encryption applies only to `init`; other commands use the \
             policy node.toml records"
                .to_string(),
        );
    }
    if opts.passphrase_fd.is_some()
        && !matches!(
            command.as_str(),
            "init" | "start" | "status" | "address" | "wallet encrypt" | "wallet decrypt"
        )
    {
        return Err(
            "--passphrase-fd applies only to `init`, `start`, `status`, `address`, \
             `wallet encrypt` and `wallet decrypt`; this command does not open the wallet"
                .to_string(),
        );
    }
    if (opts.plaintext_backup.is_some() || opts.acknowledge_plaintext_backup)
        && command != "wallet encrypt"
    {
        return Err(
            "--plaintext-backup and --acknowledge-plaintext-backup apply only to \
             `wallet encrypt`"
                .to_string(),
        );
    }
    if opts.write_plaintext && command != "wallet decrypt" {
        return Err("--write-plaintext applies only to `wallet decrypt`".to_string());
    }
    match command.as_str() {
        "genesis" => print_genesis(&genesis_profile(&opts)?),
        "version" => {
            print_version();
            Ok(())
        }
        "init" => {
            let profile = requested_profile(&opts)?;
            // What init will do with the wallet decides which passphrase it
            // needs, if any — known before anything is read or written.
            let access = Node::init_access(&opts.dir, &profile, opts.wallet_encryption)
                .map_err(|e| format!("{e}"))?;
            let passphrase = passphrase_for(&opts, access)?;
            let (config, address, created) =
                Node::init_for_with(&opts.dir, &profile, opts.wallet_encryption, passphrase)
                    .map_err(|e| format!("{e}"))?;
            // An existing directory keeps its own network, so asking for another
            // one must not look like it succeeded.
            if let Some(id) = &opts.network
                && config.network != *id
            {
                return Err(format!(
                    "{} is already initialized for network `{}`, not `{id}`. A data \
                     directory belongs to one network; use a new one.",
                    opts.dir.display(),
                    config.network
                ));
            }
            // `--observe`: turn the read-only surface on in the config this
            // run just wrote, and say so on stdout so it is never a silent
            // change. Done HERE rather than by changing
            // `ServicesSettings::default()`, because off-by-default is a
            // deliberate decision for operators and it stands untouched; and
            // done by the node rather than by the launcher, because the
            // launcher writes no config and a second writer of node.toml is a
            // second thing that can disagree with the first.
            if opts.observe {
                let path = NodeConfig::path_in(&opts.dir);
                let mut cfg = NodeConfig::load(&path).map_err(|e| format!("{e}"))?;
                if !cfg.services.observe_enabled {
                    cfg.services.observe_enabled = true;
                    cfg.save(&path).map_err(|e| format!("{e}"))?;
                }
                println!(
                    "observe        on, http://{}:{} (/health /status /metrics, read-only)",
                    cfg.services.observe_bind, cfg.services.observe_port
                );
            }
            println!(
                "{} {}",
                if created {
                    "initialized"
                } else {
                    "already set up"
                },
                opts.dir.display()
            );
            println!("network        {}", config.network);
            println!(
                "wallet         {}",
                match config.wallet_encryption() {
                    Some(w) => format!("encryption {}", w.as_str()),
                    None => "plaintext, no [wallet] policy (legacy)".to_string(),
                }
            );
            println!("payout address {}", address.encode());
            warn_if_legacy(&config);
            println!(
                "config         {}",
                NodeConfig::path_in(&opts.dir).display()
            );
            println!();
            println!("Next: veltris-node start --dir {}", opts.dir.display());
            Ok(())
        }
        "address" => {
            let config = Node::load_initialized(&opts.dir).map_err(|e| format!("{e}"))?;
            // THE SAME THREE OUTCOMES AS `status` (Codex finding C2). This was
            // `if wallet_is_held(&config)`, so a probe failure fell into the
            // branch that waits for a node to answer, and a wallet command
            // holding the lock was called the running node. Everything below
            // this match opens the wallet and may read a passphrase, so a
            // holder that is not identified must stop here rather than
            // contend for a wallet another process has.
            match node_presence(&opts, &config) {
                NodePresence::RespondingNode(answer) => {
                    // The running node holds the wallet: it answers, and
                    // nothing here opens the wallet or reads a passphrase.
                    warn_if_legacy(&config);
                    let address = answer
                        .wallet_address
                        .ok_or("the running node did not report its wallet address")?;
                    println!("{address}");
                    return Ok(());
                }
                NodePresence::HeldByUnidentified { holder, reason } => {
                    return Err(held_by_unidentified_message(&opts, holder, &reason));
                }
                NodePresence::ProbeFailed { reason } => {
                    return Err(probe_failed_message(&opts, &reason));
                }
                NodePresence::NoHolder => {}
            }
            let access = Node::wallet_access_for(&config).map_err(|e| format!("{e}"))?;
            let passphrase = passphrase_for(&opts, access)?;
            let (config, address, _) =
                Node::init_existing_with(&opts.dir, passphrase).map_err(|e| format!("{e}"))?;
            warn_if_legacy(&config);
            println!("{}", address.encode());
            Ok(())
        }
        "status" => {
            let config = Node::load_initialized(&opts.dir).map_err(|e| format!("{e}"))?;
            // THE WALLET LOCK IS A PROBE, AND A PROBE IS NOT A DECISION.
            //
            // A node that is starting takes the CHAIN lock first and the
            // WALLET lock afterwards, with the whole header-and-economic-store
            // load in between. A `status` that lands in that window sees an
            // unheld wallet, concludes that no node is running, and then tries
            // to open the chain the node already has — so the answer it used to
            // print was
            //
            //     error: the chain in this data directory could not be opened
            //     (LockContention(...)). If another node is already running on
            //     it, stop that one first.
            //
            // about a node it could simply have asked. Both outcomes of the
            // probe are therefore allowed to change their mind: contention
            // falls back to asking, below.
            //
            // AND THE PROBE NOW HAS THREE OUTCOMES, NOT TWO (Codex finding
            // C2). It was `if wallet_is_held(&config)`, a bool from
            // `.is_err()`, so a probe failure took this branch and waited for
            // an answer from a node that need not exist.
            match node_presence(&opts, &config) {
                NodePresence::RespondingNode(answer) => {
                    warn_if_legacy(&config);
                    let view = answer
                        .status
                        .ok_or("the running node did not report its status")?;
                    print_status_view(&view);
                    return Ok(());
                }
                NodePresence::HeldByUnidentified { holder, reason } => {
                    warn_if_legacy(&config);
                    return Err(held_by_unidentified_message(&opts, holder, &reason));
                }
                NodePresence::ProbeFailed { reason } => {
                    return Err(probe_failed_message(&opts, &reason));
                }
                NodePresence::NoHolder => {}
            }
            // THE WAIT BELOW IS ONLY EVER ENTERED WHEN NO NODE HOLDS THE
            // WALLET, which the probe above has just established. So it costs
            // a running node's operator nothing: that case returned already.
            // What is left is a chain lock held by something that has not
            // reached a wallet, and two things do that -- a node in the few
            // hundred milliseconds between its two locks, and a READER
            // (another `status`, a `check`) which holds the chain briefly and
            // never touches the wallet at all. Riding the reader out is the
            // right answer for it and harmless for the node.
            // READ-ONLY: this is a report. See `open_detail_with_access`.
            let node =
                match open_detail_with_access(&opts, STATUS_CHAIN_WAIT, ChainAccess::ReadOnly) {
                    Ok(n) => n,
                    Err(OpenFailure::Node(e)) if e.is_lock_contention() => {
                        warn_if_legacy(&config);
                        return status_when_chain_stayed_held(&opts, &config);
                    }
                    Err(e) => return Err(e.into_message()),
                };
            if node.wallet_access() == WalletAccess::LegacyPlaintext {
                eprintln!("warning: {LEGACY_WALLET_WARNING}");
            }
            print_status(&node)?;
            node.shutdown().map_err(|e| format!("{e}"))
        }
        "tx" => tx(&opts),
        "check" => check(&opts),
        "verify-chain" => verify_chain(&opts),
        "export-static" => export_static(&opts),
        "wallet verify-backup" => wallet_verify_backup(&opts),
        "wallet encrypt" => wallet_encrypt(&opts),
        "wallet decrypt" => wallet_decrypt(&opts),
        "send" => send(&opts),
        "start" => start(&opts),
        other => Err(format!("unknown command: {other}\n\n{USAGE}")),
    }
}

/// How long `status` waits for a contended chain lock before deciding who has
/// it. Reached only when the wallet lock is free — see the `status` verb.
///
/// WHY THIS NUMBER. A reader's whole hold is one chain open, measured on this
/// host at 13 to 91 ms over four clean observations, with the whole `status`
/// command taking 86 to 212 ms (evidence/75-lock-hold-measured.txt). Two
/// seconds is about twenty-two times the longest hold seen — headroom for a
/// slower disk or a larger chain, since a reader's hold grows with the stores
/// it loads. It is not a wait for a NODE to finish
/// starting — a node holds the lock for its whole life, so no budget would
/// ever see it let go, and the answer in that case is to ask the node rather
/// than to wait longer. Raising this number would therefore not fix anything;
/// it would only make the honest "unknown" below slower to arrive.
const STATUS_CHAIN_WAIT: Duration = Duration::from_secs(2);

/// `status` when the chain lock was still held after [`STATUS_CHAIN_WAIT`].
///
/// WHY THIS IS NOT JUST "ASK THE NODE". Until 2026-12-01 it was: contention
/// fell straight through to a `status_from_running_node` helper, since folded
/// into this function, which queues a query and waits [`QUERY_WAIT_SECS`] for
/// an answer. That is right for a node and
/// wrong for everything else, and it reported the failure IN THE WALLET'S
/// WORDS — "another Veltris process holds this directory's wallet" — when the
/// wallet was free and the chain was what was held. A `status` racing another
/// `status` therefore waited thirty seconds for an answer that could never
/// come and then blamed the wrong file.
///
/// The discriminator is the wallet lock, and it is reliable in this
/// direction: a node holds its wallet open for as long as it runs
/// (`Wallet::open` keeps the lock in the returned wallet), and it takes it
/// within milliseconds of the chain. So after the wait:
///
/// * the wallet is now held — a node got past its startup window while we
///   waited. It is a node, it answers queries, and the wallet wording is
///   true. Ask it.
/// * the wallet is still free — whatever holds the chain is not a node that
///   is starting. Its state is UNKNOWN, and this says so rather than
///   inventing either answer.
fn status_when_chain_stayed_held(opts: &Options, config: &NodeConfig) -> Result<(), String> {
    match node_presence(opts, config) {
        NodePresence::RespondingNode(answer) => {
            let view = answer
                .status
                .ok_or("the running node did not report its status")?;
            print_status_view(&view);
            return Ok(());
        }
        NodePresence::HeldByUnidentified { holder, reason } => {
            return Err(held_by_unidentified_message(opts, holder, &reason));
        }
        NodePresence::ProbeFailed { reason } => {
            return Err(probe_failed_message(opts, &reason));
        }
        NodePresence::NoHolder => {}
    }
    Err(format!(
        "a process has held the chain in {} for over {}s without opening its wallet, so \
         whether a node is running here is UNKNOWN. This does not say that one is. A node \
         takes the chain first and its wallet immediately afterwards, so a holder that never \
         reaches the wallet is not a node starting up: it is more likely another \
         `veltris-node status` or `veltris-node check` on the same directory, or a process \
         that has stopped making progress. Nothing is wrong with the wallet or the chain — do \
         not delete a lock file and do not restore a backup. Run this again; if it keeps \
         saying this, find the process that has {} open.",
        opts.dir.display(),
        STATUS_CHAIN_WAIT.as_secs(),
        opts.dir.display()
    ))
}

/// A 32-byte identity as lower-case hex, the form every other Veltris surface
/// prints, so an operator can compare it against a recorded value by eye.
fn hex32(bytes: &[u8; 32]) -> String {
    use core::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// `verify-chain`: deep verification of what is on disk, and the answer to a
/// question `status` cannot answer.
///
/// WHY THIS EXISTS. Opening a chain validates less than an operator assumes. The
/// load path replays header proof-of-work and checks each store's own checksum,
/// so a header whose nonce was altered is refused -- but bodies are indexed on
/// frame integrity alone, and the deep parse is left to whoever later reads one.
/// A chain will therefore open, report the right height and tip, and answer
/// `status` without a single body having been validated against its header. The
/// two mechanisms that do validate -- `verify_bodies` and `verify_replay` --
/// already existed in the library and nothing reachable from the command line
/// called either of them. This calls both.
///
/// It does NOT open the wallet. The chain is what is being verified, so the
/// wallet policy, the passphrase and the wallet lock are all irrelevant here;
/// requiring a passphrase to check a chain would be a reason not to check it.
/// The chain is taken as a READER (`ChainAccess::ReadOnly`), so nothing on disk
/// is created, recovered, modified or deleted -- including the torn-tail recovery
/// that a read-write open would perform.
fn verify_chain(opts: &Options) -> Result<(), String> {
    let config = Node::load_initialized(&opts.dir).map_err(|e| format!("{e}"))?;
    let profile = config.profile().map_err(|e| format!("{e}"))?;
    let chain_config = profile.chain_config().map_err(|e| format!("{e}"))?;
    let chain = veltris::econ_chain::EconomicChain::open_within_with_access(
        chain_config,
        &config.chain_dir(),
        STATUS_CHAIN_WAIT,
        ChainAccess::ReadOnly,
    )
    .map_err(|e| {
        format!(
            "the chain in this data directory could not be opened ({e}). If a node \
             is running on it, stop that one first."
        )
    })?;

    let s = chain.status();
    println!("dir        {}", opts.dir.display());
    println!("network    {}", config.network);
    println!("genesis    {}", hex32(&s.genesis_hash));
    println!(
        "height     {} tip {}",
        s.header_tip.height,
        hex32(&s.header_tip.hash)
    );
    println!(
        "economic   height {} tip {}",
        s.economic_tip.height,
        hex32(&s.economic_tip.hash)
    );
    println!("issuance   {} stardust", s.economic_tip.cumulative_issuance);
    println!("chain work {}", s.header_tip.total_work.to_hex());
    println!("utxo root  {}", hex32(&s.economic_tip.utxo_commitment));
    println!("bodies     {} persisted", chain.persisted_body_count());
    println!();

    // 1. Every body, deeply: CRC, decode, Merkle binding, and the record key
    //    against the recomputed proof-of-work hash.
    match chain.verify_bodies() {
        Ok(n) => println!(
            "bodies     VERIFIED -- {n} body/bodies: record CRC, header and body \
             decode, Merkle root bound to the header, and each key equal to the \
             recomputed proof-of-work hash"
        ),
        Err(e) => {
            return Err(format!(
                "bodies     FAILED -- {e}\n\nThe chain was NOT changed. A body that \
                 fails here is not repairable by restarting: the bytes on disk are \
                 not what the header commits to."
            ));
        }
    }

    // 2. The economic transition, re-derived rather than trusted: replay the
    //    active branch from genesis and require it to reproduce the persisted
    //    UTXO set and issuance, and the economic tip to sit on the header chain.
    match chain.verify_replay() {
        Ok(()) => println!(
            "economics  VERIFIED -- replaying the active branch from genesis \
             reproduces the persisted UTXO state, the recorded issuance and the \
             tip linkage"
        ),
        Err(e) => {
            return Err(format!(
                "economics  FAILED -- {e}\n\nThe chain was NOT changed. The stored \
                 economic state does not follow from the blocks that are stored \
                 with it."
            ));
        }
    }

    println!();
    println!("This chain is internally consistent: the bodies are the ones the headers");
    println!("commit to, and the economic state is the one those bodies produce.");
    println!("Nothing was written and no recovery was performed.");
    Ok(())
}

/// `export-static --out <dir>`: a snapshot of this chain that can be published
/// as plain files, with nothing of the operator's computer in it.
///
/// WHY NOT THE EXISTING EXPLORER. There is one in the tree and it serves a
/// wallet send form from an HTTP listener. Publishing that means publishing a
/// spending interface and an open port on the owner's machine, which is a
/// steep price for wanting a block explorer. This writes files instead: the
/// snapshot goes to a static host, the host serves it, and the owner's computer
/// is never reachable from the page.
///
/// WHAT IS DELIBERATELY ABSENT FROM THE OUTPUT, and why each one:
///
/// * The wallet. No balance, no address, not even that a wallet exists.
///   `status` prints a balance because `status` is for the operator; this is
///   for the public, and a chain's height is public while its operator's
///   holdings are not.
/// * Peers. A peer list is a map of who the operator talks to, and it says
///   nothing about the chain.
/// * Ports. A port is an invitation.
/// * Local paths. `verify-chain` prints `dir` because its reader is standing at
///   the machine; this reader is not, and a path on this system discloses a
///   username.
///
/// `sq801` asserts all four against the real output, because an export that
/// gradually acquired one of them would look exactly like this one.
///
/// AND IT NEVER CLAIMS TO BE LIVE. The JSON carries `"live": false` and the
/// time it was taken; the page says so above everything else. A static file
/// dressed as a live explorer is a file that will one day show somebody a
/// three-week-old height while the chain has moved on.
fn export_static(opts: &Options) -> Result<(), String> {
    let out = opts
        .out_dir
        .as_ref()
        .ok_or("export-static needs --out <dir>: the directory to write the snapshot into")?;
    let recent = opts.recent.unwrap_or(DEFAULT_RECENT_BLOCKS);

    let config = Node::load_initialized(&opts.dir).map_err(|e| format!("{e}"))?;
    let profile = config.profile().map_err(|e| format!("{e}"))?;
    let chain_config = profile.chain_config().map_err(|e| format!("{e}"))?;
    // READ-ONLY, and the same wait `status` and `verify-chain` take: this is a
    // report, and a report must not be able to create or change a chain.
    let chain = veltris::econ_chain::EconomicChain::open_within_with_access(
        chain_config,
        &config.chain_dir(),
        STATUS_CHAIN_WAIT,
        ChainAccess::ReadOnly,
    )
    .map_err(|e| {
        format!(
            "the chain in this data directory could not be opened ({e}). If a node \
             is running on it, stop that one first."
        )
    })?;

    let s = chain.status();
    let taken_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let taken = veltris::logging::format_utc(taken_at);

    // The tail of the active chain. `headers()` returns all of it, so the tail
    // is taken here; `--recent` bounds the output so a long chain cannot make
    // the published page unbounded.
    let all = chain.frozen_chain().headers();
    let start = all.len().saturating_sub(recent);
    let shown: Vec<_> = all[start..].iter().rev().collect();

    let pow = chain.pow_params();
    // `None` means THE BODY IS NOT STORED HERE, which is not the same as a block
    // with no transactions, and the difference matters on exactly this chain: the
    // recovered public testnet has two headers and one persisted body, so a
    // snapshot that printed `0` for the other one would be stating as fact that a
    // block is empty when the truth is that this node cannot see inside it.
    // Headers carry no transaction count, so there is nothing to fall back on.
    let rows: Vec<StaticRow> = shown
        .iter()
        .map(|h| {
            let raw = chain.frozen_chain().hash_at(h.height);
            let hash = raw
                .map(|b| hex32(&b))
                .unwrap_or_else(|| "unknown".to_string());
            let transactions = raw.and_then(|b| chain.body_by_hash(&b)).map(|body| {
                let n = body.transactions.len();
                // Economic rule, not a body rule: the coinbase is expected first.
                // Reported as a count and a note, never inferred away.
                (n, n.saturating_sub(1))
            });
            StaticRow {
                height: h.height,
                hash,
                timestamp: h.timestamp,
                nbits: h.nbits,
                transactions,
            }
        })
        .collect();

    // THE SUPPLY IS REPORTED, NEVER DECIDED HERE. These are the consensus
    // constants; this snapshot states them so a reader can see what fraction of
    // the whole has been issued without having to trust a separate document.
    let max_supply = veltris::MAX_SUPPLY_STARDUST;
    let issued = s.economic_tip.cumulative_issuance;

    // The mainnet line is READ FROM THE MAINNET PROFILE, not written here, so a
    // launched mainnet could never leave this page claiming otherwise.
    let mainnet = veltris::econ_node::mainnet::profile();
    let mainnet_genesis = mainnet.genesis_hash_hex();
    let mainnet_reason = mainnet.unavailable_reason();

    // DERIVED, NOT ASSUMED. This command also exports private and development
    // chains -- `sq801` exports one -- and a snapshot of a private chain that
    // called itself "the public test network" would be a false statement about
    // which chain the reader is looking at, written by me rather than measured.
    // Identity is the test: the same id as the public testnet profile, or not it.
    let kind = if profile.id == veltris::econ_node::public_testnet::profile().id {
        "the public test network"
    } else if profile.address_network == mainnet.address_network {
        "the main network"
    } else {
        "a private or development network, not the public testnet"
    };

    let mut json = String::new();
    json.push_str("{\n");
    json.push_str("  \"live\": false,\n");
    json.push_str(&format!("  \"taken_at_unix\": {taken_at},\n"));
    json.push_str(&format!("  \"taken_at_utc\": \"{taken}\",\n"));
    json.push_str(&format!("  \"network\": \"{}\",\n", config.network));
    json.push_str(&format!("  \"genesis\": \"{}\",\n", hex32(&s.genesis_hash)));
    json.push_str(&format!("  \"height\": {},\n", s.header_tip.height));
    json.push_str(&format!("  \"tip\": \"{}\",\n", hex32(&s.header_tip.hash)));
    json.push_str(&format!(
        "  \"issuance_stardust\": {},\n",
        s.economic_tip.cumulative_issuance
    ));
    json.push_str(&format!(
        "  \"issuance_vltr\": \"{}\",\n",
        veltris::types::format_vltr(s.economic_tip.cumulative_issuance)
    ));
    json.push_str(&format!(
        "  \"economic_height\": {},\n",
        s.economic_tip.height
    ));
    json.push_str(&format!(
        "  \"chain_work\": \"{}\",\n",
        s.header_tip.total_work.to_hex()
    ));
    json.push_str(&format!(
        "  \"utxo_commitment\": \"{}\",\n",
        hex32(&s.economic_tip.utxo_commitment)
    ));
    json.push_str(&format!(
        "  \"bodies_persisted\": {},\n",
        chain.persisted_body_count()
    ));
    json.push_str(&format!(
        "  \"pow\": {{\"scratchpad_bytes\": {}, \"iterations\": {}}},\n",
        pow.scratchpad_bytes, pow.iterations
    ));
    // `final_subsidy_height` IS NOT OPTIONAL DETAIL. Without it these figures
    // do not add up to each other: 100 VLTR halving every 210,000 blocks for
    // ever sums to 42,000,000, not the 40,000,000 printed beside it. The
    // schedule reaches 40,000,000 exactly because the reward stops at 940,000,
    // inside era 4 --
    //
    //   era 0  1..210,000      x 100     = 21,000,000
    //   era 1  210,001..420,000 x 50     = 10,500,000
    //   era 2  420,001..630,000 x 25     =  5,250,000
    //   era 3  630,001..840,000 x 12.5   =  2,625,000
    //   era 4  840,001..940,000 x 6.25   =    625,000
    //                                      ----------
    //                                      40,000,000
    //
    // -- and a snapshot that published the first two numbers and withheld the
    // third would let a reader derive a maximum supply this chain will never
    // reach, from figures it had stated itself. Arithmetic checked against
    // `econ_block::block_subsidy`, which is the implementation that mints.
    json.push_str(&format!(
        "  \"supply\": {{\"issued_stardust\": {}, \"issued_vltr\": \"{}\", \
         \"max_supply_stardust\": {}, \"max_supply_vltr\": \"{}\", \
         \"initial_block_reward_vltr\": {}, \"halving_interval_blocks\": {}, \
         \"final_subsidy_height\": {}}},\n",
        issued,
        veltris::types::format_vltr(issued),
        max_supply,
        veltris::types::format_vltr(max_supply),
        veltris::types::INITIAL_BLOCK_REWARD_VLTR,
        veltris::types::HALVING_INTERVAL_BLOCKS,
        veltris::types::FINAL_SUBSIDY_HEIGHT
    ));
    // Both networks, on every snapshot, so "which chain is this and is mainnet
    // live" never needs a second source. `mainnet_genesis` is null until there
    // is one, and that null IS the answer.
    json.push_str("  \"networks\": {\n");
    json.push_str(&format!(
        "    \"this_snapshot\": {{\"network\": \"{}\", \"kind\": \"{}\", \
         \"coins\": \"{}\"}},\n",
        config.network,
        kind,
        if profile.address_network == mainnet.address_network {
            "real coins"
        } else {
            "test coins, no value, do not carry to mainnet"
        }
    ));
    json.push_str(&format!(
        "    \"mainnet\": {{\"launched\": false, \"genesis\": {}, \"reason\": {}}}\n",
        match mainnet_genesis {
            Some(g) => format!("\"{g}\""),
            None => "null".to_string(),
        },
        match mainnet_reason {
            Some(r) => format!("\"{}\"", r.replace('"', "'")),
            None => "null".to_string(),
        }
    ));
    json.push_str("  },\n");
    json.push_str("  \"recent_blocks\": [\n");
    for (i, r) in rows.iter().enumerate() {
        // `null` where the body is absent. See the comment where rows are built:
        // absent is not empty, and this file must not blur the two.
        let (txs, payments) = match r.transactions {
            Some((n, p)) => (n.to_string(), p.to_string()),
            None => ("null".to_string(), "null".to_string()),
        };
        json.push_str(&format!(
            "    {{\"height\": {}, \"hash\": \"{}\", \"timestamp_unix\": {}, \
             \"timestamp_utc\": \"{}\", \"nbits\": \"{:08x}\", \"body_stored\": {}, \
             \"transactions\": {}, \"payments_excluding_coinbase\": {}}}{}\n",
            r.height,
            r.hash,
            r.timestamp,
            veltris::logging::format_utc(r.timestamp),
            r.nbits,
            r.transactions.is_some(),
            txs,
            payments,
            if i + 1 == rows.len() { "" } else { "," }
        ));
    }
    json.push_str("  ]\n}\n");

    let page = static_page(
        &config.network,
        &s,
        &taken,
        &rows,
        chain.persisted_body_count(),
        max_supply,
        kind,
        if profile.address_network == mainnet.address_network {
            "Real coins."
        } else {
            "Test coins, no value, and they do not carry to mainnet."
        },
        mainnet_genesis,
        mainnet_reason,
    );

    std::fs::create_dir_all(out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let json_path = out.join("chain.json");
    let html_path = out.join("index.html");
    std::fs::write(&json_path, json.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", json_path.display()))?;
    std::fs::write(&html_path, page.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", html_path.display()))?;

    println!("network    {}", config.network);
    println!("height     {}", s.header_tip.height);
    println!("taken      {taken}");
    println!("blocks     {} most recent", rows.len());
    println!("wrote      chain.json");
    println!("wrote      index.html");
    println!();
    println!("A SNAPSHOT, not a live view. These two files hold no wallet, no");
    println!("address, no peer list, no port and no path on this computer, so");
    println!("publishing them exposes nothing of it. Re-run to refresh.");
    Ok(())
}

/// The published page: one self-contained HTML file, no scripts and no
/// external requests.
///
/// NO JAVASCRIPT AND NOTHING FETCHED. A page that fetches is a page that can be
/// pointed somewhere, and a static host serving a page which calls home to the
/// operator's node would undo the whole reason this writes files. Styling is
/// inline for the same reason: a stylesheet from a CDN is a third party
/// watching everyone who reads the chain.
/// One row of the snapshot's block table.
///
/// A named struct rather than a tuple because `transactions` is an `Option` whose
/// `None` carries meaning -- the body is not stored, as against a block with no
/// transactions -- and `(u64, String, u64, u32, Option<(usize, usize)>)` gives a
/// reader no way to see that.
struct StaticRow {
    height: u64,
    hash: String,
    timestamp: u64,
    nbits: u32,
    /// `(transactions, payments excluding the coinbase)`, or `None` when this
    /// node does not hold the body and therefore cannot say.
    transactions: Option<(usize, usize)>,
}

#[allow(clippy::too_many_arguments)]
fn static_page(
    network: &str,
    s: &veltris::econ_chain::ChainStatus,
    taken: &str,
    rows: &[StaticRow],
    bodies: usize,
    max_supply: u64,
    kind: &str,
    coins: &str,
    mainnet_genesis: Option<&str>,
    mainnet_reason: Option<&str>,
) -> String {
    // Everything interpolated below is hex, a decimal number, or the network
    // id, and the network id is one of a fixed set the node accepts -- but it
    // arrives from a config file, so it is escaped rather than trusted.
    let net = escape_html(network);
    let mut h = String::new();
    h.push_str("<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    h.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    h.push_str(&format!("<title>Veltris — {net}</title>\n"));
    h.push_str("<style>\n");
    h.push_str(
        "body{font:16px/1.5 system-ui,sans-serif;margin:0;padding:2rem 1rem;\
                background:#0f1115;color:#e6e6e6}\n",
    );
    h.push_str("main{max-width:60rem;margin:0 auto}\n");
    h.push_str("h1{font-size:1.4rem;margin:0 0 .25rem}\n");
    h.push_str(
        ".snap{background:#2a1f05;border:1px solid #6b5208;border-radius:6px;\
                padding:.75rem 1rem;margin:1rem 0}\n",
    );
    h.push_str(
        "dl{display:grid;grid-template-columns:max-content 1fr;gap:.35rem 1.25rem;\
                margin:1.5rem 0}\n",
    );
    h.push_str(
        "dt{color:#9aa4b2}\ndd{margin:0;word-break:break-all;font-family:ui-monospace,monospace}\n",
    );
    h.push_str(
        "table{border-collapse:collapse;width:100%;font-family:ui-monospace,monospace;\
                font-size:.85rem}\n",
    );
    h.push_str("th,td{text-align:left;padding:.4rem .6rem;border-bottom:1px solid #222733}\n");
    h.push_str("th{color:#9aa4b2;font-weight:normal}\n");
    h.push_str("td.h{word-break:break-all}\n");
    h.push_str("footer{color:#9aa4b2;font-size:.85rem;margin-top:2rem}\n");
    // A 64-character hash in a `max-content 1fr` grid on a phone gives a value
    // column a few characters wide and a hash twelve lines tall. Checked in the
    // browser at 278px before this was added, which is how it was noticed.
    h.push_str(
        "@media(max-width:40rem){dl{grid-template-columns:1fr;gap:0 0}\
                dt{margin-top:.75rem}.wrap{overflow-x:auto}}\n",
    );
    h.push_str("</style>\n</head>\n<body>\n<main>\n");

    h.push_str(&format!("<h1>Veltris — {net}</h1>\n"));
    // THE FIRST THING ON THE PAGE, because it is the thing a reader will
    // otherwise assume. Everything below it is as of this moment and no later.
    h.push_str(&format!(
        "<div class=\"snap\"><strong>This is a snapshot, not a live view.</strong><br>\n\
         Taken {taken}. Nothing on this page updates by itself; the chain has very \
         probably moved on since.</div>\n"
    ));

    h.push_str("<dl>\n");
    h.push_str(&format!(
        "<dt>height</dt><dd>{}</dd>\n",
        s.header_tip.height
    ));
    h.push_str(&format!(
        "<dt>tip</dt><dd>{}</dd>\n",
        hex32(&s.header_tip.hash)
    ));
    h.push_str(&format!(
        "<dt>genesis</dt><dd>{}</dd>\n",
        hex32(&s.genesis_hash)
    ));
    h.push_str(&format!(
        "<dt>issued</dt><dd>{} ({} stardust)</dd>\n",
        veltris::types::format_vltr(s.economic_tip.cumulative_issuance),
        s.economic_tip.cumulative_issuance
    ));
    h.push_str(&format!(
        "<dt>chain work</dt><dd>{}</dd>\n",
        s.header_tip.total_work.to_hex()
    ));
    h.push_str(&format!(
        "<dt>utxo commitment</dt><dd>{}</dd>\n",
        hex32(&s.economic_tip.utxo_commitment)
    ));
    let issued = s.economic_tip.cumulative_issuance;
    h.push_str(&format!(
        "<dt>maximum supply</dt><dd>{} ({} stardust)</dd>\n",
        veltris::types::format_vltr(max_supply),
        max_supply
    ));
    // The cutoff is stated here for the reason the JSON states it: these
    // numbers must add up to the maximum supply printed above them, and
    // without "and stops at" they add up to 42,000,000 instead of 40,000,000.
    h.push_str(&format!(
        "<dt>emission</dt><dd>{} VLTR per block, halving every {} blocks, and \
         no reward after block {}</dd>\n",
        veltris::types::INITIAL_BLOCK_REWARD_VLTR,
        veltris::types::HALVING_INTERVAL_BLOCKS,
        veltris::types::FINAL_SUBSIDY_HEIGHT
    ));
    // Integer arithmetic in ten-thousandths: a float here would print something
    // like 0.00000025000000001 and invite the reader to wonder which digit is real.
    let ten_thousandths = if max_supply == 0 {
        0
    } else {
        (issued as u128 * 10_000 / max_supply as u128) as u64
    };
    // "0.00%" on a chain that HAS issued coins reads as a broken figure, and on
    // this chain -- 100 of 40,000,000 -- that is exactly what two decimal places
    // produce. So a non-zero amount below the resolution says so in words.
    let share = if issued == 0 {
        "none of the maximum".to_string()
    } else if ten_thousandths == 0 {
        "less than 0.01% of the maximum".to_string()
    } else {
        format!(
            "{}.{:02}% of the maximum",
            ten_thousandths / 100,
            ten_thousandths % 100
        )
    };
    h.push_str(&format!("<dt>issued so far</dt><dd>{share}</dd>\n"));
    h.push_str(&format!("<dt>bodies stored</dt><dd>{bodies}</dd>\n"));
    h.push_str("</dl>\n");

    h.push_str(&format!("<h2>{} most recent blocks</h2>\n", rows.len()));
    h.push_str("<div class=\"wrap\">\n");
    h.push_str(
        "<table>\n<tr><th>height</th><th>time (UTC)</th><th>transactions</th>\
         <th>nbits</th><th>hash</th></tr>\n",
    );
    for r in rows {
        // "not stored" rather than a number this node cannot know. A dash or a
        // zero would both read as "empty block".
        let txs = match r.transactions {
            Some((n, 0)) => format!("{n} (coinbase only)"),
            Some((n, p)) => format!("{n} ({p} besides the coinbase)"),
            None => "body not stored here".to_string(),
        };
        h.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{:08x}</td><td class=\"h\">{}</td></tr>\n",
            r.height,
            veltris::logging::format_utc(r.timestamp),
            txs,
            r.nbits,
            r.hash
        ));
    }
    h.push_str("</table>\n</div>\n");

    // WHICH NETWORK THIS IS, AND WHETHER MAINNET EXISTS. A reader who finds this
    // page without its context should not have to work out whether these are
    // coins worth anything, and the honest answer to "where is mainnet" is a
    // plain no rather than silence.
    h.push_str("<h2>Networks</h2>\n<dl>\n");
    h.push_str(&format!(
        "<dt>this snapshot</dt><dd>{net} — {}. {}</dd>\n",
        escape_html(kind),
        escape_html(coins)
    ));
    match (mainnet_genesis, mainnet_reason) {
        (Some(g), _) => h.push_str(&format!(
            "<dt>mainnet</dt><dd>genesis {}</dd>\n",
            escape_html(g)
        )),
        (None, Some(r)) => h.push_str(&format!(
            "<dt>mainnet</dt><dd>not launched — {}</dd>\n",
            escape_html(r)
        )),
        (None, None) => {
            h.push_str("<dt>mainnet</dt><dd>not launched — its genesis is unset.</dd>\n")
        }
    }
    h.push_str("</dl>\n");

    h.push_str(
        "<footer>Test coins on a test network have no value and are not an investment. \
         This page carries no wallet, address, peer or connection information, by \
         design. The machine-readable form of the same snapshot is chain.json beside \
         this file.</footer>\n",
    );
    h.push_str("</main>\n</body>\n</html>\n");
    h
}

/// Escape the five characters that matter in HTML text and attributes.
fn escape_html(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// `wallet verify-backup --file <path>`: is this backup the wallet you think
/// it is, and can it still be opened?
///
/// WHY THIS EXISTS. A Veltris wallet has no HD derivation, no seed phrase and
/// no recovery code: the key is 32 random bytes in one file, and **the file is
/// the only copy**. A participant who loses it loses the coins. So the backup
/// is the whole of recovery, and the one thing nobody finds out until it is
/// too late is whether their backup is any good.
///
/// The participant documentation already states the right test — "the test of
/// a backup is a DIFFERENT folder giving the same address" — and it was a
/// manual procedure: copy the file somewhere, run a node against it, read the
/// address, compare by eye. This is that procedure, mechanised, and it does
/// strictly less than the manual version: it never starts a node.
///
/// WHAT IT DOES NOT TOUCH. Not the live wallet, not `node.toml`, not the
/// chain, and it takes no lock on anything. It reads one file the caller
/// named. That matters because the moment a participant most wants to check a
/// backup is when they are worried about the original, and a check that opens
/// the original can damage what it was asked to protect.
fn wallet_verify_backup(opts: &Options) -> Result<(), String> {
    use veltris::econ_address::Address;
    use veltris::econ_wallet_store::{self, FileState};

    let file = opts
        .plaintext_backup
        .as_deref()
        .or(opts.verify_file.as_deref())
        .ok_or("wallet verify-backup needs --file <path to the backup>")?;

    // The network decides which addresses the keys encode to, and a wallet
    // file records the network it belongs to, so a backup of another network's
    // wallet is refused by the loader rather than shown with plausible
    // addresses. `node.toml` supplies the expected network when there is one;
    // otherwise `--network` must.
    let (network, chain_id, from) = {
        let path = NodeConfig::path_in(&opts.dir);
        if path.exists() {
            let config = NodeConfig::load(&path).map_err(|e| format!("{e}"))?;
            let profile = config.profile().map_err(|e| format!("{e}"))?;
            (
                profile.address_network,
                profile.chain_id,
                format!("{} (from {})", profile.id, path.display()),
            )
        } else {
            let name = opts.network.as_deref().ok_or_else(|| {
                format!(
                    "there is no node.toml in {}, so the network cannot be inferred. Pass \
                     --network <id>.",
                    opts.dir.display()
                )
            })?;
            let profile = veltris::econ_node::profile::NetworkProfile::by_id(name)
                .ok_or_else(|| format!("unknown network `{name}`"))?;
            (
                profile.address_network,
                profile.chain_id,
                format!("{} (from --network)", profile.id),
            )
        }
    };

    let state = econ_wallet_store::classify_file(file)
        .map_err(|e| {
            format!(
                "{} could not be read as a wallet file: {e:?}",
                file.display()
            )
        })?
        .ok_or_else(|| {
            format!(
                "there is no file at {}. Nothing was checked.",
                file.display()
            )
        })?;

    println!("file       {}", file.display());
    println!("network    {from}");
    let doc = match state {
        FileState::Plaintext => {
            println!("kind       PLAINTEXT -- every private key in it is unencrypted");
            econ_wallet_store::load_for(file, network, chain_id)
                .map_err(|e| format!("it is a plaintext wallet file, but it did not load: {e:?}"))?
        }
        FileState::Encrypted(header) => {
            println!("kind       encrypted");
            // The passphrase is read the same way every other verb reads it,
            // so there is one place that handles it and one set of rules.
            let passphrase = passphrase_for(opts, WalletAccess::Encrypted)?
                .ok_or("an encrypted backup needs its passphrase")?;
            let (doc, _cipher) =
                econ_wallet_store::load_encrypted_for(file, network, chain_id, &passphrase)
                    .map_err(|e| {
                        format!(
                            "it is an encrypted wallet file and the passphrase did not open it: \
                             {e:?}. THIS IS THE ANSWER THE CHECK EXISTS TO GIVE: if this is the \
                             passphrase you believe in, this backup cannot be recovered with \
                             it."
                        )
                    })?;
            let _ = header;
            doc
        }
    };

    // THE ANSWER. Addresses, because that is what a participant can compare
    // with `veltris-node address` on the wallet they still have.
    let addresses: Vec<Address> = doc
        .keyring
        .pkhs()
        .into_iter()
        .map(|p| Address::p2pkh(doc.network, p))
        .collect();
    println!("keys       {}", addresses.len());
    println!("birth      height {}", doc.birth_height);
    for a in &addresses {
        println!("address    {}", a.encode());
    }
    println!();
    println!("This backup OPENS and the addresses above are the ones it controls.");
    println!("Compare them with `veltris-node address --dir <your data directory>`.");
    println!("Nothing was written, no lock was taken, and your live wallet was not opened.");
    Ok(())
}

/// `tx --txid <hex>`: what became of one transaction.
///
/// WHY THIS VERB EXISTS. `send` ends by printing a txid and the words "final
/// once mined", and until this cycle there was no way to ask whether it had
/// been. A participant who had sent coins held an identifier and had nothing
/// to do with it. The query protocol said so in its own comment: "There is one
/// question: the node's status."
///
/// READ-ONLY, AND IT OPENS NOTHING. No wallet, no passphrase, no chain open —
/// it goes through the same query path `status` uses, so it answers only while
/// the node runs, and the existing message for a node that is not running is
/// already correct and already tested.
fn tx(opts: &Options) -> Result<(), String> {
    use veltris::econ_node::query::{QuerySubject, TxState};

    let path = NodeConfig::path_in(&opts.dir);
    if !path.exists() {
        return Err(format!(
            "no node.toml in {}. There is nothing to ask.",
            opts.dir.display()
        ));
    }
    let config = NodeConfig::load(&path).map_err(|e| format!("{e}"))?;
    let txid = opts
        .txid
        .as_deref()
        .ok_or("tx needs --txid <64 lowercase hex characters>")?;
    // VALIDATED BEFORE THE NODE IS ASKED. A typo costs nothing and waits for
    // nothing; the node validates again, because a request file can be written
    // by anything that can write the directory.
    if txid.len() != 64
        || !txid
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(format!(
            "a txid is 64 lowercase hex characters (0-9, a-f); `{txid}` is {} character(s). \
             `send` prints the txid to use.",
            txid.len()
        ));
    }

    let answer = ask_running_node(
        opts,
        &config,
        QuerySubject::Transaction {
            txid: txid.to_string(),
        },
    )?;
    let view = answer
        .transaction
        .ok_or("the running node did not report the transaction")?;
    println!("txid          {}", view.txid);
    match view.state {
        TxState::Confirmed => {
            println!("state         confirmed");
            if let Some(h) = view.height {
                println!("height        {h}");
            }
            if let Some(c) = view.confirmations {
                println!("confirmations {c}");
            }
        }
        TxState::InMempool => {
            println!("state         in this node's mempool, not yet in a block");
            println!("confirmations 0");
        }
        TxState::NotFound => {
            // NOT an error. A transaction this node has never seen and a
            // transaction that was rejected look the same from here, and
            // saying which would be a guess.
            println!("state         not found by this node");
            println!(
                "note          this node has neither it in its mempool nor in a block it has \
                 indexed. If you have just sent it, ask again in a moment."
            );
        }
    }
    // PRINTED FOR EVERY STATE. "Not found" at height 3 and "not found" at
    // height 300000 are different answers, and this is the difference.
    println!("indexed to    height {}", view.indexed_height);
    Ok(())
}

/// The wallet lock is held and the holder did not identify itself.
///
/// Contention is CONFIRMED and the owner is UNKNOWN, and this says both. It
/// deliberately does not say "the node is running": the holder may be a wallet
/// command, which is not a node and will never answer a query.
fn held_by_unidentified_message(opts: &Options, holder: Option<u32>, reason: &str) -> String {
    let pid = match holder {
        Some(p) => format!(" (pid {p})"),
        None => String::new(),
    };
    format!(
        "another process holds the wallet in {}{pid}, and it did not identify itself, so \
         whether an economic node is running here is UNKNOWN. This does not say that one \
         is.\n\
         \n\
         A node answers a status query through the data directory. A wallet command \
         (`wallet encrypt`, `wallet decrypt`) and `veltris-ops` hold the same lock and \
         answer nothing, so silence is consistent with either.\n\
         \n\
         What to do: if a wallet command is running, wait for it to finish. If you expect a \
         node, it may be starting or busy — run this again. Nothing is wrong with the wallet \
         or the chain: do NOT delete a lock file and do NOT restore a backup.\n\
         \n\
         The query was not answered because: {reason}",
        opts.dir.display()
    )
}

/// The wallet lock could not be probed.
///
/// A SEPARATE OUTCOME FROM CONTENTION, which is the whole of Codex findings C1
/// and C2. This condition used to be reported as another process holding the
/// wallet, which sent an operator looking for a process that was not there
/// while the actual fault — a permission or a filesystem problem on the lock
/// file — went unmentioned.
fn probe_failed_message(opts: &Options, reason: &str) -> String {
    format!(
        "whether anything holds the wallet in {} could not be established, so whether a node \
         is running here is UNKNOWN. This does NOT say that one is, and it does not say that \
         one is not.\n\
         \n\
         The lock could not be probed because: {reason}\n\
         \n\
         This is a fault in reaching the lock file, not a sign of another process. The usual \
         causes are a data directory this account may not write to, a read-only or \
         disconnected volume, or a --dir that does not name the directory you meant. Nothing \
         was read from the wallet and nothing was changed.",
        opts.dir.display()
    )
}

/// What is known about this directory's wallet lock. The lock is taken and
/// dropped at once; the wallet file itself is never opened.
///
/// A PROBE, NOT A DECISION. `Available` is false for a node that has started
/// and not yet reached its wallet, so a caller that acts on it must be able to
/// cope with being wrong. See the `status` verb.
///
/// THIS USED TO BE `fn wallet_is_held(..) -> bool`, WHICH IS CODEX FINDING C2.
/// It was `WalletLock::acquire(..).is_err()`, so three outcomes became one
/// bit: contention, an I/O failure and a permission failure all read as
/// "another process holds the wallet", and every caller then read that as
/// "this directory's node is running". Two things followed, both wrong:
///
///   * a probe that FAILED sent `status` to wait thirty seconds for an answer
///     from a node that need not exist;
///   * a WALLET-ONLY holder — `wallet encrypt`, `wallet decrypt`, `econ-ops`,
///     none of which is a node — was reported as the directory's running
///     economic node.
///
/// The three states are now carried separately, and identifying the HOLDER is
/// a separate step: see [`node_presence`].
fn wallet_lock_state(config: &NodeConfig) -> veltris::econ_wallet_store::WalletLockState {
    use veltris::econ_wallet_store::WalletLock;
    WalletLock::probe(&config.wallet_path())
}

/// What is known about whether an economic node is running on this directory.
///
/// The five states the review asked be kept distinct, and which of them each
/// variant carries:
///
/// | state | variant |
/// |---|---|
/// | lock available | [`NodePresence::NoHolder`] |
/// | confirmed contention | `HeldByUnidentified` / `RespondingNode` |
/// | lock-probe failure | [`NodePresence::ProbeFailed`] |
/// | valid responding node | [`NodePresence::RespondingNode`] |
/// | unknown owner or status | [`NodePresence::HeldByUnidentified`] |
///
/// Contention and owner-identity are two facts, so they are two steps:
/// contention is established by the lock, and the holder is established only
/// by the holder answering a query. Nothing here infers one from the other.
enum NodePresence {
    /// The wallet lock was free. Nothing holds this directory's wallet, so no
    /// node is running on it — subject to the startup window the `status` verb
    /// documents.
    NoHolder,
    /// The wallet lock is held AND the holder answered a query: it is this
    /// directory's economic node, and its answer is attached.
    RespondingNode(Box<veltris::econ_node::query::QueryResultFile>),
    /// The wallet lock is held and the holder did not answer within the
    /// budget. Contention is confirmed; **the owner is unknown**. It may be a
    /// node that is starting or busy, or a wallet command that is not a node
    /// at all, and this variant does not choose between them.
    HeldByUnidentified {
        /// The pid in the lock file, when readable. A hint for a human.
        holder: Option<u32>,
        /// Why the query went unanswered.
        reason: String,
    },
    /// The lock could not be probed. **Says nothing about whether a node is
    /// running**, and is never reported as one.
    ProbeFailed {
        /// Why the probe failed.
        reason: String,
    },
}

/// Probe the lock, and when it is held, ask the holder to identify itself.
fn node_presence(opts: &Options, config: &NodeConfig) -> NodePresence {
    use veltris::econ_wallet_store::WalletLockState;
    match wallet_lock_state(config) {
        WalletLockState::Available => NodePresence::NoHolder,
        WalletLockState::ProbeFailed { reason } => NodePresence::ProbeFailed { reason },
        WalletLockState::Held { holder } => {
            // THE HOLDER IS ASKED, NOT ASSUMED. An economic node answers a
            // status query through the data directory; a wallet command does
            // not answer anything, because it has no query loop. So an answer
            // identifies a node and silence identifies nothing.
            match ask_running_node(
                opts,
                config,
                veltris::econ_node::query::QuerySubject::Status,
            ) {
                Ok(answer) => NodePresence::RespondingNode(Box::new(answer)),
                Err(reason) => NodePresence::HeldByUnidentified { holder, reason },
            }
        }
    }
}

/// How long `status` and `address` wait for the running node. A mining round
/// is time-bounded, so a healthy node answers within seconds.
const QUERY_WAIT_SECS: u64 = 30;

/// Ask the running node for its status through the data directory: read-only,
/// no passphrase, no wallet opened here. The query's files are removed whether
/// or not it was answered.
fn ask_running_node(
    opts: &Options,
    config: &NodeConfig,
    subject: veltris::econ_node::query::QuerySubject,
) -> Result<veltris::econ_node::query::QueryResultFile, String> {
    use veltris::econ_node::query::{self, QueryRequestFile};
    use veltris::econ_node::send;

    if opts.passphrase_fd.is_some() {
        eprintln!("note: the node is running and answers this itself; the passphrase was not read");
    }
    let request = QueryRequestFile {
        version: query::QUERY_VERSION,
        id: send::new_request_id(),
        network: config.network.clone(),
        created_unix: unix_now(),
        subject,
    };
    query::queue_query(&opts.dir, &request).map_err(|e| {
        format!(
            "this directory's wallet is locked — by its running node, or this account cannot \
             take the lock — and the node could not be asked: {e}."
        )
    })?;
    let deadline = Instant::now() + Duration::from_secs(QUERY_WAIT_SECS);
    loop {
        match query::read_query_result(&opts.dir, &request.id) {
            query::QueryReply::Answer(r) => {
                query::forget_query(&opts.dir, &request.id);
                return match r.error {
                    Some(e) => Err(format!("the running node refused the query: {e}")),
                    None => Ok(r),
                };
            }
            // A FILE THAT IS NOT THIS QUESTION'S ANSWER IS REPORTED, NOT
            // WAITED THROUGH (Codex Cycle 12). `read_query_result` returned an
            // `Option`, so this case and "nothing yet" were the same value: the
            // loop kept polling and then reported a timeout, which reads as a
            // slow node. Worse, a file whose id or version did not match was
            // not in this case at all -- it was ACCEPTED, and
            // `veltris-node address` prints `wallet_address` out of it.
            //
            // The answer is removed: it is in this directory under this
            // process's own request id, so it is this process's to clear, and
            // leaving it would make the next run read it again.
            query::QueryReply::Unusable(why) => {
                query::forget_query(&opts.dir, &request.id);
                return Err(format!(
                    "something was written where this directory's node would have answered, \
                     and it is not an answer to what was asked ({why}). NOTHING FROM IT HAS \
                     BEEN USED OR PRINTED. Any account that can write to {} can put a file \
                     there, so treat a repeat of this as that directory's permissions rather \
                     than as a fault in the node: check who can write to it. Nothing is wrong \
                     with the wallet or the chain.",
                    query::query_dir(&opts.dir).display()
                ));
            }
            query::QueryReply::NotYet => {}
        }
        if Instant::now() >= deadline {
            query::forget_query(&opts.dir, &request.id);
            return Err(format!(
                "another Veltris process holds this directory's wallet, but nothing answered \
                 within {QUERY_WAIT_SECS}s. If it is this directory's node, it may be starting \
                 or busy: try again. If it is a wallet command (`wallet encrypt`, `wallet \
                 decrypt`), wait for it to finish. Nothing is wrong with the wallet; do not \
                 restore it or delete its lock file."
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Print the legacy-wallet warning when this configuration's wallet is opened
/// under the pre-M-13 compatibility rule. To stderr, so `address` output stays
/// one line.
fn warn_if_legacy(config: &NodeConfig) {
    if let Ok(WalletAccess::LegacyPlaintext) = Node::wallet_access_for(config) {
        eprintln!("warning: {LEGACY_WALLET_WARNING}");
    }
}

/// The network `--network` names; when it is absent, the public testnet once
/// this build carries its launch values, and the private testnet until then.
/// Which network `genesis` should describe.
///
/// `genesis` USED TO IGNORE `--dir` COMPLETELY. It called
/// [`requested_profile`], which reads `--network` and otherwise falls back to
/// `default_for_init()` -- the public testnet. So
///
///     veltris-node genesis --dir my-node
///
/// against a directory configured for `veltris-private-testnet-1` printed the
/// **public** testnet's magic, timestamp, nonce, hash and proof-of-work
/// parameters, with no indication that it was answering about a different
/// network than the one the directory is on. A participant checking "is my
/// node on the chain I think it is" was given a confident wrong answer, and
/// the hash is exactly the value they would have been comparing.
///
/// Now: an explicit `--network` still wins, because asking about a network you
/// are not on is a reasonable thing to want. With no `--network` and an
/// initialized directory, the directory's own network is used. If both are
/// present and disagree, that is reported rather than silently resolved --
/// whichever way it were resolved, half the askers would get the other answer.
fn genesis_profile(opts: &Options) -> Result<NetworkProfile, String> {
    let configured = Node::load_initialized(&opts.dir).ok().map(|c| c.network);
    match (&opts.network, configured) {
        (Some(asked), Some(dir_net)) if *asked != dir_net => Err(format!(
            "--network says `{asked}` and {} is configured for `{dir_net}`. \
             Drop one of them: with only --dir this reports the network the \
             directory is actually on, and with only --network it reports that \
             network wherever it is run.",
            opts.dir.display()
        )),
        (Some(_), _) => requested_profile(opts),
        (None, Some(dir_net)) => NetworkProfile::by_id(&dir_net).ok_or_else(|| {
            format!(
                "{} is configured for `{dir_net}`, which this build does not serve. \
                 This build serves `{}`.",
                opts.dir.display(),
                NetworkProfile::available_ids()
            )
        }),
        (None, None) => requested_profile(opts),
    }
}

fn requested_profile(opts: &Options) -> Result<NetworkProfile, String> {
    let Some(id) = &opts.network else {
        return Ok(NetworkProfile::default_for_init());
    };
    NetworkProfile::by_id(id).ok_or_else(|| {
        format!(
            "unknown network `{id}`. This build serves `{}`.",
            NetworkProfile::available_ids()
        )
    })
}

/// How the file a migration has just written is protected on THIS platform.
///
/// CYCLE-8 A-1. Both migration commands printed "mode 0600" unconditionally,
/// which was true only because they were Unix-only. Windows has no mode bits:
/// `econ_wallet_store::restrict_permissions` is a no-op there and the file
/// inherits the ACL of the directory it is created in. Telling a participant
/// "mode 0600" on Windows tells them something false about where their
/// private keys are, so the message states the real mechanism per platform.
fn backup_protection() -> &'static str {
    #[cfg(unix)]
    {
        "mode 0600"
    }
    #[cfg(not(unix))]
    {
        // CORRECTED IN CYCLE 16, BY MEASUREMENT. This used to say the backup
        // "inherits the ACL of its directory". It does not: a disposable
        // decrypt run in a directory under %LOCALAPPDATA%\Temp -- which cycle
        // 10 measured as granting other principals read -- produced a backup
        // with AreAccessRulesProtected TRUE, one ACE, the current user only,
        // inherited FALSE. The old text understated the protection, so it was
        // false in the safe direction; it was still a false statement about
        // where a participant's private keys are, which is the thing this
        // function exists to avoid saying.
        "no mode bits on this platform; created so that only your Windows account may read it"
    }
}

/// `wallet encrypt`: the explicit plaintext -> encrypted migration.
// CYCLE-8 A-1. This was `#[cfg(unix)]`, with a `#[cfg(not(unix))]` stub that
// refused on Windows because "this build has none on Windows (OPEN-6)". That
// reason was FALSE IN THE SAME BINARY: `credential::read_file` (the
// `$CREDENTIALS_DIRECTORY` source) carries no platform gate, and the Windows
// console prompt is implemented in `credential::terminal`. The migration
// ENGINE was portable already -- `migrate.rs` has `cfg(not(unix))` arms for
// both of its two platform helpers and `decrypt.rs` has no platform gate at
// all -- so the only thing refusing was this attribute. Removing it changes
// nothing in the engine and nothing in the wallet format.
fn wallet_encrypt(opts: &Options) -> Result<(), String> {
    use veltris::econ_node::migrate::{self, Outcome};
    let mut io = CliMigrationIo { opts };
    let outcome = migrate::encrypt(
        &opts.dir,
        &migrate::Options {
            backup: opts.plaintext_backup.clone(),
        },
        &mut io,
    )
    .map_err(|e| format!("{e}"))?;
    match outcome {
        Outcome::AlreadyEncrypted => {
            println!("wallet         already encrypted (encryption passphrase); nothing written");
        }
        Outcome::Resumed => {
            println!("wallet         encrypted; an interrupted migration was completed");
            println!("config         [wallet] encryption = \"passphrase\"");
        }
        Outcome::Encrypted { backup, .. } => {
            println!("wallet         encrypted and verified");
            println!("config         [wallet] encryption = \"passphrase\"");
            println!(
                "backup         {} (plaintext, {})",
                backup.display(),
                backup_protection()
            );
            eprintln!();
            eprintln!("{}", migrate::backup_warning(&backup));
        }
    }
    Ok(())
}

/// Ask, at the terminal, for `phrase` typed exactly (case-sensitive). Not a
/// secret, so it echoes; end of input or anything else refuses.
// CYCLE-8 A-1: un-gated. This reads one line from stdin with echo left on
// and calls no platform API, so it was portable already.
fn typed_acknowledgement(phrase: &str) -> Result<(), String> {
    eprint!("Type `{phrase}` to continue: ");
    let mut line = String::new();
    // Bounded: the phrase is short.
    use std::io::{BufRead, Read};
    std::io::stdin()
        .lock()
        .take(256)
        .read_line(&mut line)
        .map_err(|e| format!("the acknowledgement could not be read: {e}"))?;
    let typed = line
        .strip_suffix('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .unwrap_or(&line);
    if line.is_empty() {
        return Err("no acknowledgement (end of input)".to_string());
    }
    if typed != phrase {
        return Err("the acknowledgement did not match".to_string());
    }
    Ok(())
}

/// `wallet decrypt`: the explicit encrypted -> plaintext migration, after the
/// operator has set `[wallet] encryption = "none"`. Never edits node.toml.
// CYCLE-8 A-1: un-gated, as `wallet_encrypt` above and for the same reason.
fn wallet_decrypt(opts: &Options) -> Result<(), String> {
    use veltris::econ_node::decrypt::{self, Outcome};
    let outcome = decrypt::decrypt(
        &opts.dir,
        &decrypt::Options {
            write_plaintext: opts.write_plaintext,
        },
        &mut CliDecryptIo { opts },
    )
    .map_err(|e| format!("{e}"))?;
    match outcome {
        Outcome::AlreadyPlaintext => {
            println!("wallet         already plaintext; nothing written");
        }
        Outcome::Decrypted { backup } => {
            println!("wallet         decrypted and verified: wallet.vwlt is now PLAINTEXT");
            println!(
                "backup         {} (encrypted original, {})",
                backup.display(),
                backup_protection()
            );
            println!("config         unchanged ([wallet] encryption = \"none\")");
        }
    }
    Ok(())
}

/// The terminal and the Stage-4 credential sources, for `wallet decrypt`.
// CYCLE-8 A-1: un-gated. Every member it uses -- `Sources::from_process`,
// `credential::obtain`, `eprintln!` -- is platform-independent.
struct CliDecryptIo<'a> {
    opts: &'a Options,
}

impl veltris::econ_node::decrypt::DecryptIo for CliDecryptIo<'_> {
    fn notice(&mut self, text: &str) {
        eprintln!("{text}");
    }

    fn acknowledge(&mut self) -> Result<(), String> {
        // `--write-plaintext` is already required in every mode; at a terminal
        // the phrase is typed as well. A credential is never an
        // acknowledgement.
        if Sources::from_process(None).stdin_is_terminal {
            typed_acknowledgement(veltris::econ_node::decrypt::ACKNOWLEDGEMENT_PHRASE)
        } else {
            Ok(())
        }
    }

    fn unlock_passphrase(&mut self) -> Result<Passphrase, String> {
        credential::obtain(
            &Sources::from_process(self.opts.passphrase_fd),
            Some(PassphrasePurpose::Unlock),
        )
        .map_err(|e| format!("{e}"))?
        .ok_or_else(|| "no passphrase was supplied".to_string())
    }
}

/// The terminal and the Stage-4 credential sources, for `wallet encrypt`.
// CYCLE-8 A-1: un-gated, as `CliDecryptIo` above.
struct CliMigrationIo<'a> {
    opts: &'a Options,
}

impl veltris::econ_node::migrate::MigrationIo for CliMigrationIo<'_> {
    fn notice(&mut self, text: &str) {
        eprintln!("{text}");
    }

    fn acknowledge(&mut self, _backup: &std::path::Path) -> Result<(), String> {
        use veltris::econ_node::migrate::ACKNOWLEDGEMENT_PHRASE;
        // At a terminal the phrase is typed, whatever flags were given; the
        // flag is for non-interactive use only. A credential is never an
        // acknowledgement.
        if !Sources::from_process(None).stdin_is_terminal {
            return if self.opts.acknowledge_plaintext_backup {
                Ok(())
            } else {
                Err("stdin is not a terminal, so the plaintext backup must be \
                     acknowledged with --acknowledge-plaintext-backup"
                    .to_string())
            };
        }
        typed_acknowledgement(ACKNOWLEDGEMENT_PHRASE)
    }

    fn new_passphrase(&mut self) -> Result<Passphrase, String> {
        credential::obtain(
            &Sources::from_process(self.opts.passphrase_fd),
            Some(PassphrasePurpose::Set),
        )
        .map_err(|e| format!("{e}"))?
        .ok_or_else(|| "no passphrase was supplied".to_string())
    }

    fn unlock_passphrase(&mut self) -> Result<Passphrase, String> {
        credential::obtain(
            &Sources::from_process(self.opts.passphrase_fd),
            Some(PassphrasePurpose::Unlock),
        )
        .map_err(|e| format!("{e}"))?
        .ok_or_else(|| "no passphrase was supplied".to_string())
    }
}

/// The passphrase `access` needs, from the one source this invocation has:
/// `None` for a plaintext wallet, for which a supplied source is refused
/// unread.
fn passphrase_for(opts: &Options, access: WalletAccess) -> Result<Option<Passphrase>, String> {
    credential::obtain(
        &Sources::from_process(opts.passphrase_fd),
        access.passphrase_purpose(),
    )
    .map_err(|e| format!("{e}"))
}

/// How long `start` waits for the chain's single-writer lock before refusing.
///
/// A read-only `status` on a directory with no running node opens the chain
/// itself and holds that lock for a couple of hundred milliseconds. Without a
/// wait, a node that happens to start inside that window exits with
/// "another frozen node is using ...; stop it first" — which is what made the
/// two-node synchronization scenario fail intermittently in consolidated
/// regression runs on 2026-11-30 and 2026-12-01. Five seconds outlasts any
/// reader; a genuine second node is still refused, with the same message.
const START_LOCK_WAIT: Duration = Duration::from_secs(5);

/// Why an open failed, keeping the node's own error intact for the one caller
/// that can do something with it.
enum OpenFailure {
    /// Something before the open: configuration, policy, or the passphrase.
    Message(String),
    /// The node itself refused to open.
    Node(NodeError),
}

impl OpenFailure {
    /// The sentence to print. Every caller but `status` uses only this.
    fn into_message(self) -> String {
        match self {
            OpenFailure::Message(s) => s,
            OpenFailure::Node(e) => format!("{e}"),
        }
    }
}

/// Open the node with its wallet opened exactly once: the configuration is
/// loaded and the wallet classified without a secret, the passphrase (if any)
/// obtained once, and both handed to the single open.
///
/// `lock_wait` is how long to wait for the chain's single-writer lock. Only
/// `start` passes anything but [`Duration::ZERO`]; only `status` looks at the
/// typed error, to tell contention from a fault.
fn open_detail(opts: &Options, lock_wait: Duration) -> Result<Node, OpenFailure> {
    open_detail_with_access(opts, lock_wait, ChainAccess::ReadWrite)
}

/// As [`open_detail`], stating whether the open may change what is on disk.
///
/// `status` passes [`ChainAccess::ReadOnly`] (Codex Phase C). `load_initialized`
/// already refused an uninitialised DIRECTORY, and the comment below said
/// "Never initialises" — which was true of `node.toml` and false of the chain:
/// the open beneath it created the three stores when absent, installed a
/// pending reorganisation marker, and discarded staged files. See
/// `EconomicChain::open_within_with_access`.
fn open_detail_with_access(
    opts: &Options,
    lock_wait: Duration,
    chain_access: ChainAccess,
) -> Result<Node, OpenFailure> {
    // Never initialises: a new directory needs `init --wallet-encryption`.
    let mut config =
        Node::load_initialized(&opts.dir).map_err(|e| OpenFailure::Message(format!("{e}")))?;
    let access =
        Node::wallet_access_for(&config).map_err(|e| OpenFailure::Message(format!("{e}")))?;
    let passphrase = passphrase_for(opts, access).map_err(OpenFailure::Message)?;
    if !opts.peers.is_empty() {
        config.peers = opts.peers.clone();
    }
    if !opts.relay_peers.is_empty() {
        config.relay_peers = opts.relay_peers.clone();
    }
    if let Some(m) = opts.mine {
        config.mining.enabled = m;
    }
    if let Some(h) = opts.hardening {
        config.hardening.enabled = h;
    }
    Node::open_with_access(config, passphrase, lock_wait, chain_access).map_err(OpenFailure::Node)
}

/// Validate `node.toml` and report everything wrong or questionable with it,
/// without opening the chain, binding a port, or touching the wallet.
///
/// The point is that an operator can check a configuration **before** a
/// maintenance window, on a node that is already running, or on a file they have
/// just edited by hand — none of which is possible if the only way to find out is
/// to start the node and see whether it dies.
fn check(opts: &Options) -> Result<(), String> {
    let path = NodeConfig::path_in(&opts.dir);
    if !path.exists() {
        return Err(format!(
            "no node.toml in {}. Run `veltris-node init --dir {} --wallet-encryption none|passphrase` first.",
            opts.dir.display(),
            opts.dir.display()
        ));
    }
    let config = NodeConfig::load(&path).map_err(|e| format!("{e}"))?;
    println!("config    {}", path.display());
    println!("network   {}", config.network);
    println!(
        "listeners {} on {}",
        if config.services.p2p_enabled && config.services.relay_enabled {
            "blocks + relay"
        } else if config.services.p2p_enabled {
            "blocks only"
        } else if config.services.relay_enabled {
            "relay only"
        } else {
            "none"
        },
        config.services.bind_address
    );
    println!(
        "peers     {} for blocks, {} for relay",
        config.peers_for(Transport::Blocks).len(),
        config.peers_for(Transport::Relay).len()
    );
    println!(
        "mining    {}",
        if config.mining.enabled { "on" } else { "off" }
    );
    println!(
        "observe   {}",
        if config.services.observe_enabled {
            format!(
                "http://{}:{}  (/health /status /metrics, read-only)",
                config.services.observe_bind, config.services.observe_port
            )
        } else {
            "off".to_string()
        }
    );
    println!(
        "hardening {}",
        if config.hardening.enabled {
            "enabled"
        } else {
            "widened bounds"
        }
    );

    let mut advisories = config.advisories();
    // The wallet policy against the wallet file: public framing only — no
    // passphrase, no key derivation, nothing written.
    if let Ok(profile) = config.profile() {
        // The payout address, by the rule `open` uses rather than a second copy
        // of it. Until this was here, a malformed `payout_address` passed
        // `check` with exit 0 and "node.toml is valid", and the node then
        // refused to start on the same file. Reported as an error, not an
        // advisory, because that is what the node does with it.
        match configured_payout(&config, &profile) {
            Ok(Some(address)) => println!("payout    {}", address.encode()),
            Ok(None) => {
                println!("payout    this node's first wallet address (payout_address is unset)")
            }
            Err(e) => return Err(format!("{e}")),
        }
        let policy = config.wallet_encryption();
        let file = wallet_policy::wallet_file(&config.wallet_path()).map_err(|e| format!("{e}"))?;
        match (policy, file) {
            (Some(w), WalletFile::Missing) => println!(
                "wallet    encryption {}; no wallet file yet (`init` creates it)",
                w.as_str()
            ),
            (None, WalletFile::Missing) => {
                println!("wallet    no [wallet] policy and no wallet file");
                advisories.push(
                    "node.toml has no [wallet] encryption policy, so no wallet can be \
                     created for it: a new wallet needs an explicit choice"
                        .to_string(),
                );
            }
            _ => match wallet_policy::decide(policy, &profile, file, false) {
                Ok(WalletAccess::LegacyPlaintext) => {
                    println!("wallet    plaintext, no [wallet] policy (legacy)");
                    advisories.push(LEGACY_WALLET_WARNING.to_string());
                }
                Ok(_) => println!(
                    "wallet    encryption {}",
                    policy.map(|w| w.as_str()).unwrap_or("none")
                ),
                Err(e) => return Err(format!("{e}")),
            },
        }
    }
    if advisories.is_empty() {
        println!("\nnode.toml is valid, with nothing worth flagging.");
    } else {
        println!();
        for a in &advisories {
            println!("warning   {a}");
        }
        println!(
            "\nnode.toml is valid. {} warning(s) above — none of them stops a node.",
            advisories.len()
        );
    }
    Ok(())
}

fn start(opts: &Options) -> Result<(), String> {
    // THE ONE CALLER THAT WAITS FOR THE CHAIN LOCK. A node is a long-lived
    // writer; the processes it can lose the lock to are short-lived readers.
    // See START_LOCK_WAIT.
    let mut node = open_detail(opts, START_LOCK_WAIT).map_err(OpenFailure::into_message)?;
    // Read before the first line is printed: from here on every line this
    // command emits goes through `log`, and `log` decides whether it appears.
    let log = Log {
        level: node.config().level(),
    };
    let bound = node.start().map_err(|e| format!("{e}"))?;
    let mining = node.config().mining.enabled;
    let at_start = node.status().map_err(|e| format!("{e}"))?;

    log.info(format_args!(
        "veltris-node {} — {}",
        veltris::BUILD_VERSION,
        at_start.network
    ));
    log.info(format_args!("genesis   {}", at_start.genesis));
    if node.wallet_access() == WalletAccess::LegacyPlaintext {
        log.warn(format_args!("{LEGACY_WALLET_WARNING}"));
    }
    // Where it is starting from, so "did it keep my chain?" is answered before
    // anything else happens (Phase 125).
    log.info(format_args!(
        "chain     height {} tip {}",
        at_start.height, at_start.tip
    ));
    match at_start.indexed_height {
        Some(h) => log.info(format_args!("index     height {h}")),
        None => log.info(format_args!("index     disabled")),
    }
    log.info(format_args!(
        "wallet    {} confirmed / {} available (stardust)",
        at_start.wallet_confirmed, at_start.wallet_available
    ));
    for addr in &bound {
        log.info(format_args!("listening {addr}"));
    }
    // Per transport, because they are separate lists (Phase 123). An entry that
    // pins a block port and has no relay counterpart is *not* dialled for relay
    // — saying so is the difference between a quiet misconfiguration and a
    // visible one.
    log.info(format_args!(
        "peers     {} for blocks, {} for relay",
        node.config().peers_for(Transport::Blocks).len(),
        node.config().peers_for(Transport::Relay).len()
    ));
    let unroutable = node.config().unroutable_relay_peers();
    if !unroutable.is_empty() {
        // A warning, not a note: it is the reason somebody's transactions are
        // not moving, and it must survive `log_level = "warn"`.
        log.warn(format_args!(
            "warning   {} peer(s) pin a block port and are not dialled for relay; \
             name their relay address with --relay-peer if they run one",
            unroutable.len()
        ));
    }
    log.info(format_args!(
        "hardening {}",
        if node.config().hardening.enabled {
            "enabled"
        } else {
            "widened bounds"
        }
    ));
    log.info(format_args!(
        "mining    {}",
        if mining { "on" } else { "off" }
    ));
    if let Some(addr) = node.observe_addr() {
        log.info(format_args!(
            "observe   http://{addr}  (/health /status /metrics, read-only)"
        ));
    }
    log.info(format_args!("log       {}", log.level.name()));
    // Valid configuration that is probably not what was meant. Warnings, never
    // errors — every one of them is somebody's deliberate choice.
    for advisory in node.config().advisories() {
        log.warn(format_args!("warning   {advisory}"));
    }
    log.info(format_args!("(press Ctrl-C to stop)"));

    // Clean shutdown on Ctrl-C: the flag is observed by the loop, which then
    // stops the listeners and persists the index and the wallet.
    let running = Arc::new(AtomicBool::new(true));
    {
        let running = Arc::clone(&running);
        let _ = ctrlc::set_handler(move || running.store(false, Ordering::SeqCst));
    }

    // Everything below is the operator's only window into a running node
    // (Phase 125). It used to print one line per mined block and nothing else,
    // so a node that was syncing, idle, or unable to reach a peer looked exactly
    // the same: silent.
    let mut mined = 0u64;
    let mut ticks = 0u64;
    let mut synced_to = node.status().map_err(|e| format!("{e}"))?.height;
    let mut last_report = Instant::now();
    let mut first_report = true;
    let mut sync_failures = 0u64;
    let mut reported_failure = false;
    let mut reported_cooling = false;
    let mut last_trace = Instant::now();
    while running.load(Ordering::SeqCst) {
        // Pull first, so a miner builds on the best known tip.
        let mut round = None;
        // Every iteration, peers or not. Clients push transactions and blocks to
        // this node's listeners (C-1a), and they are judged only here —
        // `sync_once` admits pushed blocks, `relay_once` pushed transactions.
        // With no peers configured neither dials anyone, and `sync_once` fails
        // only on this node's own trouble, so no sync-failure warning follows
        // from having no peers.
        {
            match node.sync_once() {
                Ok(report) => {
                    if report.advanced_to > synced_to {
                        log.info(format_args!(
                            "{}  sync    height {} (+{}){}",
                            stamp(),
                            report.advanced_to,
                            report.advanced_to - synced_to,
                            if report.reorged { ", reorganized" } else { "" }
                        ));
                        synced_to = report.advanced_to;
                    }
                    if sync_failures > 0 && reported_failure {
                        log.warn(format_args!(
                            "{}  sync    peers are answering again",
                            stamp()
                        ));
                    }
                    sync_failures = 0;
                    reported_failure = false;
                    round = Some(report);
                }
                Err(e) => {
                    sync_failures += 1;
                    // Say it once, not once per round: an unreachable peer is a
                    // steady state, and a log that repeats it every second buries
                    // everything else.
                    if !reported_failure && sync_failures >= 3 {
                        log.warn(format_args!(
                            "{}  warn    synchronization is failing: {e}",
                            stamp()
                        ));
                        reported_failure = true;
                    }
                }
            }
            let relayed = node.relay_once().unwrap_or(0);
            // Relay has its own failure mode and it used to be completely
            // silent. A failed relay session starts a 60-second cooldown (H-5)
            // during which the peer is skipped with no dial and no error, so
            // `relay_once` returns `Ok(0)` — exactly what it returns when there
            // is nothing to relay. An operator whose only relay peer failed once
            // therefore saw a healthy node relaying nothing, with nothing in the
            // log. Said once, not once per round, the way a synchronization
            // failure already is.
            let (relay_failed, relay_cooling) = node.relay_health();
            if relay_cooling > 0 && !reported_cooling {
                log.warn(format_args!(
                    "{}  warn    {} relay peer(s) are being skipped after a failed session; \
                     transactions will not move to or from them until the cooldown expires \
                     ({} failed session(s) so far)",
                    stamp(),
                    relay_cooling,
                    relay_failed
                ));
                reported_cooling = true;
            } else if relay_cooling == 0 && reported_cooling {
                log.warn(format_args!(
                    "{}  relay   relay peers are being dialled again",
                    stamp()
                ));
                reported_cooling = false;
            }
            // At `debug`, the outcome of every round — including the rounds that
            // did nothing, which is the interesting case. "Peers answer but
            // deliver nothing", "peers deliver but the chain does not advance",
            // and "peers do not have what we asked for" are three different
            // faults that look identical at `info`, because `info` prints only
            // when the height moves.
            //
            // Rate-limited to one line a second. A mining node runs this loop
            // many times a second, and an unthrottled trace would be a denial of
            // service against the operator's own terminal — the reason a debug
            // level nobody can leave on is a debug level nobody uses.
            if log.level.allows(LogLevel::Debug)
                && last_trace.elapsed() >= Duration::from_secs(TRACE_EVERY_SECS)
            {
                last_trace = Instant::now();
                match &round {
                    Some(r) => log.debug(format_args!(
                        "{}  debug   round   delivered {} not_found {} height {} relayed {}",
                        stamp(),
                        r.delivered,
                        r.not_found,
                        r.advanced_to,
                        relayed
                    )),
                    None => log.debug(format_args!(
                        "{}  debug   round   synchronization failed ({} in a row), relayed {}",
                        stamp(),
                        sync_failures,
                        relayed
                    )),
                }
            }
        }
        // Local send requests, after the pull so readiness reflects this
        // round's answers, and before mining so a submitted payment can be in
        // the very next block. Runs with or without peers: a node that cannot
        // send must still answer the request with the reason.
        match node.process_send_requests(unix_now()) {
            Ok(r) if r.submitted + r.failed + r.recovered > 0 => log.info(format_args!(
                "{}  send    {} submitted, {} refused, {} re-admitted after restart",
                stamp(),
                r.submitted,
                r.failed,
                r.recovered
            )),
            Ok(_) => {}
            Err(e) => log.warn(format_args!("{}  warn    send requests: {e}", stamp())),
        }
        // Local status queries (`status` and `address` while this node runs):
        // read-only, answered every iteration.
        node.process_status_queries(unix_now());
        if mining {
            let now = unix_now();
            match node.mine_once(now) {
                Ok(Some(block)) => {
                    mined += 1;
                    log.info(format_args!(
                        "{}  mined   height {} {}",
                        stamp(),
                        block.header.height,
                        hex::encode(block.hash)
                    ));
                    synced_to = synced_to.max(block.header.height);
                    if opts.blocks > 0 && mined >= opts.blocks {
                        break;
                    }
                }
                Ok(None) => {}
                Err(e) => log.error(format_args!("{}  error   mining stopped: {e}", stamp())),
            }
        } else {
            std::thread::sleep(Duration::from_millis(500));
        }
        // A periodic heartbeat, so a healthy node that is doing nothing in
        // particular still proves it is alive and still says what it can see.
        // The first one comes early: an operator watching a new node wants to
        // know it found its peers without waiting out a full interval.
        let due = if first_report {
            Duration::from_secs(FIRST_STATUS_SECS)
        } else {
            Duration::from_secs(STATUS_EVERY_SECS)
        };
        if last_report.elapsed() >= due {
            last_report = Instant::now();
            first_report = false;
            if let Ok(s) = node.status() {
                log.info(format_args!(
                    "{}  status  height {}  peers {}  connections {}  mempool {}  mined {}",
                    stamp(),
                    s.height,
                    s.peers,
                    s.connections,
                    s.mempool,
                    mined
                ));
            }
        }
        ticks += 1;
        if ticks % 20 == 0 {
            let _ = node.save_index();
        }
    }

    log.info(format_args!("stopping…"));
    if log.level.allows(LogLevel::Info) {
        print_status(&node)?;
    }
    // Bounded since Phase 123, and it says what it did: a shutdown that hit its
    // deadline with a worker still holding the chain is worth knowing about,
    // because the data directory may not be free yet.
    let (report, result) = node.shutdown_reported();
    result.map_err(|e| format!("{e}"))?;
    log.info(format_args!(
        "stopped   {} listener(s), {} socket(s) closed, {}ms",
        report.listeners_stopped, report.sockets_closed, report.elapsed_ms
    ));
    if !report.chain_released {
        // A warning, because the next start may fail to take the directory
        // lock, and an operator at `log_level = "warn"` needs to have been told.
        log.warn(format_args!(
            "warning   a worker still held the chain at the deadline"
        ));
    }
    log.info(format_args!("stopped cleanly"));
    Ok(())
}

/// Queue a payment for the running node and wait for its answer.
///
/// This process never opens the wallet: the running node holds it, and is the
/// only process that plans, signs, and submits. What is checked here is checked
/// again by the node, which treats the request file as untrusted.
fn send(opts: &Options) -> Result<(), String> {
    use veltris::econ_node::send::{self, SendRequestFile, SendStatus};
    use veltris::econ_wallet::WalletError;
    use veltris::econ_wallet_store::{WalletLock, WalletLockState};
    use veltris::types::format_vltr;

    let path = NodeConfig::path_in(&opts.dir);
    if !path.exists() {
        return Err(format!(
            "no node.toml in {}. Run `veltris-node init --dir {} --wallet-encryption none|passphrase` first.",
            opts.dir.display(),
            opts.dir.display()
        ));
    }
    let config = NodeConfig::load(&path).map_err(|e| format!("{e}"))?;
    let profile = config.profile().map_err(|e| format!("{e}"))?;
    let to = opts.to.as_deref().ok_or("send needs --to <ADDRESS>")?;
    let amount = opts.amount.as_deref().ok_or("send needs --amount <VLTR>")?;
    let refused = |(class, detail): send::Refusal| format!("{}: {detail}", class.name());

    // Everything that can be judged without the wallet, before anything is written.
    veltris::econ_address::Address::decode_for(to, profile.address_network)
        .map_err(|e| refused(send::classify_wallet_error(&WalletError::from(e))))?;
    let amount_stardust = send::parse_amount(amount).map_err(refused)?;
    let fee_stardust = match &opts.fee {
        Some(f) => Some(send::parse_fee(f).map_err(refused)?),
        None => None,
    };

    // Taking the wallet's lock succeeds only when no node holds it. It is
    // dropped at once, and the wallet file itself is never opened.
    //
    // THREE OUTCOMES, NOT TWO (Codex findings C1 and C2). This was
    // `.is_ok()`, so a probe that FAILED fell through to queueing a signing
    // request — for a node that had not been shown to exist, with a wallet
    // whose lock this process could not even reach.
    match WalletLock::probe(&config.wallet_path()) {
        WalletLockState::Available => {
            return Err(format!(
                "the node is not running, so nothing can sign; nothing was queued. Start it \
                 with `veltris-node start --dir {}` and try again.",
                opts.dir.display()
            ));
        }
        WalletLockState::ProbeFailed { reason } => {
            return Err(format!(
                "whether the node is running could not be established, so nothing was \
                 queued. The wallet lock in {} could not be probed because: {reason}. This \
                 is a fault in reaching the lock file, not a sign of a running node — the \
                 usual causes are a data directory this account may not write to, a \
                 read-only volume, or a --dir that does not name the directory you meant. \
                 Nothing was signed, queued or changed.",
                opts.dir.display()
            ));
        }
        // Held: something has the wallet. It is asked to sign below, and the
        // wait's own message already distinguishes a node from a wallet
        // command if nothing answers.
        WalletLockState::Held { .. } => {}
    }

    let request = SendRequestFile {
        version: send::SEND_VERSION,
        id: send::new_request_id(),
        network: profile.id.to_string(),
        to: to.to_string(),
        amount_stardust,
        fee_stardust,
        created_unix: unix_now(),
    };
    send::queue_request(&opts.dir, &request).map_err(|e| format!("{e}"))?;

    let deadline = Instant::now() + Duration::from_secs(opts.wait);
    loop {
        // UNUSABLE IS NOT SILENCE (cycle 16). Until now this read returned an
        // `Option`, so a forged, mismatched or unreadable answer was the same
        // value as "no answer yet" -- the loop polled through it to its
        // deadline and then told the operator their request was still queued.
        // It stops here instead, and says what was there.
        let reply = send::read_result(&opts.dir, &request.id);
        if let send::SendReply::Unusable(why) = &reply {
            return Err(format!(
                "what is where the node's answer belongs is not this request's answer:                  {why} (request {}). Nothing has been read from it.",
                request.id
            ));
        }
        // ===== CYCLE 27, PRIORITY 2 requirement 8 =====
        //
        // UNCERTAINTY REACHES THE PERSON WITHOUT INVENTING A FACT. The answer
        // IS this request's, by id and version -- it cannot be dismissed as
        // somebody else's -- and it contradicts itself, so neither "sent" nor
        // "refused" is a statement this build may make. Until now the reader
        // handed the record over and the arm below printed `sent` above an
        // EMPTY txid line, then skipped the `check` line that would have let
        // the operator find out, because the txid it was testing was "".
        if let send::SendReply::Unresolved(why) = &reply {
            return Err(format!(
                "the node's answer to request {} CONTRADICTS ITSELF, so what this payment \
                 did is not known from it: {why}. Nothing has been assumed either way -- you \
                 have NOT been told the payment was sent and have NOT been told it was \
                 refused. The answer and every other record are untouched on disk. Do not \
                 send this payment again until they have been reconciled.",
                request.id
            ));
        }
        if let Some(r) = reply.answer() {
            if r.status == SendStatus::Submitted {
                // CYCLE 27, PRIORITY 2: DEFENCE IN DEPTH AT THE POINT OF THE
                // CLAIM. `read_result` now refuses this record, so this is the
                // second of two independent refusals rather than the only one.
                // It is here because THIS is the line that says "sent": the
                // old `unwrap_or_default()` turned an absent txid into "" and
                // printed the claim anyway.
                let Some(txid) = r.txid.clone().filter(|t| !t.is_empty()) else {
                    return Err(format!(
                        "the node's answer to request {} says the payment was SUBMITTED but \
                         names no transaction. That is not a statement this build will pass \
                         on: there is nothing to check and nothing that could be shown to \
                         have been spent. Nothing has been assumed about the payment.",
                        request.id
                    ));
                };
                // AND THE CLAIM COMES AFTER THE EVIDENCE, not before it. This
                // line used to be the FIRST thing printed in this arm, above a
                // txid the code had not yet looked at.
                println!("sent      {} VLTR to {to}", format_vltr(amount_stardust));
                println!("txid      {txid}");
                println!(
                    "fee       {} VLTR",
                    format_vltr(r.fee_stardust.unwrap_or(0))
                );
                println!(
                    "change    {} VLTR",
                    format_vltr(r.change_stardust.unwrap_or(0))
                );
                println!(
                    "state     in this node's mempool and offered to its relay peers; \
                     final once mined"
                );
                // CYCLE 11. The line above has always said "final once
                // mined" and, until the `tx` verb existed, offered no way to
                // find out whether it had been. Telling someone their payment
                // is provisional without telling them how to check is worse
                // than saying nothing.
                // CYCLE 27: UNCONDITIONAL NOW. The guard that used to be here
                // was the one that silently withheld this line whenever the
                // txid was "" -- that is, in exactly the case where the person
                // most needed a way to check. The txid cannot be empty here.
                println!(
                    "check     veltris-node tx --dir {} --txid {txid}",
                    opts.dir.display()
                );
                println!("request   {}", request.id);
                return Ok(());
            }
            // ========= THE THIRD OUTCOME REACHES THE PERSON =========
            //
            // CYCLE 19, PRIORITY 1: "Preserve distinct `Committed`,
            // `NotCommitted`, and `Indeterminate` outcomes through the
            // production call chain and CLI."
            //
            // Without this arm an indeterminate answer fell through to the
            // refusal text below and was printed as `internal: ...` -- the
            // same shape as "insufficient funds" or "the wallet is locked".
            // Every one of those means nothing was spent. This one does not,
            // and a person who reads it as a refusal does exactly the wrong
            // thing next, which is to send the payment again.
            // ===== CYCLE 23: THE TEXT MOVED, AND THE BRANCH IS NEW =====
            //
            // This arm used to hold the whole message inline, as ONE
            // paragraph written in cycle 19 for the only cause that existed
            // then. Cycle 23 added a second cause -- a retired operation id
            // with no transaction id and no proof that nothing was signed --
            // and that paragraph is FALSE of it in three places: it claims
            // the transaction was signed, it claims this node did not admit
            // it, and it tells the reader to wait for a final answer that
            // CANNOT ARRIVE, because the records a later round would have
            // reconciled are the ones that were retired.
            //
            // This file is a `[[bin]]`, so the mandatory `--lib` gate has
            // never covered one word of it, which is how a paragraph could
            // become false and stay false. The text is now
            // `send::indeterminate_guidance`, in the library, and `sq794`
            // asserts both branches.
            if r.status == SendStatus::Indeterminate {
                let txid = r.txid.clone().unwrap_or_default();
                let result_file = send::send_dir(&opts.dir)
                    .join(format!("{}.result", request.id))
                    .display()
                    .to_string();
                let body =
                    send::indeterminate_guidance(&r, &result_file, &opts.dir.display().to_string());
                return Err(format!(
                    "DID NOT COMPLETE, AND IT IS NOT KNOWN WHETHER IT WAS SENT.\n\
                     \n\
                     amount    {} VLTR to {to}\n\
                     txid      {}\n\
                     request   {}\n\
                     \n\
                     {body}",
                    format_vltr(amount_stardust),
                    if txid.is_empty() {
                        "(not recorded)"
                    } else {
                        &txid
                    },
                    request.id,
                ));
            }
            let e = r.error.unwrap_or(send::SendFailure {
                class: "failed".to_string(),
                detail: "the node refused the request".to_string(),
            });
            return Err(format!(
                "{}: {} (request {})",
                e.class, e.detail, request.id
            ));
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // Not a failure: the node has not reached it yet, and still will.
    println!("queued    request {}", request.id);
    println!(
        "state     the node has not answered within {}s; the request stays queued and \
         its answer will appear in {}",
        opts.wait,
        send::send_dir(&opts.dir)
            .join(format!("{}.result", request.id))
            .display()
    );
    std::process::exit(2);
}

/// Output from the run loop, gated by `log_level`.
///
/// Deliberately not a logging framework. Four methods, one comparison, no
/// targets, no dynamic dispatch, no dependency — the node's operator output is a
/// few dozen lines on a terminal or in a service manager's journal, and anything
/// larger than this would be scaffolding around a decision that fits in a
/// `match`.
///
/// **Only `start` goes through it.** `check`, `status`, `genesis`, `address`,
/// and `version` print what they were asked for whatever the level: they are
/// questions with answers, not a running node's log, and silencing an answer
/// because a configuration file said `error` would be absurd.
struct Log {
    level: LogLevel,
}

impl Log {
    fn say(&self, line: LogLevel, message: std::fmt::Arguments<'_>) {
        if !self.level.allows(line) {
            return;
        }
        // Warnings and errors go to stderr so a service manager, a pipe, or a
        // `2>` redirection can separate them from the ordinary chatter without
        // parsing it.
        if line <= LogLevel::Warn {
            eprintln!("{message}");
        } else {
            println!("{message}");
        }
    }
    fn error(&self, m: std::fmt::Arguments<'_>) {
        self.say(LogLevel::Error, m)
    }
    fn warn(&self, m: std::fmt::Arguments<'_>) {
        self.say(LogLevel::Warn, m)
    }
    fn info(&self, m: std::fmt::Arguments<'_>) {
        self.say(LogLevel::Info, m)
    }
    fn debug(&self, m: std::fmt::Arguments<'_>) {
        self.say(LogLevel::Debug, m)
    }
}

fn print_status(node: &Node) -> Result<(), String> {
    let s = node.status().map_err(|e| format!("{e}"))?;
    print_status_view(&veltris::econ_node::query::StatusView::from(&s));
    Ok(())
}

/// The `status` lines, the same whether the node answered a query or this
/// process opened a stopped node.
fn print_status_view(s: &veltris::econ_node::query::StatusView) {
    println!("network    {}", s.network);
    println!("height     {}", s.height);
    println!("tip        {}", s.tip);
    println!("issuance   {} stardust", s.issuance);
    println!("mempool    {}", s.mempool);
    println!(
        "wallet     {} confirmed / {} available (stardust)",
        s.wallet_confirmed, s.wallet_available
    );
    match s.indexed_height {
        Some(h) => println!("index      height {h}"),
        None => println!("index      disabled"),
    }
    println!("peers      {}", s.peers);
    println!("connections {}", s.connections);
    // WHAT A BLOCK CURRENTLY COSTS. Until cycle 11 `status` said nothing
    // about difficulty, so an operator could not tell whether their hashrate
    // was worth anything. `nbits` is the compact form in the header; the
    // expanded target is for comparing with a hash by eye.
    //
    // "of the tip" is in the label on purpose: this is the target the tip
    // block satisfied, not the one the next block will be graded against.
    match (s.tip_nbits, s.tip_target.as_deref()) {
        (Some(n), Some(t)) => {
            println!("difficulty nbits {n:08x} of the tip");
            println!("target     {t}");
        }
        _ => println!("difficulty unknown (the tip's header could not be read)"),
    }
    println!("mining     {}", if s.mining { "on" } else { "off" });
    println!("uptime     {}s", s.uptime);
}

/// Build identity, in one machine-readable line plus the network it serves.
///
/// The first token is the version and nothing else, so `veltris-node version`
/// can be diffed by a deployment script without parsing. The network is on the
/// same output because "the right version of the wrong network" is a real
/// mistake and one line should rule it out.
fn print_version() {
    let network = NetworkProfile::default_for_init();
    println!("{}", veltris::BUILD_VERSION);
    println!("network {}", network.id);
    println!("genesis {}", network.genesis_hash_hex().unwrap_or("unset"));
}

fn print_genesis(profile: &NetworkProfile) -> Result<(), String> {
    if let Some(reason) = profile.unavailable_reason() {
        return Err(format!(
            "network `{}` cannot be run yet: {reason}. There is no genesis to print.",
            profile.id
        ));
    }
    let header = profile.genesis_header().map_err(|e| format!("{e}"))?;
    let target = veltris::compact_target::decode_compact_target(header.nbits, profile.pow_limit)
        .map_err(|e| format!("the genesis target is invalid: {e:?}"))?;
    println!("network    {}", profile.id);
    println!("magic      0x{:08X}", profile.magic);
    println!("timestamp  {}", header.timestamp);
    println!("nonce      {}", header.nonce);
    println!(
        "hash       {}",
        profile.genesis_hash_hex().unwrap_or("unset")
    );
    println!("pow limit  {}", power_of_two(profile.pow_limit));
    println!("target     {}", power_of_two(target));
    println!(
        "veltrishash {} bytes / {} iterations",
        profile.pow_params.scratchpad_bytes, profile.pow_params.iterations
    );
    println!();
    // Only the private testnet has an allocation, and its key is published.
    if profile.id != testnet::NETWORK_ID {
        if !(profile.allocations)().is_empty() {
            return Err(format!(
                "network `{}` has a genesis allocation this build cannot describe",
                profile.id
            ));
        }
        println!("genesis allocation: none. No premine: every coin is mined.");
        return Ok(());
    }
    println!("genesis allocation (TESTNET FAUCET — the key is published):");
    println!("  address  {}", testnet::faucet_address().encode());
    println!(
        "  outputs  {} x {} stardust = {}",
        testnet::FAUCET_OUTPUTS,
        testnet::FAUCET_OUTPUT_STARDUST,
        testnet::total_allocation()
    );
    println!(
        "  seed     {:?}",
        std::str::from_utf8(testnet::FAUCET_SEED_TAG).unwrap_or("<binary>")
    );
    println!();
    println!("Mainnet has no premine and is unaffected by any of this.");
    Ok(())
}

/// `2^n` when `value` is a power of two, else its hex.
fn power_of_two(value: veltris::u256::U256) -> String {
    (0..256u32)
        .find(|&n| veltris::u256::U256::pow2(n) == value)
        .map(|n| format!("2^{n}"))
        .unwrap_or_else(|| format!("0x{}", value.to_hex()))
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(testnet::GENESIS_TIMESTAMP)
}

/// How often a running node prints its heartbeat.
const STATUS_EVERY_SECS: u64 = 30;

/// How soon the first heartbeat comes, so a new node confirms early that it
/// found its peers.
const FIRST_STATUS_SECS: u64 = 5;

/// The floor between two `debug` round traces. Without it a mining node would
/// emit thousands a second.
const TRACE_EVERY_SECS: u64 = 1;

/// A UTC timestamp for a log line: `YYYY-MM-DD HH:MM:SSZ`.
///
/// Computed from the Unix epoch with the civil-from-days algorithm rather than
/// pulled from a date crate, because this binary has no date dependency and a
/// log timestamp is not worth adding one for. Operator-facing only — nothing
/// consensus-visible reads it.
fn stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

/// Howard Hinnant's `civil_from_days`: days since the Unix epoch to a calendar
/// date, exactly, with no table and no leap-year special cases.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}
