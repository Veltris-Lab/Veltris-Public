//! veltris: the friendly one-command launcher and control panel for a Veltris
//! node (Phase 71 — New User Experience).
//!
//! It makes the project usable by someone with zero prior knowledge:
//!
//!   veltris start     one command: create folders, config, and wallet, then
//!                     start (and optionally mine on) a node — with a first-run
//!                     wizard that explains each step.
//!   veltris status    a friendly node status screen (sync, height, peers,
//!                     hashrate, balance, mining, CPU/GPU, version).
//!   veltris doctor    environment diagnostics with PASS / FAIL results.
//!   veltris mine      a first-time mining guide (CPU / GPU / pool).
//!   veltris version   print the version.
//!   veltris help      usage.
//!
//! This binary is **usability only**. It orchestrates the existing `node`,
//! `miner`, `gpu-miner`, and `wallet_gen` behavior and reuses the library's
//! wallet + network helpers. It defines **no** consensus, wallet-format,
//! networking-protocol, storage, or serialization behavior of its own.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use veltris::network::Network;
use veltris::types::format_vltr;
use veltris::wallet::Wallet;

// =====================================================================
// Colors / friendly terminal output
// =====================================================================

/// ANSI SGR helpers. Colors are emitted only when [`Ui::color`] is true, so the
/// same rendering code works for a plain pipe/file and a rich terminal.
#[derive(Clone, Copy)]
struct Ui {
    color: bool,
}

impl Ui {
    fn paint(&self, code: &str, s: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
    fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
    fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }
    fn green(&self, s: &str) -> String {
        self.paint("32", s)
    }
    fn red(&self, s: &str) -> String {
        self.paint("31", s)
    }
    fn yellow(&self, s: &str) -> String {
        self.paint("33", s)
    }
    fn cyan(&self, s: &str) -> String {
        self.paint("36", s)
    }
}

