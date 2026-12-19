//! devnet: launches a local three-node Veltris development network.
//!
//! Nodes (all headless, all on 127.0.0.1):
//!   miner  p2p 9333  rpc 8645  explorer 8650  auto-mines every 10s
//!   node1  p2p 9334  rpc 8646  explorer 8651  boots from the miner
//!   node2  p2p 9335  rpc 8647  explorer 8652  boots from the miner
//!
//! State lives under ./devnet (miner/, node1/, node2/); wallets are
//! auto-generated at devnet/wallet1.json .. wallet3.json when missing.
//! Ctrl+C stops every child node. The normal `node` binary is untouched -
//! devnet only spawns it.

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode};
use std::time::{Duration, Instant};

use veltris::network::{Network, PowAlgorithm};
use veltris::wallet::Wallet;
use veltris::{COIN_NAME, TICKER};

/// How long to wait for the miner's P2P port before booting the followers.
const MINER_START_TIMEOUT: Duration = Duration::from_secs(15);

/// One node the devnet launches.
struct NodeSpec {
    name: &'static str,
    data_dir: PathBuf,
    wallet_path: PathBuf,
    p2p_port: u16,
    rpc_port: u16,
    explorer_port: u16,
    mine_interval: Option<u64>,
    boot: Option<String>,
}

/// The three devnet nodes, rooted at `base` (normally ./devnet).
fn specs(base: &Path) -> Vec<NodeSpec> {
    vec![
        NodeSpec {
            name: "miner",
            data_dir: base.join("miner"),
            wallet_path: base.join("wallet1.json"),
            p2p_port: 9333,
            rpc_port: 8645,
            explorer_port: 8650,
            mine_interval: Some(10),
            boot: None,
        },
        NodeSpec {
            name: "node1",
            data_dir: base.join("node1"),
            wallet_path: base.join("wallet2.json"),
            p2p_port: 9334,
            rpc_port: 8646,
            explorer_port: 8651,
            mine_interval: None,
            boot: Some("127.0.0.1:9333".to_string()),
        },
        NodeSpec {
            name: "node2",
            data_dir: base.join("node2"),
            wallet_path: base.join("wallet3.json"),
            p2p_port: 9335,
            rpc_port: 8647,
            explorer_port: 8652,
            mine_interval: None,
            boot: Some("127.0.0.1:9333".to_string()),
        },
    ]
}

/// Command-line arguments to launch one node.
fn args_for(spec: &NodeSpec) -> Vec<String> {
    let mut args = vec![
        "--network".to_string(),
        "devnet".to_string(),
        "--data".to_string(),
        spec.data_dir.display().to_string(),
        "--wallet".to_string(),
        spec.wallet_path.display().to_string(),
        "--port".to_string(),
        spec.p2p_port.to_string(),
        "--rpc-port".to_string(),
        spec.rpc_port.to_string(),
        "--explorer-port".to_string(),
        spec.explorer_port.to_string(),
        "--headless".to_string(),
    ];
    if let Some(secs) = spec.mine_interval {
        args.push("--mine-interval".to_string());
        args.push(secs.to_string());
    }
    if let Some(boot) = &spec.boot {
        args.push("--boot".to_string());
        args.push(boot.clone());
    }
    args
}

/// Load the wallet at `path`, generating and saving a fresh one if missing.
fn ensure_wallet(path: &Path) -> Result<Wallet, String> {
    if path.exists() {
        Wallet::load_from_file(path)
            .map_err(|err| format!("failed to load {}: {err}", path.display()))
    } else {
        let wallet = Wallet::generate();
        wallet
            .save_to_file(path)
            .map_err(|err| format!("failed to write {}: {err}", path.display()))?;
        Ok(wallet)
    }
}

/// Wait until 127.0.0.1:`port` accepts a TCP connection, up to `timeout`.
fn wait_for_port(port: u16, timeout: Duration) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let deadline = Instant::now() + timeout;
    loop {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// The node binary next to this devnet binary.
fn node_binary() -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|err| err.to_string())?;
    let dir = me
        .parent()
        .ok_or_else(|| "devnet binary has no parent directory".to_string())?;
    let node = dir.join(format!("node{}", std::env::consts::EXE_SUFFIX));
    if !node.exists() {
        return Err(format!(
            "node binary not found at {} (build it with: cargo build)",
            node.display()
        ));
    }
    Ok(node)
}

