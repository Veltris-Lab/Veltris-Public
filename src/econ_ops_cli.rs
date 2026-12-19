//! `veltris-ops` — operational validation for the private economic testnet
//! (Phase 122).
//!
//! Six verbs. Five of them a person runs; the sixth (`node`) is the worker a
//! process cluster spawns, and is documented because hiding it would make the
//! process tree confusing rather than simple.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

use veltris::econ_ops::{
    BenchConfig, Fault, FleetOptions, FleetTopology, ProcessCluster, SoakConfig, StopSignal,
    WorkerOptions, bench, checks, faults, logs, process, resources, scaling, soak,
};

const USAGE: &str = "\
veltris-ops — operational validation for the Veltris private economic testnet

USAGE:
    veltris-ops <COMMAND> [OPTIONS]

COMMANDS:
    cluster   Launch a local cluster and run the standard validation pass.
    soak      Drive a cluster for a while under load, verifying as it goes.
    bench     Run the repeatable benchmarks and print the measurements.
    faults    Inject every failure and report what recovered.
    metrics   Print one resource sample and say where the numbers come from.
    multihost Validate a fleet described by an inventory, and record what it saw.
    node      Run one node as a worker process (used by `cluster --processes`).
    genesis-grind  Grind the public testnet's genesis for a launch timestamp.
    genesis-verify Check a public testnet genesis: timestamp, nonce and hash.
    version   Print the build version, and exit.

COMMON OPTIONS:
    --root <PATH>       Where data directories go (default: a fresh temp dir)
    -h, --help          This text.
    -V, --version       The build version.

cluster:
    --nodes <N>         How many nodes (default: 3). `--nodes all` runs 2, 3, 5.
    --processes         Use real child processes instead of in-process nodes.
    --secs <N>          With --processes: the children's lifetime ceiling (180).
    --blocks <N>        With --processes: blocks the seed mines (default 3).
    --star              With --processes: wire the followers to node 0 only.
                        The default is a full mesh — the shape that exposed
                        finding F-1. See docs/testnet/Operational-Correctness.md.

soak:
    --nodes <N>         How many nodes (default: 3)
    --secs <N>          How long to run (default: 60)
    --no-mine           Do not mine.
    --no-tx             Do not generate transactions.
    --verify-secs <N>   Verify every N seconds (default: 10)
    --restart-secs <N>  Restart a node every N seconds (0 disables; default: 30)
    --sample-secs <N>   Sample memory and CPU every N seconds (default: 5)
    --max-blocks <N>    Stop mining after N blocks (0 = no limit)
    --no-hardening      Widen the connection bounds (they are never removed).
    --log <PATH>        Also write the log here.
    --csv <PATH>        Write one metrics row per sample here.

bench:
    --iterations <N>    Samples per benchmark (default: 20)
    --blocks <N>        Fixture chain height (default: 20)
    --csv <PATH>        Write the measurements here as CSV.
    --scaling           Sweep the input sizes instead: the paths Phase 120
                        measured as super-linear. See
                        docs/performance/Performance-Optimization.md.

faults:
    --only <NAME>       Inject one fault. Names: unexpected-termination,
                        interrupted-synchronization, peer-disconnect,
                        repeated-reconnect, configuration-error, corrupted-index.