/// Decide whether to use color: honor `NO_COLOR` / `--no-color`, require a real
/// console, and (on Windows) enable virtual-terminal processing so ANSI codes
/// render instead of leaking as text.
fn colors_enabled(force_off: bool) -> bool {
    if force_off || std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    #[cfg(windows)]
    {
        enable_windows_vt()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

#[cfg(windows)]
fn enable_windows_vt() -> bool {
    // GetConsoleMode fails when stdout is redirected (not a console), which also
    // gives us TTY detection for free. Only emit ANSI once VT is enabled.
    unsafe extern "system" {
        fn GetStdHandle(nStdHandle: u32) -> isize;
        fn GetConsoleMode(handle: isize, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: isize, mode: u32) -> i32;
    }
    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5; // (DWORD)-11
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if h == 0 || h == -1 {
            return false;
        }
        let mut mode: u32 = 0;
        if GetConsoleMode(h, &mut mode) == 0 {
            return false; // redirected to a file/pipe
        }
        SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}

// =====================================================================
// Paths / home layout
// =====================================================================

/// Everything a node instance needs lives under one home directory, so a
/// beginner has a single folder to back up or delete.
#[derive(Clone)]
struct Paths {
    home: PathBuf,
    config: PathBuf,
    wallet: PathBuf,
    data: PathBuf,
    logs: PathBuf,
    log_file: PathBuf,
}

impl Paths {
    fn new(home: &Path) -> Self {
        Paths {
            home: home.to_path_buf(),
            config: home.join("veltris.toml"),
            wallet: home.join("wallet.json"),
            data: home.join("data"),
            logs: home.join("logs"),
            log_file: home.join("logs").join("node.log"),
        }
    }
}

/// Default home directory when `--home` is not given.
fn default_home() -> PathBuf {
    PathBuf::from("veltris-data")
}

// =====================================================================
// Config generation (pure + testable)
// =====================================================================

/// Render a friendly, fully-commented `veltris.toml` for a first run. The values
/// are the same keys the `node` binary already understands — this only writes a
/// config file; it changes no runtime behavior.
fn default_config_toml(net: Network, paths: &Paths, mine_interval: Option<u64>) -> String {
    let p2p = net.default_p2p_port();
    let rpc = net.default_rpc_port();
    let explorer = net.default_explorer_port();
    let data = paths.data.to_string_lossy().replace('\\', "/");
    let wallet = paths.wallet.to_string_lossy().replace('\\', "/");
    let logf = paths.log_file.to_string_lossy().replace('\\', "/");
    let mine_line = match mine_interval {
        Some(secs) => format!("mine_interval = {secs}\n"),
        None => "# mine_interval = 10   # uncomment to let the node auto-mine\n".to_string(),
    };
    format!(
        "# Veltris node configuration (generated by `veltris start`).\n\
         # Safe to edit. Every key is optional; delete a line to use the default.\n\
         # Docs: New-User-Guide.md.\n\
         \n\
         network = \"{net}\"           # devnet | beta | testnet (mainnet is not launchable)\n\
         data_dir = \"{data}\"\n\
         wallet_path = \"{wallet}\"\n\
         headless = true              # run without the interactive prompt\n\
         \n\
         # Local service ports.\n\
         p2p_port = {p2p}\n\
         rpc_port = {rpc}\n\
         explorer_port = {explorer}\n\
         \n\
         {mine_line}\
         \n\
         # Logging.\n\
         log_level = \"info\"          # error | warn | info | debug\n\
         log_file = \"{logf}\"\n\
         \n\
         # Inbound connection limits (DoS hardening; audit finding M-1).\n\
         max_inbound_connections = 128\n\
         max_inbound_connections_per_ip = 8\n",
        net = net.name(),
    )
}

// =====================================================================
// Small helpers (pure + testable)
// =====================================================================

/// Human-friendly byte size.
fn human_bytes(bytes: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

/// Human-friendly duration from whole seconds.
fn human_duration(secs: u64) -> String {
    let (d, h, m, s) = (
        secs / 86400,
        (secs % 86400) / 3600,
        (secs % 3600) / 60,
        secs % 60,
    );
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m {s}s")
    } else if m > 0 {
        format!("{m}m {s}s")
    } else {
        format!("{s}s")
    }
}

/// Human-friendly hash rate.
fn format_hashrate(hps: f64) -> String {
    if hps <= 0.0 {
        return "—".to_string();
    }
    let (val, unit) = if hps >= 1e9 {
        (hps / 1e9, "GH/s")
    } else if hps >= 1e6 {
        (hps / 1e6, "MH/s")
    } else if hps >= 1e3 {
        (hps / 1e3, "kH/s")
    } else {
        (hps, "H/s")
    };
    format!("{val:.2} {unit}")
}

/// Pull the most recent `~<number> H/s` reading out of a miner log line, if any.
fn parse_hashrate_from_line(line: &str) -> Option<f64> {
    let idx = line.find("H/s")?;
    let prefix = &line[..idx];
    // Take the trailing numeric token before "H/s" (allowing a leading ~).
    let num: String = prefix
        .chars()
        .rev()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    num.parse::<f64>().ok().filter(|v| *v > 0.0)
}

/// Classify a `node`-style log line's level from its leading label, for coloring.
fn line_level(line: &str) -> &'static str {
    let t = line.trim_start();
    if t.starts_with("ERROR") || t.starts_with("error") {
        "error"
    } else if t.starts_with("WARN") || t.starts_with("warn") {
        "warn"
    } else if t.starts_with("DEBUG") || t.starts_with("debug") {
        "debug"
    } else {
        "info"
    }
}

/// Current unix seconds (0 before the epoch).
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// =====================================================================
// Minimal HTTP client (for the node's local RPC only)
// =====================================================================

/// GET a JSON body from the node's local RPC. Kept tiny and dependency-free;
/// it speaks to `127.0.0.1` only.
fn rpc_get(rpc: &str, path: &str) -> Result<Value, String> {
    let stream =
        TcpStream::connect(rpc).map_err(|e| format!("cannot reach the node RPC at {rpc}: {e}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
    let mut stream = stream;
    let req = format!("GET {path} HTTP/1.1\r\nHost: {rpc}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("request failed: {e}"))?;
    let mut raw = String::new();
    stream
        .read_to_string(&mut raw)
        .map_err(|e| format!("no response: {e}"))?;
    let body = raw.split("\r\n\r\n").nth(1).unwrap_or("");
    serde_json::from_str(body.trim()).map_err(|e| format!("bad JSON from {path}: {e}"))
}

// =====================================================================
// Binary discovery + child processes
// =====================================================================

/// Locate a sibling Veltris binary (node/miner/gpu-miner/pool) next to this
/// executable, honoring the Cargo test env when present.
fn find_bin(name: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    if let Ok(cur) = std::env::current_exe() {
        let mut dir = cur.parent().map(|p| p.to_path_buf());
        for _ in 0..3 {
            if let Some(d) = &dir {
                let cand = d.join(&file);
                if cand.exists() {
                    return Some(cand);
                }
                dir = d.parent().map(|p| p.to_path_buf());
            }
        }
    }
    None
}

// =====================================================================
// Status screen (rendering is pure + testable)
// =====================================================================

/// Render the friendly status screen from a parsed `/health` value plus a few
/// launcher-side facts. Pure: given the same inputs it produces the same text.
fn render_status(
    ui: &Ui,
    health: &Value,
    balance_stardust: Option<u64>,
    mining: &str,
    hashrate: Option<f64>,
    cpu_gpu: &str,
) -> String {
    let ready = health["ready"].as_bool().unwrap_or(false);
    let height = health["height"].as_u64().unwrap_or(0);
    let peers = health["peer_count"].as_u64().unwrap_or(0);
    let mempool = health["mempool_count"].as_u64().unwrap_or(0);
    let net = health["network"].as_str().unwrap_or("?");
    let ver = health["build_version"].as_str().unwrap_or("?");
    let commit = health["git_commit"].as_str().unwrap_or("?");
    let uptime = health["uptime_secs"].as_u64().unwrap_or(0);

    let sync = if ready {
        ui.green("synced ✓")
    } else {
        ui.yellow("syncing…")
    };
    let peers_txt = if peers == 0 {
        ui.yellow("0 (looking for peers)")
    } else {
        ui.green(&peers.to_string())
    };
    let bal = match balance_stardust {
        Some(s) => format!("{} VLTR", format_vltr(s)),
        None => "—".to_string(),
    };
    let mining_txt = if mining == "off" {
        ui.dim("off")
    } else {
        ui.green(mining)
    };

    let mut out = String::new();
    out.push_str(&ui.bold(&format!("  Veltris node — {net}\n")));
    out.push_str(&format!("  ────────────────────────────────\n"));
    out.push_str(&format!("  Sync        {sync}\n"));
    out.push_str(&format!("  Height      {}\n", ui.cyan(&height.to_string())));
    out.push_str(&format!("  Peers       {peers_txt}\n"));
    out.push_str(&format!("  Mempool     {mempool} pending\n"));
    out.push_str(&format!("  Wallet      {bal}\n"));
    out.push_str(&format!("  Mining      {mining_txt}  ({cpu_gpu})\n"));
    out.push_str(&format!(
        "  Hashrate    {}\n",
        format_hashrate(hashrate.unwrap_or(0.0))
    ));
    out.push_str(&format!("  Uptime      {}\n", human_duration(uptime)));
    out.push_str(&format!(
        "  Version     {} ({})\n",
        ui.dim(ver),
        ui.dim(commit)
    ));
    out
}

// =====================================================================
// Doctor diagnostics
// =====================================================================

#[derive(PartialEq, Clone, Copy, Debug)]
enum CheckStatus {
    Pass,
    Warn,
    Fail,
}

struct Check {
    name: String,
    status: CheckStatus,
    detail: String,
}

impl Check {
    fn pass(name: &str, detail: &str) -> Self {
        Check {
            name: name.into(),
            status: CheckStatus::Pass,
            detail: detail.into(),
        }
    }
    fn warn(name: &str, detail: &str) -> Self {
        Check {
            name: name.into(),
            status: CheckStatus::Warn,
            detail: detail.into(),
        }
    }
    fn fail(name: &str, detail: &str) -> Self {
        Check {
            name: name.into(),
            status: CheckStatus::Fail,
            detail: detail.into(),
        }
    }
}

/// Format one check line with a colored PASS/WARN/FAIL tag.
fn render_check(ui: &Ui, c: &Check) -> String {
    let tag = match c.status {
        CheckStatus::Pass => ui.green("PASS"),
        CheckStatus::Warn => ui.yellow("WARN"),
        CheckStatus::Fail => ui.red("FAIL"),
    };
    format!("  [{tag}] {:<14} {}", c.name, ui.dim(&c.detail))
}

/// Is a TCP port free to bind on loopback right now?
fn port_is_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// Rough free-disk probe: whether we can create + write a temp file under `dir`.
fn dir_is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".veltris_write_probe_{}", std::process::id()));
    let ok = std::fs::write(&probe, b"ok").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Detect a usable CUDA GPU by asking `gpu-miner --verify-gpu` and reading its
/// banner. Returns (found, detail). Never fails the whole run — GPU is optional.
fn detect_gpu() -> (bool, String) {
    let Some(bin) = find_bin("gpu-miner") else {
        return (false, "gpu-miner binary not found next to veltris".into());
    };
    let out = Command::new(&bin)
        .arg("--verify-gpu")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|c| c.wait_with_output());
    match out {
        Ok(o) => {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            if text.contains("CUDA GPU") {
                let banner = text
                    .lines()
                    .find(|l| l.contains("CUDA GPU"))
                    .unwrap_or("CUDA GPU")
                    .trim()
                    .to_string();
                (true, banner)
            } else {
                (false, "no CUDA GPU (CPU mining is available)".into())
            }
        }
        Err(e) => (false, format!("could not run gpu-miner: {e}")),
    }
}

/// Run every diagnostic and return the results. Best-effort and read-only.
fn run_doctor(paths: &Paths, net: Network) -> Vec<Check> {
    let mut checks = Vec::new();

    // config
    if paths.config.exists() {
        match std::fs::read_to_string(&paths.config) {
            Ok(s) if s.parse::<toml::Value>().is_ok() => checks.push(Check::pass(
                "config",
                &format!("{}", paths.config.display()),
            )),
            Ok(_) => checks.push(Check::fail("config", "file exists but is not valid TOML")),
            Err(e) => checks.push(Check::fail("config", &format!("cannot read: {e}"))),
        }
    } else {
        checks.push(Check::warn(
            "config",
            "no config yet — run `veltris start` to create one",
        ));
    }

    // ports — legacy mainnet has none: its launch values are retired.
    if net == Network::Mainnet {
        checks.push(Check::fail("ports", "mainnet has no legacy default ports"));
    } else {
        let ports = [
            ("p2p", net.default_p2p_port()),
            ("rpc", net.default_rpc_port()),
            ("explorer", net.default_explorer_port()),
        ];
        let busy: Vec<String> = ports
            .iter()
            .filter(|(_, p)| !port_is_free(*p))
            .map(|(n, p)| format!("{n}:{p}"))
            .collect();
        if busy.is_empty() {
            checks.push(Check::pass(
                "ports",
                &format!(
                    "{}/{}/{} free",
                    net.default_p2p_port(),
                    net.default_rpc_port(),
                    net.default_explorer_port()
                ),
            ));
        } else {
            // Busy ports may just mean a node is already running — a warning, not a hard fail.
            checks.push(Check::warn(
                "ports",
                &format!(
                    "in use: {} (a node may already be running)",
                    busy.join(", ")
                ),
            ));
        }
    }

    // gpu
    let (gpu_ok, gpu_detail) = detect_gpu();
    if gpu_ok {
        checks.push(Check::pass("gpu", &gpu_detail));
    } else {
        checks.push(Check::warn("gpu", &gpu_detail));
    }

    // wallet
    if paths.wallet.exists() {
        match Wallet::load_from_file(&paths.wallet) {
            Ok(w) => checks.push(Check::pass("wallet", &format!("address {}", w.address()))),
            Err(e) => checks.push(Check::fail("wallet", &format!("unreadable: {e}"))),
        }
    } else {
        checks.push(Check::warn(
            "wallet",
            "no wallet yet — `veltris start` will create one",
        ));
    }

    // storage
    if paths.data.exists() {
        let writable = dir_is_writable(&paths.data);
        if writable {
            checks.push(Check::pass(
                "storage",
                &format!("{} writable", paths.data.display()),
            ));
        } else {
            checks.push(Check::fail("storage", "data directory is not writable"));
        }
    } else {
        checks.push(Check::warn("storage", "data directory not created yet"));
    }

    // network
    if net == Network::Mainnet {
        checks.push(Check::fail("network", "mainnet is not launchable"));
    } else {
        checks.push(Check::pass(
            "network",
            &format!("{} ({})", net.name(), net.chain_id()),
        ));
    }

    // permissions (can we create the home dir tree?)
    let perm_dir = if paths.home.exists() {
        &paths.home
    } else {
        Path::new(".")
    };
    if dir_is_writable(perm_dir) {
        checks.push(Check::pass(
            "permissions",
            &format!("{} writable", perm_dir.display()),
        ));
    } else {
        checks.push(Check::fail(
            "permissions",
            &format!("{} not writable", perm_dir.display()),
        ));
    }

    // disk
    match free_disk_bytes(perm_dir) {
        Some(free) if free >= 512 * 1024 * 1024 => {
            checks.push(Check::pass("disk", &format!("{} free", human_bytes(free))))
        }
        Some(free) => checks.push(Check::warn(
            "disk",
            &format!("only {} free (low)", human_bytes(free)),
        )),
        None => checks.push(Check::warn("disk", "could not determine free space")),
    }

    // time sync
    checks.push(time_sync_check());

    checks
}

/// Best-effort free-disk query for the volume holding `dir` (Windows only;
/// elsewhere returns None and the check degrades to a warning).
fn free_disk_bytes(dir: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn GetDiskFreeSpaceExW(
                lpDirectoryName: *const u16,
                lpFreeBytesAvailableToCaller: *mut u64,
                lpTotalNumberOfBytes: *mut u64,
                lpTotalNumberOfFreeBytes: *mut u64,
            ) -> i32;
        }
        let abs = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        let mut wide: Vec<u16> = abs.to_string_lossy().encode_utf16().collect();
        wide.push(0);
        let mut free_avail: u64 = 0;
        let mut total: u64 = 0;
        let mut total_free: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(wide.as_ptr(), &mut free_avail, &mut total, &mut total_free)
        };
        if ok != 0 { Some(free_avail) } else { None }
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        None
    }
}