fn stop_all(children: &mut Vec<(&'static str, Child)>) {
    for (name, child) in children.iter_mut() {
        if child.kill().is_ok() {
            let _ = child.wait();
            println!("stopped {name}");
        }
    }
    children.clear();
}

fn run() -> Result<(), String> {
    let base = PathBuf::from("devnet");
    std::fs::create_dir_all(&base)
        .map_err(|err| format!("failed to create {}: {err}", base.display()))?;
    let node = node_binary()?;
    let specs = specs(&base);

    println!("{COIN_NAME} ({TICKER}) devnet - 3 local nodes");
    if let PowAlgorithm::Veltrishash {
        scratchpad_bytes,
        iterations,
        ..
    } = Network::Devnet.pow_algorithm()
    {
        println!(
            "proof of work: VeltrisHash ({} KiB scratchpad, {} iters), \
             genesis difficulty {}, {}s target block time",
            scratchpad_bytes / 1024,
            iterations,
            Network::Devnet.genesis_difficulty(),
            Network::Devnet.target_block_time_secs(),
        );
    }
    println!();
    for spec in &specs {
        let wallet = ensure_wallet(&spec.wallet_path)?;
        println!("{}:", spec.name);
        println!("  address:  {}", wallet.address());
        println!("  wallet:   {}", spec.wallet_path.display());
        println!("  p2p:      127.0.0.1:{}", spec.p2p_port);
        println!("  rpc:      http://127.0.0.1:{}", spec.rpc_port);
        println!("  explorer: http://127.0.0.1:{}", spec.explorer_port);
        if let Some(secs) = spec.mine_interval {
            println!("  mining:   every {secs}s");
        }
        println!();
    }

    let mut children: Vec<(&'static str, Child)> = Vec::new();
    for spec in &specs {
        // Followers boot from the miner, so give it time to open its port.
        if spec.boot.is_some() && children.len() == 1 {
            let miner_port = specs[0].p2p_port;
            if !wait_for_port(miner_port, MINER_START_TIMEOUT) {
                println!(
                    "warning: miner p2p port {miner_port} not up yet; \
                     followers will retry via their peer-sync loop"
                );
            }
        }
        match Command::new(&node).args(args_for(spec)).spawn() {
            Ok(child) => {
                println!("started {} (pid {})", spec.name, child.id());
                children.push((spec.name, child));
            }
            Err(err) => {
                stop_all(&mut children);
                return Err(format!("failed to start {}: {err}", spec.name));
            }
        }
    }

    println!();
    println!("devnet running - press Ctrl+C to stop all nodes");
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    ctrlc::set_handler(move || {
        let _ = stop_tx.send(());
    })
    .map_err(|err| format!("failed to install Ctrl+C handler: {err}"))?;
    let _ = stop_rx.recv();

    println!("stopping devnet...");
    stop_all(&mut children);
    println!("devnet stopped");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_use_required_ports_and_folders() {
        let base = PathBuf::from("devnet");
        let specs = specs(&base);
        assert_eq!(specs.len(), 3);

        assert_eq!(specs[0].name, "miner");
        assert_eq!(specs[0].data_dir, base.join("miner"));
        assert_eq!(specs[0].wallet_path, base.join("wallet1.json"));
        assert_ports(&specs[0], 9333, 8645, 8650);
        assert_eq!(specs[0].mine_interval, Some(10));
        assert_eq!(specs[0].boot, None);

        assert_eq!(specs[1].name, "node1");
        assert_eq!(specs[1].data_dir, base.join("node1"));
        assert_eq!(specs[1].wallet_path, base.join("wallet2.json"));
        assert_ports(&specs[1], 9334, 8646, 8651);
        assert_eq!(specs[1].mine_interval, None);
        assert_eq!(specs[1].boot.as_deref(), Some("127.0.0.1:9333"));

        assert_eq!(specs[2].name, "node2");
        assert_eq!(specs[2].wallet_path, base.join("wallet3.json"));
        assert_ports(&specs[2], 9335, 8647, 8652);
        assert_eq!(specs[2].boot.as_deref(), Some("127.0.0.1:9333"));
    }

    fn assert_ports(spec: &NodeSpec, p2p: u16, rpc: u16, explorer: u16) {
        assert_eq!(spec.p2p_port, p2p);
        assert_eq!(spec.rpc_port, rpc);
        assert_eq!(spec.explorer_port, explorer);
    }

    #[test]
    fn args_include_required_flags() {
        let base = PathBuf::from("devnet");
        let specs = specs(&base);

        let miner = args_for(&specs[0]);
        assert!(miner.contains(&"--headless".to_string()));
        assert!(miner.windows(2).any(|w| w == ["--network", "devnet"]));
        assert!(miner.windows(2).any(|w| w == ["--mine-interval", "10"]));
        assert!(miner.windows(2).any(|w| w == ["--port", "9333"]));
        assert!(!miner.contains(&"--boot".to_string()));

        let node1 = args_for(&specs[1]);
        assert!(node1.contains(&"--headless".to_string()));
        assert!(node1.windows(2).any(|w| w == ["--boot", "127.0.0.1:9333"]));
        assert!(!node1.contains(&"--mine-interval".to_string()));
    }

    #[test]
    fn ensure_wallet_creates_then_reuses() {
        let path =
            std::env::temp_dir().join(format!("vltr_devnet_wallet_{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);

        let first = ensure_wallet(&path).unwrap();
        assert!(path.exists());
        let second = ensure_wallet(&path).unwrap();
        assert_eq!(first.address(), second.address(), "existing wallet reused");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn wait_for_port_detects_listeners() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(wait_for_port(port, Duration::from_secs(2)));
        drop(listener);
        // Nothing listening: times out false.
        assert!(!wait_for_port(port, Duration::from_millis(300)));
    }
}