multihost:
    --inventory <PATH>  The fleet to validate (required, unless generating one)
    --generate-inventory  Write a single-host example inventory and exit.
                        With --dir, points it at that data directory.
    --scenario <NAME>   Run only this scenario (repeatable). Names:
                        reachability, health, identity, build-uniformity,
                        peer-topology, convergence, chain-progress,
                        restart-recovery, peer-loss-and-catch-up.
                        Opt-in, run only when named: tx-relay -- asks the
                        `faucet` host for ONE payout and checks every other
                        host's relay listener holds that transaction.
                        Opt-in: clean-join -- starts a node HERE, in a new
                        directory, whose only peer is [join].peer, and checks
                        it reaches the established chain from genesis.
    --start-local       Start any host that has a `dir` and is not answering,
                        and stop it again afterwards. Without this the harness
                        only attaches, and the scenarios needing process
                        control are reported as skipped rather than passed.
    --allow-control     Let restart-recovery and peer-loss-and-catch-up stop
                        and start hosts that have `control` in the inventory
                        (ssh to the host, then sudo -n systemctl on its unit).
                        Without it no remote command is ever run.
    --target <NAME>     The host those two scenarios act on (repeatable, in
                        order). Refused unless it can be stopped and started.
    --seed-list <PATH>  clean-join configures its clean node with ONLY this
                        published seed list (seeds and relay_peers verbatim,
                        no peers, default ports) instead of [join].peer, and
                        also requires it to serve one faucet transaction
                        through relay. [join].peer must be a listed seed.
    --join-bind <IP>    Where that clean node listens (default 127.0.0.2).
    --json <PATH>       Write the whole run as JSON.
    --csv <PATH>        Write one row per host per scenario.

    It reaches every host through the read-only operator surface, so without
    --allow-control it can never spend or stop anything it did not start. With
    it, every stop and start is recorded in the report, and a host it stopped
    is started again before the run ends, even when a scenario fails. Memory
    and CPU are recorded only for hosts it started; for the rest they are null,
    not zero.

    `reachability` and `health` are separate on purpose: a host that answers and
    reports itself unavailable passes the first and fails the second, because a
    node that cannot be reached and a node that cannot read its own state need
    different things looked at. Every record carries which it was.

genesis-grind / genesis-verify (the public genesis ceremony,
docs/release/Genesis-Ceremony.md):
    --network <ID>      Required: veltris-public-testnet-1, the only network
                        whose genesis comes from the ceremony. Every other
                        network is refused.
    --timestamp <UNIX>  Required: the genesis timestamp, in Unix seconds — the
                        announced start of mining.
    --nonce <N>         genesis-verify: the nonce to check.
    --hash <HEX>        genesis-verify: the genesis hash to check (64 lowercase
                        hex digits).
    --first             genesis-verify: also check that no smaller nonce meets
                        the target, i.e. that the nonce is the one grinding
                        from zero finds. Costs as much as grinding.
    --ceremony-authorization <PATH>
                        genesis-grind: an operator authorization record. Required
                        for veltris-mainnet and refused without one, before any
                        hashing. The flag only locates the record; its contents
                        authorize, and must name this exact network and
                        timestamp plus two different people. See
                        docs/release/Mainnet-Ceremony-Authorization-Boundary.md.

    genesis-grind searches nonces from 0 with the network's own target and
    VeltrisHash parameters, accepts its result only after genesis-verify's
    check passes, and prints the transcript. Running either during
    development is not the ceremony and pins nothing: a genesis enters the
    node only through a reviewed change to its network profile.
    Exit status: 0 valid, 2 invalid (the reason is printed), 1 usage error.

node (worker):
    --dir <PATH>        Data directory (required)
    --p2p-port <N>      Header + body port (0 = OS-assigned)
    --relay-port <N>    Transaction-relay port (0 = OS-assigned)
    --peer <ADDR>       Header + body peer (repeatable)
    --seed <ADDR>       Transaction-relay peer (repeatable)
    --mine              Mine while running.
    --run-secs <N>      Stop after N seconds (0 = until asked)
    --blocks <N>        Stop after mining N blocks (0 = no limit)
    --no-hardening      Widen the connection bounds.
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return;
    }
    // A validation tool that cannot say which build produced its numbers makes
    // those numbers unciteable (Phase 126 M4).
    if args
        .iter()
        .any(|a| a == "-V" || a == "--version" || a == "version")
    {
        println!("{}", veltris::BUILD_VERSION);
        return;
    }
    match run(&args) {
        Ok(true) => {}
        Ok(false) => {
            // The work ran; its verdict was a failure. Exit non-zero so a script
            // can tell the difference between "did not run" and "ran and failed".
            std::process::exit(2);
        }
        Err(message) => {
            eprintln!("error: {message}");
            std::process::exit(1);
        }
    }
}