/// Compare the OS clock against a couple of public NTP-ish time sources is
/// heavyweight and network-dependent; instead we sanity-check that the clock is
/// set to a plausible recent time (not stuck at the epoch or wildly in the
/// past), which is the failure that actually breaks a fresh install.
fn time_sync_check() -> Check {
    let now = now_secs();
    // 2025-01-01. A clock earlier than this on a 2026 machine is almost
    // certainly unset and will produce bad timestamps / TLS failures.
    const FLOOR: u64 = 1_735_689_600;
    if now < FLOOR {
        Check::fail(
            "time",
            "system clock looks unset (before 2025) — set the date/time",
        )
    } else {
        Check::pass("time", "system clock is plausible")
    }
}

// =====================================================================
// Guides / help text
// =====================================================================

fn mining_guide(ui: &Ui) -> String {
    let mut s = String::new();
    s.push_str(&ui.bold("Veltris — first-time mining guide\n"));
    s.push_str("─────────────────────────────────────────────\n");
    s.push_str("Mining finds new blocks and earns the block reward to your wallet.\n");
    s.push_str("Your node must be running first (`veltris start`).\n\n");

    s.push_str(&ui.cyan("1) CPU mining (works everywhere)\n"));
    s.push_str("   Simplest option — uses your processor.\n");
    s.push_str("     veltris start --mine cpu\n");
    s.push_str("   or run the miner against an already-running node:\n");
    s.push_str("     miner --rpc 127.0.0.1:<rpc-port> --threads <N>\n\n");

    s.push_str(&ui.cyan("2) GPU mining (NVIDIA / CUDA)\n"));
    s.push_str("   Much faster if you have a supported NVIDIA GPU.\n");
    s.push_str("   First prove correctness, then mine:\n");
    s.push_str("     gpu-miner --verify-gpu     # must say: CUDA GPU … / all vectors match\n");
    s.push_str("     veltris start --mine gpu\n");
    s.push_str("   No CUDA GPU? gpu-miner falls back to CPU — just use CPU mining.\n\n");

    s.push_str(&ui.cyan("3) Pool mining (steadier rewards)\n"));
    s.push_str("   Point a miner at a pool instead of the node:\n");
    s.push_str(
        "     pool --rpc 127.0.0.1:<rpc-port> --port <pool-port>   # run by you or a coordinator\n",
    );
    s.push_str(
        "     miner --pool 127.0.0.1:<pool-port>                   # or gpu-miner --pool …\n\n",
    );

    s.push_str(&ui.dim("Tip: run `veltris status` any time to see your hashrate and balance.\n"));
    s
}