#[derive(Default)]
struct Options {
    root: Option<PathBuf>,
    dir: Option<PathBuf>,
    nodes: Option<String>,
    secs: Option<u64>,
    run_secs: Option<u64>,
    iterations: Option<usize>,
    blocks: Option<u64>,
    verify_secs: Option<u64>,
    restart_secs: Option<u64>,
    sample_secs: Option<u64>,
    max_blocks: Option<u64>,
    p2p_port: u16,
    relay_port: u16,
    peers: Vec<String>,
    seeds: Vec<String>,
    only: Option<String>,
    log: Option<PathBuf>,
    csv: Option<PathBuf>,
    mine: bool,
    no_mine: bool,
    no_tx: bool,
    no_hardening: bool,
    processes: bool,
    star: bool,
    scaling: bool,
    inventory: Option<PathBuf>,
    json: Option<PathBuf>,
    scenario: Vec<String>,
    start_local: bool,
    generate: bool,
    allow_control: bool,
    targets: Vec<String>,
    seed_list: Option<PathBuf>,
    join_bind: Option<String>,
    network: Option<String>,
    timestamp: Option<u64>,
    nonce: Option<u64>,
    hash: Option<String>,
    first: bool,
    ceremony_authorization: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<(String, Options), String> {
    let command = args[0].clone();
    let mut o = Options::default();
    let mut i = 1;
    let next = |i: &mut usize, what: &str| -> Result<String, String> {
        *i += 1;
        args.get(*i)
            .cloned()
            .ok_or_else(|| format!("{what} needs a value"))
    };
    while i < args.len() {
        match args[i].as_str() {
            "--root" => o.root = Some(PathBuf::from(next(&mut i, "--root")?)),
            "--dir" => o.dir = Some(PathBuf::from(next(&mut i, "--dir")?)),
            "--nodes" => o.nodes = Some(next(&mut i, "--nodes")?),
            "--secs" => o.secs = Some(number(&next(&mut i, "--secs")?)?),
            "--run-secs" => o.run_secs = Some(number(&next(&mut i, "--run-secs")?)?),
            "--iterations" => o.iterations = Some(number(&next(&mut i, "--iterations")?)? as usize),
            "--blocks" => o.blocks = Some(number(&next(&mut i, "--blocks")?)?),
            "--verify-secs" => o.verify_secs = Some(number(&next(&mut i, "--verify-secs")?)?),
            "--restart-secs" => o.restart_secs = Some(number(&next(&mut i, "--restart-secs")?)?),
            "--sample-secs" => o.sample_secs = Some(number(&next(&mut i, "--sample-secs")?)?),
            "--max-blocks" => o.max_blocks = Some(number(&next(&mut i, "--max-blocks")?)?),
            "--p2p-port" => o.p2p_port = number(&next(&mut i, "--p2p-port")?)? as u16,
            "--relay-port" => o.relay_port = number(&next(&mut i, "--relay-port")?)? as u16,
            "--peer" => o.peers.push(next(&mut i, "--peer")?),
            "--seed" => o.seeds.push(next(&mut i, "--seed")?),
            "--only" => o.only = Some(next(&mut i, "--only")?),
            "--log" => o.log = Some(PathBuf::from(next(&mut i, "--log")?)),
            "--csv" => o.csv = Some(PathBuf::from(next(&mut i, "--csv")?)),
            "--mine" => o.mine = true,
            "--no-mine" => o.no_mine = true,
            "--no-tx" => o.no_tx = true,
            "--no-hardening" => o.no_hardening = true,
            "--processes" => o.processes = true,
            "--star" => o.star = true,
            "--scaling" => o.scaling = true,
            "--inventory" => o.inventory = Some(PathBuf::from(next(&mut i, "--inventory")?)),
            "--json" => o.json = Some(PathBuf::from(next(&mut i, "--json")?)),
            "--scenario" => o.scenario.push(next(&mut i, "--scenario")?),
            "--start-local" => o.start_local = true,
            "--allow-control" => o.allow_control = true,
            "--target" => o.targets.push(next(&mut i, "--target")?),
            "--seed-list" => o.seed_list = Some(PathBuf::from(next(&mut i, "--seed-list")?)),
            "--join-bind" => o.join_bind = Some(next(&mut i, "--join-bind")?),
            "--generate-inventory" => o.generate = true,
            "--network" => o.network = Some(next(&mut i, "--network")?),
            "--timestamp" => o.timestamp = Some(number(&next(&mut i, "--timestamp")?)?),
            "--nonce" => o.nonce = Some(number(&next(&mut i, "--nonce")?)?),
            "--hash" => o.hash = Some(next(&mut i, "--hash")?),
            "--first" => o.first = true,
            "--ceremony-authorization" => {
                o.ceremony_authorization =
                    Some(PathBuf::from(next(&mut i, "--ceremony-authorization")?))
            }
            other => return Err(format!("unknown option: {other}")),
        }
        i += 1;
    }
    Ok((command, o))
}

fn number(text: &str) -> Result<u64, String> {
    text.parse()
        .map_err(|_| format!("`{text}` is not a number"))
}

/// Returns whether the work's verdict was a pass.
fn run(args: &[String]) -> Result<bool, String> {
    let (command, o) = parse(args)?;
    match command.as_str() {
        "cluster" => cluster(&o),
        "soak" => run_soak(&o),
        "bench" => run_bench(&o),
        "faults" => run_faults(&o),
        "metrics" => {
            print_metrics();
            Ok(true)
        }
        "multihost" => multihost(&o),
        "node" => worker(&o),
        "genesis-grind" => genesis_grind(&o),
        "genesis-verify" => genesis_verify(&o),
        other => Err(format!("unknown command: {other}\n\n{USAGE}")),
    }
}

// ---------------------------------------------------------------------------
// the public genesis ceremony
// ---------------------------------------------------------------------------

/// The network and timestamp both ceremony commands require.
fn ceremony_inputs(o: &Options) -> Result<(veltris::econ_node::NetworkProfile, u64), String> {
    use veltris::econ_node::ceremony;
    let id = o.network.as_deref().ok_or(
        "--network is required: veltris-public-testnet-1, the only network whose genesis \
         comes from the ceremony",
    )?;
    let profile = ceremony::ceremony_profile(id).map_err(|e| e.to_string())?;
    let timestamp = o
        .timestamp
        .ok_or("--timestamp <UNIX SECONDS> is required: the announced start of mining")?;
    if timestamp == 0 {
        return Err("--timestamp must be a real time, not 0".to_string());
    }
    Ok((profile, timestamp))
}

fn print_genesis(g: &veltris::econ_node::ceremony::CeremonyGenesis) {
    use veltris::econ_node::ceremony::{power_of_two, utc};
    println!("network      {}", g.network);
    println!("magic        0x{:08X}", g.magic);
    println!("timestamp    {} ({})", g.timestamp, utc(g.timestamp));
    println!("nbits        0x{:08X}", g.nbits);
    println!("target       {}", power_of_two(g.target));
    println!("pow limit    {}", power_of_two(g.pow_limit));
    println!(
        "veltrishash  {} bytes / {} iterations",
        g.scratchpad_bytes, g.iterations
    );
    println!("allocation   none: no premine, no faucet, no creator allocation");
    println!("nonce        {}", g.nonce);
    println!("hash         {}", g.hash);
    println!("header       {}", g.header_hex);
}

fn genesis_grind(o: &Options) -> Result<bool, String> {
    use veltris::econ_node::ceremony;
    if o.nonce.is_some() || o.hash.is_some() || o.first {
        return Err("--nonce, --hash and --first belong to genesis-verify".to_string());
    }
    let (profile, timestamp) = ceremony_inputs(o)?;
    // THE GATE, BEFORE ANY HASHING. A mainnet candidate search is refused here
    // unless an operator authorization record permits this exact network and
    // timestamp. Until this existed, `genesis-grind --network veltris-mainnet`
    // simply ran: the integration test that expected a refusal instead
    // performed a real 2^243 grind for 7h25m. `genesis-verify` is deliberately
    // NOT gated -- Genesis-Ceremony.md §7.2 requires a third party to verify a
    // published candidate independently, and its cost is bounded by the nonce
    // the caller supplies.
    let authorization =
        ceremony::authorize_grind(profile.id, timestamp, o.ceremony_authorization.as_deref())
            .map_err(|e| e.to_string())?;
    if let Some(a) = &authorization {
        eprintln!(
            "authorized by {} with witness {} for {} at timestamp {}",
            a.operator, a.witness, a.network, a.timestamp
        );
    }
    eprintln!(
        "grinding {} genesis for timestamp {} from nonce 0 (one core)",
        profile.id, timestamp
    );
    let started = std::time::Instant::now();
    let g = ceremony::grind(&profile, timestamp, 100_000, |tried| {
        let secs = started.elapsed().as_secs_f64().max(0.001);
        eprintln!(
            "  {tried} nonces tried, {:.0} hashes/s",
            tried as f64 / secs
        );
    })
    .map_err(|e| e.to_string())?;
    println!("Veltris public genesis — grind result (verified)");
    print_genesis(&g);
    println!(
        "tried        {} nonces in {:.1}s",
        g.nonce + 1,
        started.elapsed().as_secs_f64()
    );
    println!();
    println!("Independent verification:");
    println!(
        "  veltris-ops genesis-verify --network {} --timestamp {} --nonce {} --hash {} --first",
        g.network, g.timestamp, g.nonce, g.hash
    );
    println!();
    println!(
        "This result pins nothing. A genesis enters the node only through a reviewed \
         change to the network profile (docs/release/Genesis-Ceremony.md)."
    );
    Ok(true)
}

fn genesis_verify(o: &Options) -> Result<bool, String> {
    use veltris::econ_node::ceremony;
    let (profile, timestamp) = ceremony_inputs(o)?;
    let nonce = o.nonce.ok_or("--nonce <N> is required")?;
    let hash = o.hash.as_deref().ok_or("--hash <HEX> is required")?;
    match ceremony::verify(&profile, timestamp, nonce, hash, o.first) {
        Ok(g) => {
            println!("Veltris public genesis — VALID");
            print_genesis(&g);
            println!(
                "first nonce  {}",
                if o.first {
                    "yes: no smaller nonce meets the target"
                } else {
                    "not checked (pass --first)"
                }
            );
            Ok(true)
        }
        Err(e) => {
            println!("Veltris public genesis — INVALID");
            println!("network      {}", profile.id);
            println!("timestamp    {timestamp}");
            println!(
                "target       {}",
                veltris::econ_node::ceremony::power_of_two(
                    veltris::compact_target::decode_compact_target(
                        profile.genesis_nbits,
                        profile.pow_limit
                    )
                    .map_err(|e| format!("{e:?}"))?
                )
            );
            println!("nonce        {nonce}");
            println!("hash given   {hash}");
            println!("{e}");
            Ok(false)
        }
    }
}

// ---------------------------------------------------------------------------
// multihost
// ---------------------------------------------------------------------------

fn multihost(o: &Options) -> Result<bool, String> {
    use veltris::econ_ops::multihost::{
        DEFAULT_JOIN_BIND, Fleet, Inventory, Scenario, example_inventory,
    };

    // Generating an inventory is a separate job from running one, and doing it
    // first means an operator's first command produces a file that is known to
    // parse rather than a template they have to debug.
    if o.generate {
        let path = o
            .inventory
            .clone()
            .unwrap_or_else(|| PathBuf::from("veltris-inventory.toml"));
        let dir = o
            .dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("veltris-testnet"));
        let inv = example_inventory(&dir, 28446);
        inv.save(&path).map_err(|e| e.to_string())?;
        println!("wrote {}", path.display());
        println!();
        println!("It describes one host on this machine. Edit it, then:");
        println!("  veltris-ops multihost --inventory {}", path.display());
        return Ok(true);
    }