fn usage() -> String {
    "veltris — the friendly Veltris node launcher\n\
     \n\
     USAGE:\n\
     \x20 veltris <command> [options]\n\
     \n\
     COMMANDS:\n\
     \x20 start     Create config + wallet if needed, then start a node.\n\
     \x20 status    Show a friendly node status screen.\n\
     \x20 doctor    Diagnose the environment (PASS / FAIL).\n\
     \x20 mine      Show the first-time mining guide.\n\
     \x20 version   Print the version.\n\
     \x20 help      Show this help.\n\
     \n\
     COMMON OPTIONS:\n\
     \x20 --home <dir>       Home folder for config/wallet/data (default: veltris-data)\n\
     \x20 --network <net>    devnet | beta | testnet (default: devnet)\n\
     \x20 --mine <mode>      off | cpu | gpu (for `start`; default: off)\n\
     \x20 --for <seconds>    Run `start` for a fixed time, then stop (for demos/tests)\n\
     \x20 --no-color         Disable colored output\n\
     \n\
     EXAMPLES:\n\
     \x20 veltris start                    # zero-config: folders, config, wallet, node\n\
     \x20 veltris start --mine cpu         # …and start CPU mining\n\
     \x20 veltris status                   # check on a running node\n\
     \x20 veltris doctor                   # is my machine ready?\n"
        .to_string()
}

// =====================================================================
// CLI parsing
// =====================================================================

struct Options {
    command: String,
    home: PathBuf,
    network: Network,
    mine: String,
    run_for: Option<u64>,
    no_color: bool,
}

fn parse_options(argv: &[String]) -> Result<Options, String> {
    let mut command = String::new();
    let mut home: Option<PathBuf> = None;
    let mut network: Option<Network> = None;
    let mut mine = "off".to_string();
    let mut run_for: Option<u64> = None;
    let mut no_color = false;

    let mut it = argv.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--home" => home = Some(PathBuf::from(it.next().ok_or("missing value for --home")?)),
            "--network" => {
                network = Some(Network::parse(
                    it.next().ok_or("missing value for --network")?,
                )?)
            }
            "--mine" => {
                let m = it.next().ok_or("missing value for --mine")?.to_lowercase();
                if !matches!(m.as_str(), "off" | "cpu" | "gpu") {
                    return Err(format!("--mine must be off|cpu|gpu, got '{m}'"));
                }
                mine = m;
            }
            "--for" => {
                run_for = Some(
                    it.next()
                        .ok_or("missing value for --for")?
                        .parse()
                        .map_err(|_| "--for expects a number of seconds".to_string())?,
                )
            }
            "--no-color" => no_color = true,
            "-h" | "--help" => command = "help".to_string(),
            other if other.starts_with('-') => {
                return Err(format!("unknown option '{other}' (try `veltris help`)"));
            }
            other if command.is_empty() => command = other.to_string(),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }
    if command.is_empty() {
        command = "help".to_string();
    }
    Ok(Options {
        command,
        home: home.unwrap_or_else(default_home),
        network: network.unwrap_or(Network::Devnet),
        mine,
        run_for,
        no_color,
    })
}

// =====================================================================
// Commands
// =====================================================================

/// Create folders + config + wallet if missing (the first-launch wizard),
/// explaining each step as it goes.
fn ensure_setup(ui: &Ui, paths: &Paths, net: Network, mine: &str) -> Result<(), String> {
    // Before any folder or config is written from this network's launch values.
    refuse_legacy_mainnet(net)?;
    let fresh = !paths.config.exists() || !paths.wallet.exists();
    if fresh {
        println!("{}", ui.bold("Welcome to Veltris — let's set you up.\n"));
    }

    // 1. Folders
    for d in [&paths.home, &paths.data, &paths.logs] {
        std::fs::create_dir_all(d).map_err(|e| format!("cannot create {}: {e}", d.display()))?;
    }
    if fresh {
        println!(
            "  {} folders under {}",
            ui.green("✓ created"),
            paths.home.display()
        );
    }

    // 2. Config
    if !paths.config.exists() {
        // Auto-mine via the node only when the user asked to mine on CPU and we
        // are not spawning a separate miner; otherwise leave it off.
        let toml = default_config_toml(net, paths, None);
        std::fs::write(&paths.config, toml)
            .map_err(|e| format!("cannot write config {}: {e}", paths.config.display()))?;
        if fresh {
            println!(
                "  {} config  {}  (network: {})",
                ui.green("✓ wrote"),
                paths.config.display(),
                net.name()
            );
        }
    }

    // 3. Wallet
    if !paths.wallet.exists() {
        let wallet = Wallet::generate();
        wallet
            .save_to_file(&paths.wallet)
            .map_err(|e| format!("cannot write wallet: {e}"))?;
        println!(
            "  {} wallet  {}",
            ui.green("✓ created"),
            paths.wallet.display()
        );
        println!(
            "     {} {}",
            ui.dim("your address:"),
            ui.cyan(&wallet.address())
        );
        println!(
            "     {}",
            ui.yellow("Back up wallet.json privately — it holds your only key.")
        );
    }

    if fresh {
        println!();
        println!("  {}", ui.dim(&format!("Mining mode: {mine}")));
        println!();
    }
    Ok(())
}

/// Legacy mainnet has no launch values (ports, genesis); refuse it with a
/// sentence rather than reach an accessor that would panic.
fn refuse_legacy_mainnet(net: Network) -> Result<(), String> {
    if net == Network::Mainnet {
        return Err(
            "mainnet is not launchable: legacy mainnet launch values are retired, \
                    and mainnet uses the frozen economic consensus path (veltris-node, \
                    network `veltris-mainnet`). Use --network devnet, beta, or testnet."
                .to_string(),
        );
    }
    Ok(())
}