    let path = o
        .inventory
        .clone()
        .ok_or("multihost needs --inventory <PATH> (or --generate-inventory)")?;
    let inventory = Inventory::load(&path).map_err(|e| e.to_string())?;

    let scenarios: Vec<Scenario> = if o.scenario.is_empty() {
        Scenario::all().to_vec()
    } else {
        let mut chosen = Vec::new();
        for name in &o.scenario {
            let s = Scenario::parse(name).ok_or_else(|| {
                format!(
                    "unknown scenario `{name}`. Known: {}",
                    Scenario::known()
                        .iter()
                        .map(|s| s.name())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
            chosen.push(s);
        }
        chosen
    };

    let remote: Vec<String> = inventory
        .hosts
        .iter()
        .filter(|h| h.control.is_some())
        .map(|h| h.name.clone())
        .collect();
    let mut fleet = Fleet::attach(inventory);
    fleet.allow_control(o.allow_control);
    fleet.set_targets(&o.targets).map_err(|e| e.to_string())?;
    match (&o.seed_list, &o.join_bind) {
        (Some(list), bind) => {
            let bind = bind.as_deref().unwrap_or(DEFAULT_JOIN_BIND);
            fleet.set_seed_list(list, bind).map_err(|e| e.to_string())?;
            println!(
                "clean-join will give its clean node ONLY the seed list {}, listening on {bind}",
                list.display()
            );
        }
        (None, Some(_)) => return Err("--join-bind only means something with --seed-list".into()),
        (None, None) => {}
    }
    // Say before anything happens whether this run may stop a node, so the
    // operator reads it while there is still time to press Ctrl-C.
    if !remote.is_empty() {
        if o.allow_control {
            println!(
                "control   ALLOWED: may stop and start {}",
                remote.join(", ")
            );
        } else {
            println!(
                "control   configured for {} but NOT allowed (no --allow-control): nothing \
                 remote will be stopped",
                remote.join(", ")
            );
        }
    }
    if scenarios.contains(&Scenario::TxRelay) {
        println!(
            "tx-relay  will ask the `faucet` host for ONE payout, to an unspendable address, \
             and then only ask the others whether they hold it"
        );
    }
    if o.start_local {
        let started = fleet.start_controllable().map_err(|e| e.to_string())?;
        if started.is_empty() {
            println!("started   nothing — every controllable host was already answering");
        } else {
            println!("started   {}", started.join(", "));
        }
        // A node needs a moment to bind its listeners and open its chain before
        // a probe means anything. Reachability would otherwise fail on a fleet
        // this harness had just launched itself, which is a harness bug wearing
        // the costume of a finding.
        std::thread::sleep(Duration::from_secs(3));
    }

    let run = fleet.run(&scenarios, &path.display().to_string());
    print!("{}", run.to_text());
    // Each scenario already puts back what it stopped; this only speaks if
    // something is still stopped, which would be worth reading.
    for line in fleet.restore_stopped() {
        println!("  restore   {line}");
    }

    if let Some(p) = &o.json {
        std::fs::write(p, run.to_json())
            .map_err(|e| format!("could not write {}: {e}", p.display()))?;
        println!("  json      {}", p.display());
    }
    if let Some(p) = &o.csv {
        std::fs::write(p, run.to_csv())
            .map_err(|e| format!("could not write {}: {e}", p.display()))?;
        println!("  csv       {}", p.display());
    }

    // The Fleet's Drop stops anything this harness started, so a failed run
    // leaves no node behind holding a data-directory lock.
    Ok(run.passed())
}

// ---------------------------------------------------------------------------
// cluster
// ---------------------------------------------------------------------------

fn cluster(o: &Options) -> Result<bool, String> {
    if o.processes {
        return process_cluster(o);
    }
    let sizes: Vec<usize> = match o.nodes.as_deref() {
        Some("all") => vec![2, 3, 5],
        Some(text) => vec![number(text)? as usize],
        None => vec![3],
    };
    let mut all_passed = true;
    for n in sizes {
        let root = o.root.as_ref().map(|r| r.join(format!("{n}-nodes")));
        let result = checks::validate_cluster(n, root).map_err(|e| e.to_string())?;
        print!("{}", result.to_text());
        println!();
        all_passed &= result.passed();
    }
    Ok(all_passed)
}

fn process_cluster(o: &Options) -> Result<bool, String> {
    let n = match o.nodes.as_deref() {
        Some("all") | None => 3,
        Some(text) => number(text)? as usize,
    };
    let secs = o.secs.unwrap_or(180);
    // A miner that never stops has no settled tip for the others to agree on,
    // so a bounded target is the default here.
    let blocks = o.blocks.unwrap_or(3);
    let exe = std::env::current_exe().map_err(|_| "cannot find this executable".to_string())?;
    let root = o
        .root
        .clone()
        .unwrap_or_else(|| veltris::econ_ops::unique_root("proccluster"));
    println!("launching {n} worker process(es), mining {blocks} block(s), ceiling {secs}s");

    let topology = if o.star {
        FleetTopology::Star
    } else {
        FleetTopology::Mesh
    };
    let options = FleetOptions {
        hardening: !o.no_hardening,
        topology,
        ..FleetOptions::new(n, blocks, secs)
    };
    println!(
        "topology: {}",
        match topology {
            FleetTopology::Mesh => "mesh — every node syncs from every other",
            FleetTopology::Star => "star — followers sync from node 0",
        }
    );
    let mut fleet = ProcessCluster::launch(&exe, &root, &options).map_err(|e| e.to_string())?;
    for (i, node) in fleet.nodes.iter().enumerate() {
        println!(
            "  node{i} pid {:?} p2p {} relay {}",
            node.pid(),
            node.p2p_port,
            node.relay_port
        );
    }

    let deadline = Duration::from_secs(secs.max(60));
    // With no block target there is nothing to wait for, and a miner that never
    // stops never settles — so say so rather than claim a pass.
    let started = std::time::Instant::now();
    let mined = blocks == 0 || fleet.wait_height(blocks, deadline);
    let at_height = started.elapsed();
    let converged = fleet.wait_converged(deadline);
    let at_converged = started.elapsed();
    // The convergence time is the number Phase 123 is judged on — print it
    // whether the run passed or gave up, so a failure says how long it waited.
    println!(
        "  reached height {} after {:.1}s; {} after {:.1}s",
        blocks,
        at_height.as_secs_f64(),
        if converged {
            "converged"
        } else {
            "gave up waiting for a common tip"
        },
        at_converged.as_secs_f64()
    );
    for i in 0..fleet.nodes.len() {
        match fleet.status(i) {
            Some(s) => println!(
                "  node{i} height {} mined {} peers {} connections {}",
                s.height, s.mined, s.peers, s.connections
            ),
            None => println!("  node{i} reported nothing"),
        }
    }
    // A mining round is not interruptible part-way, so a worker can take one
    // round to notice the stop file.
    let codes = fleet
        .stop_all(Duration::from_secs(180))
        .map_err(|e| e.to_string())?;
    let clean = codes.iter().all(|c| *c == Some(0));
    println!("exit codes {codes:?}");

    let passed = mined && converged && clean;
    println!(
        "\nmined {}   converged {}   clean shutdown {}\nRESULT: {}",
        if blocks == 0 {
            "not asked"
        } else {
            yesno(mined)
        },
        yesno(converged),
        yesno(clean),
        if passed { "PASS" } else { "FAIL" }
    );
    Ok(passed)
}

fn yesno(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

// ---------------------------------------------------------------------------
// soak
// ---------------------------------------------------------------------------

fn run_soak(o: &Options) -> Result<bool, String> {
    let mut config = SoakConfig {
        nodes: match o.nodes.as_deref() {
            Some(text) => number(text)? as usize,
            None => 3,
        },
        duration: Duration::from_secs(o.secs.unwrap_or(60)),
        mining: !o.no_mine,
        transactions: !o.no_tx,
        verify_every: Duration::from_secs(o.verify_secs.unwrap_or(10).max(1)),
        sample_every: Duration::from_secs(o.sample_secs.unwrap_or(5).max(1)),
        max_blocks: o.max_blocks.unwrap_or(0),
        hardening: !o.no_hardening,
        log_file: o.log.clone(),
        csv_file: o.csv.clone(),
        ..SoakConfig::default()
    };
    config.restart_every = match o.restart_secs {
        Some(0) => None,
        Some(n) => Some(Duration::from_secs(n)),
        None => Some(Duration::from_secs(30)),
    };
    if let Some(root) = o.root.clone() {
        config.root = root;
    }

    // Ctrl-C ends the soak at the end of the current iteration, so it still
    // shuts the fleet down cleanly and still writes its report.
    let stop = StopSignal::new();
    {
        let flag = stop.flag();
        let _ = ctrlc::set_handler(move || flag.store(true, Ordering::SeqCst));
    }

    println!("soak: {}", config.summary());
    println!("press Ctrl-C to stop early\n");
    let report = soak::run_soak_until(config, &stop).map_err(|e| e.to_string())?;
    print!("{}", report.to_text());
    Ok(report.passed())
}

// ---------------------------------------------------------------------------
// bench
// ---------------------------------------------------------------------------

fn run_bench(o: &Options) -> Result<bool, String> {
    let mut config = BenchConfig {
        iterations: o.iterations.unwrap_or(20).max(1),
        blocks: o.blocks.unwrap_or(20),
        ..BenchConfig::default()
    };
    if let Some(root) = o.root.clone() {
        config.root = root;
    }
    let report = if o.scaling {
        println!("running the scaling sweep (this takes a few minutes)\n");
        scaling::run_all(&config).map_err(|e| e.to_string())?
    } else {
        println!("running benchmarks (this takes a moment)\n");
        bench::run_all(&config).map_err(|e| e.to_string())?
    };
    print!("{}", report.to_text());
    if let Some(path) = o.csv.as_ref() {
        std::fs::write(path, report.to_csv())
            .map_err(|_| "could not write the csv file".to_string())?;
        println!("\nmeasurements written as csv");
    }
    Ok(true)
}

// ---------------------------------------------------------------------------
// faults
// ---------------------------------------------------------------------------

fn run_faults(o: &Options) -> Result<bool, String> {
    let root = o
        .root
        .clone()
        .unwrap_or_else(|| veltris::econ_ops::unique_root("faults"));
    let outcomes = match o.only.as_deref() {
        Some(name) => {
            let fault =
                Fault::parse(name).ok_or_else(|| format!("unknown fault: {name}\n\n{USAGE}"))?;
            vec![faults::inject(fault, &root.join(fault.name()))]
        }
        None => faults::run_all(Some(root)),
    };
    print!("{}", faults::render(&outcomes));
    Ok(outcomes.iter().all(|f| f.recovered))
}

// ---------------------------------------------------------------------------
// metrics
// ---------------------------------------------------------------------------

fn print_metrics() {
    println!("resource sampling");
    println!("  supported  {}", yesno(resources::sampling_supported()));
    println!("  source     {}", resources::sampling_source());
    let mut meter = resources::ResourceMeter::new();
    // Two samples: the second one has an interval to compute a rate over.
    let _ = meter.sample();
    std::thread::sleep(Duration::from_millis(200));
    let s = meter.sample();
    println!(
        "  memory     {}",
        s.rss_mb()
            .map(|m| format!("{m:.1} MB"))
            .unwrap_or_else(|| "n/a".into())
    );
    println!(
        "  cpu        {}",
        s.cpu_percent
            .map(|c| format!("{c:.1}% of one core"))
            .unwrap_or_else(|| "n/a".into())
    );
    println!(
        "  cpu total  {}",
        s.cpu_micros
            .map(|u| format!("{:.3}s", u as f64 / 1e6))
            .unwrap_or_else(|| "n/a".into())
    );
    println!(
        "\nlog levels  error, warn, info, debug (default {:?})",
        logs::Level::Info
    );
}

// ---------------------------------------------------------------------------
// node (worker)
// ---------------------------------------------------------------------------

fn worker(o: &Options) -> Result<bool, String> {
    let dir = o.dir.clone().ok_or("node needs --dir")?;
    let options = WorkerOptions {
        dir,
        p2p_port: o.p2p_port,
        relay_port: o.relay_port,
        peers: o.peers.clone(),
        seeds: o.seeds.clone(),
        mine: o.mine,
        // A worker's lifetime has its own flag, so it is never confused with a
        // soak's `--secs`.
        run_secs: o.run_secs.unwrap_or(0),
        blocks: o.blocks.unwrap_or(0),
        hardening: !o.no_hardening,
    };
    let summary = process::run_worker(&options).map_err(|e| e.to_string())?;
    println!(
        "stopped at height {} tip {} mined {} iterations {} asked_to_stop {}",
        summary.height, summary.tip, summary.mined, summary.iterations, summary.asked_to_stop
    );
    Ok(true)
}