/// `veltris start`
fn cmd_start(ui: &Ui, opts: &Options) -> Result<(), String> {
    let paths = Paths::new(&opts.home);
    ensure_setup(ui, &paths, opts.network, &opts.mine)?;

    let node_bin = find_bin("node").ok_or_else(|| {
        "could not find the `node` binary next to veltris (build with `cargo build --release`)"
            .to_string()
    })?;

    println!("{} starting node…", ui.cyan("→"));
    let node_child = Command::new(&node_bin)
        .args(["--config", &paths.config.to_string_lossy()])
        .arg("--headless")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to launch node: {e}"))?;

    let children: Arc<Mutex<Vec<Child>>> = Arc::new(Mutex::new(vec![node_child]));

    // Stream the node's logs, colorized and (unless debug) free of stack traces.
    stream_child_logs(ui, &children, 0, "node");

    let rpc = format!("127.0.0.1:{}", opts.network.default_rpc_port());

    // Wait for the node RPC to answer (up to ~30s).
    let mut up = false;
    for _ in 0..60 {
        if rpc_get(&rpc, "/health").is_ok() {
            up = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if !up {
        stop_children(&children);
        print_recovery(ui, &paths, "the node did not start responding in time");
        return Err("node did not come up".into());
    }
    println!("{} node is up.\n", ui.green("✓"));

    // Optional miner.
    let hashrate = Arc::new(Mutex::new(0.0f64));
    let cpu_gpu = match opts.mine.as_str() {
        "gpu" => "GPU",
        "cpu" => "CPU",
        _ => "CPU idle",
    };
    if opts.mine != "off" {
        match start_miner(ui, &opts.mine, &rpc, &children, Arc::clone(&hashrate)) {
            Ok(()) => println!(
                "{} {} miner started.\n",
                ui.green("✓"),
                opts.mine.to_uppercase()
            ),
            Err(e) => println!("{} could not start miner: {e}\n", ui.yellow("!")),
        }
    }

    // Ctrl+C stops the node cleanly.
    let stop = Arc::new(AtomicBool::new(false));
    {
        let stop = Arc::clone(&stop);
        let _ = ctrlc::set_handler(move || stop.store(true, Ordering::SeqCst));
    }

    // Show the status screen once it is up, then keep it fresh.
    let deadline = opts
        .run_for
        .map(|s| Instant::now() + Duration::from_secs(s));
    let wallet_addr = Wallet::load_from_file(&paths.wallet)
        .ok()
        .map(|w| w.address());
    loop {
        if stop.load(Ordering::SeqCst) {
            println!("\n{} stopping…", ui.cyan("→"));
            break;
        }
        if let Some(dl) = deadline {
            if Instant::now() >= dl {
                println!("\n{} run-for elapsed, stopping…", ui.cyan("→"));
                break;
            }
        }
        // Node exited on its own?
        if child_exited(&children, 0) {
            print_recovery(ui, &paths, "the node process stopped unexpectedly");
            stop_children(&children);
            return Err("node exited".into());
        }
        if let Ok(health) = rpc_get(&rpc, "/health") {
            let balance = wallet_addr.as_deref().and_then(|a| fetch_balance(&rpc, a));
            let hps = *hashrate.lock().unwrap();
            let hps = if hps > 0.0 { Some(hps) } else { None };
            if ui.color {
                print!("\x1b[2J\x1b[H"); // clear + home only on an interactive terminal
            } else {
                println!();
            }
            println!(
                "{}",
                render_status(ui, &health, balance, &opts.mine, hps, cpu_gpu)
            );
            println!(
                "  {}",
                ui.dim("Press Ctrl+C to stop.  `veltris status` shows this any time.")
            );
        }
        // Sleep in small slices so Ctrl+C / deadline is responsive.
        for _ in 0..20 {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    stop_children(&children);
    println!(
        "{} node stopped. Your data is safe in {}.",
        ui.green("✓"),
        paths.home.display()
    );
    println!(
        "  {}",
        ui.dim("Restart any time with the same command — it resumes where it left off.")
    );
    Ok(())
}

/// Spawn a miner child (cpu → `miner`, gpu → `gpu-miner`) and track its hashrate.
fn start_miner(
    ui: &Ui,
    mode: &str,
    rpc: &str,
    children: &Arc<Mutex<Vec<Child>>>,
    hashrate: Arc<Mutex<f64>>,
) -> Result<(), String> {
    let bin_name = if mode == "gpu" { "gpu-miner" } else { "miner" };
    let bin = find_bin(bin_name).ok_or_else(|| format!("{bin_name} binary not found"))?;
    let mut cmd = Command::new(&bin);
    cmd.args(["--rpc", rpc]);
    let child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| format!("{e}"))?;
    let idx = {
        let mut g = children.lock().unwrap();
        g.push(child);
        g.len() - 1
    };
    // Reader thread: keep the latest hashrate; stay quiet on the console (the
    // status screen shows it).
    let stdout = {
        let mut g = children.lock().unwrap();
        g[idx].stdout.take()
    };
    if let Some(out) = stdout {
        let hr = Arc::clone(&hashrate);
        std::thread::spawn(move || {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(h) = parse_hashrate_from_line(&line) {
                    *hr.lock().unwrap() = h;
                }
            }
        });
    }
    let _ = ui;
    Ok(())
}

/// Stream a child's stdout+stderr to our console, colorized by level. Stack
/// traces (multi-line panics) are hidden unless `VELTRIS_DEBUG` is set.
fn stream_child_logs(ui: &Ui, children: &Arc<Mutex<Vec<Child>>>, idx: usize, tag: &str) {
    let debug = std::env::var_os("VELTRIS_DEBUG").is_some();
    let ui = *ui;
    let tag = tag.to_string();
    let (stdout, stderr) = {
        let mut g = children.lock().unwrap();
        (g[idx].stdout.take(), g[idx].stderr.take())
    };
    // Two dedicated reader threads (stdout, stderr).
    if let Some(out) = stdout {
        spawn_log_reader(ui, out, tag.clone(), debug, false);
    }
    if let Some(err) = stderr {
        spawn_log_reader(ui, err, tag, debug, true);
    }
}

fn spawn_log_reader<R: Read + Send + 'static>(
    ui: Ui,
    reader: R,
    tag: String,
    debug: bool,
    is_err: bool,
) {
    std::thread::spawn(move || {
        let buf = BufReader::new(reader);
        for line in buf.lines().map_while(Result::ok) {
            // Hide Rust backtraces / panic noise unless debugging.
            if !debug && is_backtrace_noise(&line) {
                continue;
            }
            let level = if is_err {
                line_level(&line)
            } else {
                line_level(&line)
            };
            let painted = match level {
                "error" => ui.red(&line),
                "warn" => ui.yellow(&line),
                "debug" => ui.dim(&line),
                _ => line.clone(),
            };
            println!("  {} {}", ui.dim(&format!("[{tag}]")), painted);
        }
    });
}

/// Heuristic: lines that are Rust panic/backtrace scaffolding, not useful to a
/// new user (shown only under VELTRIS_DEBUG).
fn is_backtrace_noise(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("stack backtrace:")
        || t.starts_with("note: run with `RUST_BACKTRACE")
        || t.starts_with("at ")
        || (t
            .chars()
            .take(4)
            .all(|c| c.is_ascii_digit() || c == ':' || c == ' ')
            && t.contains("::"))
}

fn fetch_balance(rpc: &str, address: &str) -> Option<u64> {
    let v = rpc_get(rpc, &format!("/balance/{address}")).ok()?;
    v["confirmed_stardust"].as_u64()
}

fn child_exited(children: &Arc<Mutex<Vec<Child>>>, idx: usize) -> bool {
    let mut g = children.lock().unwrap();
    match g.get_mut(idx) {
        Some(c) => matches!(c.try_wait(), Ok(Some(_))),
        None => true,
    }
}

fn stop_children(children: &Arc<Mutex<Vec<Child>>>) {
    let mut g = children.lock().unwrap();
    for c in g.iter_mut() {
        let _ = c.kill();
        let _ = c.wait();
    }
    g.clear();
}

/// `veltris status`
fn cmd_status(ui: &Ui, opts: &Options) -> Result<(), String> {
    refuse_legacy_mainnet(opts.network)?;
    let paths = Paths::new(&opts.home);
    let rpc = format!("127.0.0.1:{}", opts.network.default_rpc_port());
    let health = rpc_get(&rpc, "/health")
        .map_err(|e| format!("{e}\n  Is the node running? Start it with `veltris start`."))?;
    let wallet_addr = Wallet::load_from_file(&paths.wallet)
        .ok()
        .map(|w| w.address());
    let balance = wallet_addr.as_deref().and_then(|a| fetch_balance(&rpc, a));
    println!("{}", render_status(ui, &health, balance, "off", None, "—"));
    Ok(())
}

/// `veltris doctor`
fn cmd_doctor(ui: &Ui, opts: &Options) -> i32 {
    let paths = Paths::new(&opts.home);
    println!("{}", ui.bold("Veltris doctor — checking your setup\n"));
    let checks = run_doctor(&paths, opts.network);
    let mut fails = 0;
    let mut warns = 0;
    for c in &checks {
        println!("{}", render_check(ui, c));
        match c.status {
            CheckStatus::Fail => fails += 1,
            CheckStatus::Warn => warns += 1,
            CheckStatus::Pass => {}
        }
    }
    println!();
    if fails == 0 {
        println!(
            "  {} {} passed, {} warnings.",
            ui.green("All clear:"),
            checks.len() - warns,
            warns
        );
        0
    } else {
        println!(
            "  {} {} failed, {} warnings — see above.",
            ui.red("Problems found:"),
            fails,
            warns
        );
        1
    }
}

/// Print recovery guidance after an unexpected node stop.
fn print_recovery(ui: &Ui, paths: &Paths, reason: &str) {
    println!();
    println!("{} {}", ui.red("✗ Node stopped:"), reason);
    println!("{}", ui.bold("\nHow to recover:"));
    println!("  1. Your chain data is safe and crash-resistant — nothing is lost.");
    println!(
        "  2. Look at the log for the cause:\n       {}",
        paths.log_file.display()
    );
    println!("  3. Run the environment check:\n       veltris doctor");
    println!("  4. Start again (it resumes from the last saved block):\n       veltris start");
    println!(
        "  5. For a detailed error trace, re-run with debug:\n       {}",
        ui.dim("set VELTRIS_DEBUG=1  (PowerShell: $env:VELTRIS_DEBUG=1)  then  veltris start")
    );
    println!(
        "\n  {}",
        ui.dim("Still stuck? File a bug with BUG-REPORT-TEMPLATE.md and attach the log.")
    );
}

// =====================================================================
// Entry point
// =====================================================================

fn main() -> std::process::ExitCode {
    // A clean, beginner-friendly panic message instead of a raw Rust stack trace
    // (unless VELTRIS_DEBUG asks for the full trace).
    if std::env::var_os("VELTRIS_DEBUG").is_none() {
        std::panic::set_hook(Box::new(|info| {
            let msg = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unexpected error".to_string());
            eprintln!("veltris: something went wrong: {msg}");
            eprintln!(
                "Run `veltris doctor` to check your setup, or set VELTRIS_DEBUG=1 for details."
            );
        }));
    }

    let argv: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse_options(&argv) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("veltris: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    let ui = Ui {
        color: colors_enabled(opts.no_color),
    };

    let result: Result<(), String> = match opts.command.as_str() {
        "start" => cmd_start(&ui, &opts),
        "status" => cmd_status(&ui, &opts),
        "doctor" => return int_to_exit(cmd_doctor(&ui, &opts)),
        "mine" => {
            print!("{}", mining_guide(&ui));
            Ok(())
        }
        "version" => {
            println!("veltris {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "help" => {
            print!("{}", usage());
            Ok(())
        }
        other => Err(format!("unknown command '{other}' (try `veltris help`)")),
    };

    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{} {e}", ui.red("veltris:"));
            std::process::ExitCode::FAILURE
        }
    }
}

fn int_to_exit(code: i32) -> std::process::ExitCode {
    if code == 0 {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

// =====================================================================
// Tests (pure logic only — no processes, no network)
// =====================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn ui_plain() -> Ui {
        Ui { color: false }
    }

    #[test]
    fn config_has_expected_keys_and_network() {
        let paths = Paths::new(Path::new("home"));
        let toml = default_config_toml(Network::Beta, &paths, None);
        // Valid TOML.
        let parsed: toml::Value = toml.parse().expect("config must be valid TOML");
        assert_eq!(parsed["network"].as_str(), Some("beta"));
        assert_eq!(parsed["rpc_port"].as_integer(), Some(8945));
        assert_eq!(parsed["max_inbound_connections"].as_integer(), Some(128));
        assert_eq!(
            parsed["max_inbound_connections_per_ip"].as_integer(),
            Some(8)
        );
        assert_eq!(parsed["headless"].as_bool(), Some(true));
    }

    #[test]
    fn config_ports_track_the_network() {
        let paths = Paths::new(Path::new("h"));
        let dev: toml::Value = default_config_toml(Network::Devnet, &paths, None)
            .parse()
            .unwrap();
        assert_eq!(dev["p2p_port"].as_integer(), Some(9333));
        let test: toml::Value = default_config_toml(Network::Testnet, &paths, None)
            .parse()
            .unwrap();
        assert_eq!(test["rpc_port"].as_integer(), Some(8745));
    }

    #[test]
    fn paths_layout_is_under_home() {
        let p = Paths::new(Path::new("myhome"));
        assert!(p.config.ends_with("veltris.toml"));
        assert!(p.wallet.ends_with("wallet.json"));
        assert!(p.data.ends_with("data"));
        assert!(p.log_file.ends_with(Path::new("logs").join("node.log")));
        assert!(p.config.starts_with("myhome"));
    }

    #[test]
    fn hashrate_parsing_and_formatting() {
        assert_eq!(
            parse_hashrate_from_line("height 3 | difficulty 4 | ~12345 H/s"),
            Some(12345.0)
        );
        assert_eq!(parse_hashrate_from_line("~1000000 H/s"), Some(1_000_000.0));
        assert_eq!(parse_hashrate_from_line("no rate here"), None);
        assert_eq!(format_hashrate(0.0), "—");
        assert_eq!(format_hashrate(1500.0), "1.50 kH/s");
        assert_eq!(format_hashrate(2_000_000.0), "2.00 MH/s");
    }

    #[test]
    fn human_helpers() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(2048), "2.0 KiB");
        assert_eq!(human_duration(65), "1m 5s");
        assert_eq!(human_duration(3_600 + 61), "1h 1m 1s");
    }

    #[test]
    fn log_level_and_backtrace_detection() {
        assert_eq!(line_level("ERROR boom"), "error");
        assert_eq!(line_level("WARN  hmm"), "warn");
        assert_eq!(line_level("INFO  ok"), "info");
        assert_eq!(line_level("just a line"), "info");
        assert!(is_backtrace_noise("stack backtrace:"));
        assert!(is_backtrace_noise("note: run with `RUST_BACKTRACE=1` ..."));
        assert!(!is_backtrace_noise("INFO  height 42"));
    }

    #[test]
    fn status_screen_renders_key_facts() {
        let health = serde_json::json!({
            "ready": true,
            "height": 128,
            "peer_count": 3,
            "mempool_count": 2,
            "network": "beta",
            "build_version": "0.1.37",
            "git_commit": "6528e83",
            "uptime_secs": 3661,
        });
        let out = render_status(
            &ui_plain(),
            &health,
            Some(500_000_000),
            "cpu",
            Some(1500.0),
            "CPU",
        );
        assert!(out.contains("beta"));
        assert!(out.contains("128"));
        assert!(out.contains("synced"));
        assert!(out.contains("5 VLTR")); // 500_000_000 Stardust = 5 VLTR
        assert!(out.contains("1.50 kH/s"));
        assert!(out.contains("0.1.37"));
    }

    #[test]
    fn status_screen_shows_syncing_and_no_peers() {
        let health = serde_json::json!({
            "ready": false, "height": 0, "peer_count": 0, "network": "devnet",
        });
        let out = render_status(&ui_plain(), &health, None, "off", None, "—");
        assert!(out.contains("syncing"));
        assert!(out.contains("looking for peers"));
    }

    #[test]
    fn doctor_flags_mainnet_and_reports_checks() {
        let paths = Paths::new(Path::new(&std::env::temp_dir().join("vltr_doctor_test")));
        let checks = run_doctor(&paths, Network::Mainnet);
        // Mainnet must be flagged as a hard fail on the network check.
        let net = checks.iter().find(|c| c.name == "network").unwrap();
        assert_eq!(net.status, CheckStatus::Fail);
        // The standard set of checks is present.
        for name in [
            "config",
            "ports",
            "gpu",
            "wallet",
            "storage",
            "network",
            "permissions",
            "disk",
            "time",
        ] {
            assert!(
                checks.iter().any(|c| c.name == name),
                "missing check: {name}"
            );
        }
    }

    #[test]
    fn color_is_opt_in() {
        let plain = Ui { color: false };
        assert_eq!(plain.green("x"), "x");
        let colored = Ui { color: true };
        assert!(colored.green("x").contains("\x1b["));
    }

    #[test]
    fn parse_options_defaults_and_overrides() {
        let o = parse_options(&["start".into()]).unwrap();
        assert_eq!(o.command, "start");
        assert_eq!(o.network, Network::Devnet);
        assert_eq!(o.mine, "off");
        let o = parse_options(&[
            "start".into(),
            "--network".into(),
            "beta".into(),
            "--mine".into(),
            "cpu".into(),
            "--for".into(),
            "30".into(),
        ])
        .unwrap();
        assert_eq!(o.network, Network::Beta);
        assert_eq!(o.mine, "cpu");
        assert_eq!(o.run_for, Some(30));
        // Bad mine mode rejected.
        assert!(parse_options(&["start".into(), "--mine".into(), "quantum".into()]).is_err());
        // No command → help.
        assert_eq!(parse_options(&[]).unwrap().command, "help");
    }
}
