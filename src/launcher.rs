//! veltris: the friendly launcher and control panel for a Veltris node.
//!
//!   veltris setup     create a data directory, an encrypted wallet and a
//!                     config, explaining each step; safe to re-run.
//!   veltris start     run the node, optionally mining, with a live screen.
//!   veltris status    the node's state, whether it is running or stopped.
//!   veltris address   the address to receive testnet coins at.
//!   veltris backup    what to copy, where it is, and how to check it.
//!   veltris doctor    environment diagnostics with PASS / WARN / FAIL.
//!   veltris mine      what mining is, what it costs, and how to start.
//!   veltris report    where to report a defect, and what to include.
//!   veltris version / help
//!
//! # What this binary is, and what it deliberately is not
//!
//! It is **usability only**, and it owns **no key material**. Every operation
//! is `veltris-node` run as a child process; this file holds no wallet, reads
//! no wallet file, writes no configuration, and implements no policy of its
//! own. When a passphrase is needed the child's stdio is inherited so the node
//! prompts with its own no-echo reader — the passphrase never passes through
//! this process, and never appears on a command line.
//!
//! ## It used to drive a different Veltris
//!
//! Until this change its header read "It orchestrates the existing `node`,
//! `miner`, `gpu-miner`, and `wallet_gen` behavior and reuses the library's
//! wallet + network helpers", and that is exactly what it did: it imported
//! `veltris::wallet::Wallet` and `veltris::network::Network`, generated a
//! `wallet.json` with `Wallet::generate()`, and hand-wrote a `veltris.toml`
//! whose networks were `devnet | beta | testnet`.
//!
//! None of those exist in the stack that ships. The release contains three
//! binaries — `veltris-node`, `veltris-ops`, `veltris-faucet` — and the wallet
//! is an encrypted `wallet.vwlt` with a lock file, an ownership policy and a
//! passphrase policy, created by `veltris-node init`. So the friendly front
//! end could not open a wallet the node uses, could not speak to the node's
//! listeners, and sat outside every boundary the reviewed stack establishes.
//! The usability work was sound; it was pointed at software that was retired.
//!
//! Two consequences are deliberate. The configuration is **never written
//! here** — `veltris-node init` writes `node.toml`, for the same reason the
//! release packager generates its template by running the binary: a file
//! written by hand in a second place is a file that drifts, and one such
//! drift (a manifest naming the wrong network) was already found this cycle.
//! And GPU mining is **named and refused** rather than quietly absent: the
//! `gpu-miner` binary is not in the release, so offering a GPU switch here
//! would promise something no shipping executable does.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

/// Colour only for a real terminal, and never when `NO_COLOR` is set.
fn colors_enabled(force_off: bool) -> bool {
    if force_off || std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    if std::env::var_os("TERM").is_some_and(|t| t == "dumb") {
        return false;
    }
    enable_windows_vt()
}

/// Turn on virtual-terminal processing on Windows; elsewhere this is a no-op
/// that reports success.
#[cfg(windows)]
fn enable_windows_vt() -> bool {
    // Nothing unsafe is needed: modern Windows terminals enable VT themselves,
    // and when they do not the worst case is escape codes printed literally,
    // which `--no-color` and `NO_COLOR` already cover.
    std::env::var_os("WT_SESSION").is_some() || std::env::var_os("TERM").is_some()
}

#[cfg(not(windows))]
fn enable_windows_vt() -> bool {
    true
}

// =====================================================================
// Networks
// =====================================================================

/// The networks `veltris-node` knows, by the identifiers it actually accepts.
///
/// THESE ARE THE SHIPPING IDENTIFIERS. The names this launcher used before —
/// `devnet`, `beta`, `testnet` — belonged to `veltris::network::Network`, which
/// is the retired prototype's namespace. Passing one of those to
/// `veltris-node --network` is simply rejected.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Network {
    /// The public test network: mainnet's proof-of-work parameters, and what a
    /// participant should choose.
    PublicTestnet,
    /// The closed development network: 256 KiB / 4,096 iterations, cheap enough
    /// to mine on a laptop. Useful for trying the software, not for joining
    /// anything.
    Development,
    /// Named so it can be refused with a sentence instead of a stack trace.
    Mainnet,
}

impl Network {
    fn id(self) -> &'static str {
        match self {
            Network::PublicTestnet => "veltris-public-testnet-1",
            Network::Development => "veltris-private-testnet-1",
            Network::Mainnet => "veltris-mainnet",
        }
    }

    fn parse(s: &str) -> Option<Network> {
        match s {
            "public" | "testnet" | "veltris-public-testnet-1" => Some(Network::PublicTestnet),
            "dev" | "development" | "private" | "veltris-private-testnet-1" => {
                Some(Network::Development)
            }
            "mainnet" | "veltris-mainnet" => Some(Network::Mainnet),
            _ => None,
        }
    }

    /// One sentence a newcomer can choose from.
    fn describe(self) -> &'static str {
        match self {
            Network::PublicTestnet => {
                "the public test network — real difficulty, test coins with no value"
            }
            Network::Development => {
                "a closed development network — mines in seconds, joins nothing"
            }
            Network::Mainnet => "not launched",
        }
    }
}

/// Mainnet has no genesis and no launch values; refuse it with a sentence
/// rather than hand it to a binary that will refuse it less kindly.
///
/// This is a courtesy, not a control. `veltris-node` refuses mainnet itself,
/// and `mainnet_launchable` is false in the source; nothing here is what keeps
/// mainnet shut.
fn refuse_mainnet(net: Network) -> Result<(), String> {
    if net == Network::Mainnet {
        return Err(
            "mainnet is not launched: its genesis is unset and the mainnet criteria are \
             not met. Use the public testnet, whose coins are test coins."
                .to_string(),
        );
    }
    Ok(())
}

// =====================================================================
// Paths
// =====================================================================

/// One folder a beginner can back up or delete.
///
/// The node owns the layout *inside* `node_dir` — `node.toml`, `wallet.vwlt`,
/// `wallet.vwlt.lock`, the chain, the query namespace. This launcher names that
/// directory and nothing within it.
#[derive(Clone)]
struct Paths {
    home: PathBuf,
    node_dir: PathBuf,
}

impl Paths {
    fn new(home: &Path) -> Self {
        Paths {
            home: home.to_path_buf(),
            node_dir: home.join("node"),
        }
    }

    /// Whether `veltris-node init` has run here.
    fn initialised(&self) -> bool {
        self.node_dir.join("node.toml").exists()
    }

    /// Whether a wallet already exists here, WHATEVER `node.toml` says.
    ///
    /// [`Self::initialised`] asks about the configuration, and the two can
    /// disagree: a `node.toml` that was moved, deleted or never written leaves a
    /// directory that looks fresh while still holding the only copy of a key.
    /// `init` handles that case correctly -- measured, it adopts the existing
    /// wallet and reports the SAME payout address -- but setup used to announce
    /// "created config and wallet" either way, which is a false statement about
    /// key material in the one situation where a person is already wondering
    /// whether they have lost theirs.
    fn wallet_exists(&self) -> bool {
        self.node_dir.join("wallet.vwlt").exists()
    }
}

fn default_home() -> PathBuf {
    PathBuf::from("veltris-data")
}

// =====================================================================
// Is a Veltris node running here, and is it ours?
// =====================================================================

/// What a verified node told us about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NodeFacts {
    network: String,
    version: String,
    genesis: String,
    height: u64,
    connections: u64,
    peers_configured: u64,
    uptime_secs: u64,
    synchronized: bool,
    last_peer_answered_secs: Option<u64>,
}

/// What can be established about a node in this data directory.
///
/// A HELD PORT IS NOT A RUNNING NODE, AND THIS TYPE EXISTS TO STOP THEM BEING
/// CONFLATED. An earlier version of this launcher decided "running" from
/// `TcpListener::bind` failing on the configured p2p port. Anything at all can
/// hold a port — another node of another chain, a web server, a tunnel, a
/// previous process that has not exited — and every one of those would have
/// been shown to the user as a healthy Veltris node, with the height and the
/// peer count read from the data directory's files, which a dead node leaves
/// behind unchanged. The screen would have been confidently wrong in exactly
/// the situation where a user most needs it to be right.
///
/// The only answer that earns the word "running" here is one from the node's
/// own read-only `/status` surface, carrying this chain's genesis hash. Every
/// other case is reported as the thing it actually is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Liveness {
    /// The node answered, and its genesis is this directory's genesis.
    Verified(Box<NodeFacts>),
    /// A Veltris node answered, but it is on a different chain. Its genesis is
    /// carried so the user can see which.
    OtherChain { genesis: String, network: String },
    /// Something answered on the observe address, and it is not a Veltris
    /// node. This is the case the requirement is about.
    NotVeltris { detail: String },
    /// Observe is enabled, and nothing answered there.
    NoAnswer,
    /// Observe is disabled, so there is no way to verify anything. Whether the
    /// p2p port is held is reported separately and never as "running".
    Unverifiable { p2p_port_held: Option<u16> },
    /// `node.toml` could not be read.
    Unreadable,
}

/// A duration a person can read.
fn uptime(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        3600..=86_399 => format!("{}h {}m", secs / 3600, (secs % 3600) / 60),
        _ => format!("{}d {}h", secs / 86_400, (secs % 86_400) / 3600),
    }
}

/// The first 16 characters of a hash, for a line that must stay one line.
fn short(hash: &str) -> String {
    hash.chars().take(16).collect()
}

/// One `key = value` from a `node.toml`, as text.
fn config_value(node_dir: &Path, key: &str) -> Option<String> {
    let toml = std::fs::read_to_string(node_dir.join("node.toml")).ok()?;
    toml.lines().find_map(|l| {
        let v = l.trim().strip_prefix(key)?.trim().strip_prefix('=')?.trim();
        Some(v.trim_matches('"').to_string())
    })
}

fn config_port(node_dir: &Path, key: &str) -> Option<u16> {
    config_value(node_dir, key)?.parse().ok()
}

/// A minimal HTTP/1.0 GET, because this must not add a dependency to reach one
/// endpoint on loopback.
///
/// Bounded in three ways on purpose: the connect, the read, and the number of
/// bytes accepted. Whatever is on that port is unknown by definition — that is
/// the whole question being asked — so it is never allowed to hold this
/// process open or to stream an unbounded body into it.
fn http_get(addr: &str, path: &str, timeout: Duration) -> Result<(u16, String), String> {
    use std::io::{Read, Write};
    let sock: std::net::SocketAddr = addr.parse().map_err(|e| format!("{addr}: {e}"))?;
    let mut s = std::net::TcpStream::connect_timeout(&sock, timeout)
        .map_err(|e| format!("could not connect: {e}"))?;
    s.set_read_timeout(Some(timeout)).ok();
    s.set_write_timeout(Some(timeout)).ok();
    // HTTP/1.1 WITH `Connection: close`, NOT HTTP/1.0. The observe surface
    // rejects a 1.0 request line with `400 malformed-request-line`, which was
    // measured against the running node, not assumed: the first version of
    // this function sent 1.0 and the status screen reported "something else is
    // on the port" against our own node. `Connection: close` is what makes the
    // server end the response, so reading to EOF terminates.
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    )
    .map_err(|e| format!("could not send the request: {e}"))?;
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    const CAP: usize = 256 * 1024;
    loop {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > CAP {
                    return Err("the answer did not stop within 256 KiB".to_string());
                }
            }
            Err(e) => return Err(format!("could not read the answer: {e}")),
        }
    }
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = match text.find("\r\n\r\n") {
        Some(i) => (&text[..i], text[i + 4..].to_string()),
        None => return Err("the answer was not an HTTP response".to_string()),
    };
    let code: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .ok_or("the answer had no HTTP status line")?;
    // CHUNKED BODIES ARE NOT DECODED, AND THAT IS SAFE IN THE ONE DIRECTION
    // THAT MATTERS. The observe surface sends `Content-Length`, so our own
    // node's body arrives whole. Something else on the port may well answer
    // chunked -- the impostor used to check this did, and its body arrived as
    // "27\r\n<html>...\r\n0\r\n\r\n". Undecoded, that fails the field check and
    // is reported as not a Veltris node, which is the correct verdict. A
    // chunked answer can therefore never be mistaken for a node; it could only
    // ever cause a real node to be missed, and a real node does not send one.
    Ok((code, body))
}

/// A quoted string field out of a flat JSON object.
fn json_str(body: &str, key: &str) -> Option<String> {
    let at = body.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = body[at..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// A number field out of a flat JSON object.
fn json_num(body: &str, key: &str) -> Option<u64> {
    let at = body.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = body[at..].trim_start();
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    rest[..end].parse().ok()
}

fn json_bool(body: &str, key: &str) -> Option<bool> {
    let at = body.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = body[at..].trim_start();
    if rest.starts_with("true") {
        Some(true)
    } else if rest.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// Decide what answered, given the body it sent and the genesis this directory
/// is supposed to be on.
///
/// Pure, so the decision that matters — "is this a Veltris node, and is it
/// ours" — is testable without a socket. `sq803` runs it over a nginx page, an
/// empty body, a JSON object that is not a status, a different node's status,
/// and the real thing.
fn judge_answer(code: u16, body: &str, expected_genesis: &str) -> Liveness {
    if code != 200 {
        return Liveness::NotVeltris {
            detail: format!("answered HTTP {code}, and a node's /status answers 200"),
        };
    }
    // EVERY field is required. A partial match is not a Veltris node: it is
    // something that happens to contain one of these words, and treating it as
    // a node is the failure this function exists to prevent.
    let (
        Some(network),
        Some(version),
        Some(genesis),
        Some(height),
        Some(uptime_secs),
        Some(synchronized),
    ) = (
        json_str(body, "network"),
        json_str(body, "version"),
        json_str(body, "genesis"),
        json_num(body, "height"),
        json_num(body, "uptime_secs"),
        json_bool(body, "synchronized"),
    )
    else {
        let shape: String = body.chars().take(60).collect();
        return Liveness::NotVeltris {
            detail: format!("answered 200, but not with a Veltris node's /status: {shape:?}"),
        };
    };
    if genesis != expected_genesis {
        return Liveness::OtherChain { genesis, network };
    }
    Liveness::Verified(Box::new(NodeFacts {
        network,
        version,
        genesis,
        height,
        connections: json_num(body, "connections").unwrap_or(0),
        peers_configured: json_num(body, "peers_configured").unwrap_or(0),
        uptime_secs,
        synchronized,
        last_peer_answered_secs: json_num(body, "last_peer_answered_secs"),
    }))
}

/// Ask the node in this directory whether it is running, and prove it is ours.
fn liveness(node_dir: &Path) -> Liveness {
    let Some(enabled) = config_value(node_dir, "observe_enabled") else {
        return Liveness::Unreadable;
    };
    if enabled != "true" {
        return Liveness::Unverifiable {
            p2p_port_held: config_port(node_dir, "p2p_port").filter(|p| !port_is_free(*p)),
        };
    }
    let (Some(port), Some(bind)) = (
        config_port(node_dir, "observe_port"),
        config_value(node_dir, "observe_bind"),
    ) else {
        return Liveness::Unreadable;
    };
    // The genesis this directory is supposed to be on, from the node itself
    // rather than from anything this program knows. `genesis --dir` reports the
    // directory's own network.
    let expected = node_say(&["genesis", "--dir", &node_dir.to_string_lossy()])
        .ok()
        .filter(|s| s.ok)
        .and_then(|s| s.field("hash"))
        .unwrap_or_default();
    if expected.is_empty() {
        return Liveness::Unreadable;
    }
    match http_get(&format!("{bind}:{port}"), "/status", Duration::from_secs(3)) {
        Ok((code, body)) => judge_answer(code, &body, &expected),
        Err(_) => Liveness::NoAnswer,
    }
}
// =====================================================================
// Talking to veltris-node
// =====================================================================

/// Locate `veltris-node` beside this executable, then on `PATH`.
fn find_node_bin() -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        "veltris-node.exe"
    } else {
        "veltris-node"
    };
    if let Ok(me) = std::env::current_exe() {
        if let Some(dir) = me.parent() {
            let beside = dir.join(exe_name);
            if beside.is_file() {
                return Some(beside);
            }
        }
    }
    // `PATH` last, so a binary shipped beside this one always wins over one an
    // unrelated install left on the path.
    which_on_path(exe_name)
}

fn which_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// A node command's result: whether it succeeded, and everything it said.
struct Said {
    ok: bool,
    text: String,
}

impl Said {
    /// The value of a `key   value` line, by key.
    ///
    /// The node pads its keys to different widths in different commands —
    /// `init` writes `network        ` and `status` writes `network    ` — so
    /// the split is on whitespace and never on a column.
    fn field(&self, key: &str) -> Option<String> {
        self.text.lines().find_map(|l| {
            let mut it = l.split_whitespace();
            (it.next()? == key).then(|| it.collect::<Vec<_>>().join(" "))
        })
    }
}

/// The address out of `veltris-node address`, which prints it bare.
///
/// Deliberately strict: exactly one non-empty line, and it must look like one
/// of this project's bech32 addresses. A looser reader would hand back the
/// first line of a refusal and present an error message as somebody's receive
/// address, which is the one place in this program where being wrong costs the
/// user money rather than a retry.
fn sole_address(text: &str) -> Option<String> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next()?;
    if lines.next().is_some() {
        return None;
    }
    let looks_like_one =
        (first.starts_with("vltr1") || first.starts_with("tvltr1") || first.starts_with("pvltr1"))
            && first.len() > 20
            && first.chars().all(|c| c.is_ascii_alphanumeric());
    looks_like_one.then(|| first.to_string())
}

/// Run `veltris-node` and capture what it said.
///
/// For anything that may need a passphrase use [`node_interactive`] instead:
/// capturing a child's stdio also captures its prompt, and the user would be
/// typing into a pipe nobody is reading.
fn node_say(args: &[&str]) -> Result<Said, String> {
    let bin = find_node_bin().ok_or_else(|| {
        "veltris-node was not found beside this program or on PATH. It is the node itself; \
         this launcher only drives it."
            .to_string()
    })?;
    let out = Command::new(&bin)
        .args(args)
        .output()
        .map_err(|e| format!("could not run {}: {e}", bin.display()))?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.trim().is_empty() {
        text.push_str(&err);
    }
    Ok(Said {
        ok: out.status.success(),
        text,
    })
}

/// Run `veltris-node` with this process's stdio, so its own prompts reach the
/// user and no passphrase passes through here.
/// Run the node for a step a person may have to answer, keeping its chatter out.
///
/// STDIN AND STDERR ARE INHERITED; STDOUT IS NOT. The passphrase prompt is
/// written to **stderr** by `econ_node::credential` on both platforms, and read
/// with its own no-echo reader from the inherited stdin, so the passphrase still
/// never passes through this process or a command line. Refusals are on stderr
/// too and reach the user verbatim.
///
/// Stdout is swallowed because `init`'s closing line is
///
///     Next: veltris-node start --dir C:\Users\...\very\long\path\node
///
/// and this launcher prints its own next steps three lines later. A newcomer
/// reading top to bottom met the raw command first, and that command is exactly
/// what the launcher exists to spare them from composing. Two sets of
/// instructions, the first one contradicting the second, in the first thing
/// anybody runs. Measured from the built bundle, not imagined.
/// `show_stdout` DECIDES PER CALL, AND IT HAS TO.
///
/// This was a constant `Stdio::null()`, suppressing the node's stdout for every
/// interactive step, because `init` ends with
///
///     Next: veltris-node start --dir C:\Users\...\very\long\path\node
///
/// and setup prints its own next steps three lines later. That is still true and
/// `init` still passes `false`.
///
/// BUT `address` PRINTS THE ADDRESS ON STDOUT, so the same constant made
/// `veltris address` emit a heading, two blank lines and the testnet notice --
/// no address, exit 0. A command that succeeded and said nothing, which is the
/// quietest kind of wrong, and the exact failure the comment in `cmd_setup`
/// warns about a few hundred lines down. Found by running the built bundle; no
/// test covered it, because both call sites type-checked perfectly.
///
/// Stdin and stderr stay inherited either way: `econ_node::credential` writes the
/// passphrase prompt to STDERR and reads it with its own no-echo reader from the
/// inherited stdin, so the passphrase still never passes through this process or
/// a command line, and refusals reach the user verbatim.
fn node_interactive(args: &[&str], show_stdout: bool) -> Result<bool, String> {
    let bin = find_node_bin().ok_or_else(|| "veltris-node was not found".to_string())?;
    let status = Command::new(&bin)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(if show_stdout {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::inherit())
        .status()
        .map_err(|e| format!("could not run {}: {e}", bin.display()))?;
    Ok(status.success())
}

// =====================================================================
// Small helpers (pure + testable)
// =====================================================================

/// Stardust to VLTR, with the 8 decimal places the unit actually has.
fn format_vltr(stardust: u64) -> String {
    let whole = stardust / 100_000_000;
    let frac = stardust % 100_000_000;
    if frac == 0 {
        format!("{whole} VLTR")
    } else {
        // Trim the fraction, not the whole string: trimming zeros from
        // "1.50000000 VLTR" takes nothing, because it ends in "VLTR".
        let f = format!("{frac:08}");
        format!("{whole}.{} VLTR", f.trim_end_matches('0'))
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn port_is_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn dir_is_writable(dir: &Path) -> bool {
    if !dir.exists() {
        return dir.parent().is_some_and(dir_is_writable);
    }
    let probe = dir.join(format!(".veltris-write-probe-{}", now_secs()));
    match std::fs::write(&probe, b"x") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

// =====================================================================
// Status
// =====================================================================

/// What `veltris-node status` told us, in the shape the screen wants.
struct Snapshot {
    /// What could actually be established about a running node. NOT derived
    /// from the status output, which a stopped directory produces identically
    /// -- and not from a held port either; see [`Liveness`].
    live: Liveness,
    network: String,
    height: Option<u64>,
    tip: String,
    issuance: Option<u64>,
    mempool: Option<u64>,
    wallet: String,
    mining: Option<bool>,
    index: String,
    refusal: String,
}

impl Default for Snapshot {
    fn default() -> Self {
        Snapshot {
            live: Liveness::Unreadable,
            network: String::new(),
            height: None,
            tip: String::new(),
            issuance: None,
            mempool: None,
            wallet: String::new(),
            mining: None,
            index: String::new(),
            refusal: String::new(),
        }
    }
}

fn read_status(paths: &Paths) -> Snapshot {
    let dir = paths.node_dir.to_string_lossy().into_owned();
    let said = match node_say(&["status", "--dir", &dir]) {
        Ok(s) => s,
        Err(e) => {
            return Snapshot {
                refusal: e,
                ..Default::default()
            };
        }
    };
    if !said.ok {
        return Snapshot {
            refusal: said.text.trim().to_string(),
            ..Default::default()
        };
    }
    let num = |k: &str| said.field(k).and_then(|v| v.parse::<u64>().ok());
    Snapshot {
        // ESTABLISHED SEPARATELY, because every field below is printed
        // identically whether a node answered or this process read the files.
        live: liveness(&paths.node_dir),
        network: said.field("network").unwrap_or_default(),
        height: num("height"),
        tip: said.field("tip").unwrap_or_default(),
        issuance: said
            .field("issuance")
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok()),
        mempool: num("mempool"),
        wallet: said.field("wallet").unwrap_or_default(),
        mining: said.field("mining").map(|m| m.trim() == "on"),
        index: said.field("index").unwrap_or_default(),
        refusal: String::new(),
    }
}

/// The node's wallet line, in VLTR instead of stardust.
///
/// `status` prints "5640000000000 confirmed / 4650000000000 available
/// (stardust)", which is correct and unreadable: a user has to count thirteen
/// digits to learn they have 56,400 coins. The unit has 8 decimal places, so
/// this is a presentation change and nothing else — and when the line is not
/// the shape expected it is passed through untouched rather than mangled.
///
/// The two numbers differ because a freshly mined coinbase is not yet
/// spendable, so the gap is named rather than left as a puzzle.
fn humanise_wallet(line: &str) -> String {
    let n = |s: &str| s.trim().parse::<u64>().ok();
    let mut parts = line.split('/');
    let (Some(left), Some(right)) = (parts.next(), parts.next()) else {
        return line.to_string();
    };
    if parts.next().is_some() {
        return line.to_string();
    }
    let confirmed = left.split_whitespace().next().and_then(n);
    let available = right.split_whitespace().next().and_then(n);
    match (confirmed, available) {
        (Some(c), Some(a)) if c >= a => {
            let mut s = format!("{} confirmed, {} spendable", format_vltr(c), format_vltr(a));
            if c > a {
                s.push_str(" (the rest is newly mined and not yet mature)");
            }
            s
        }
        _ => line.to_string(),
    }
}

/// Whether a refusal is the expected "you have not started it yet" one.
///
/// `init` creates `node.toml` and the wallet; it does **not** create the chain,
/// and `status` is read-only so it refuses to create one either. That is a
/// deliberate boundary, and a correct one — but a newcomer who runs `setup` and
/// then `status` meets it immediately, as four paragraphs about initialisation.
///
/// Matched on the node's own words, and narrowly: anything else is still shown
/// in full, because a front end that paraphrases every refusal is a front end
/// that will one day paraphrase a real fault into a shrug.
fn is_not_started_yet(refusal: &str) -> bool {
    let r = refusal.to_ascii_lowercase();
    r.contains("does not exist") && r.contains("initialisation")
}

fn render_status(ui: &Ui, s: &Snapshot, paths: &Paths) -> String {
    let mut out = String::new();
    if is_not_started_yet(&s.refusal) {
        out.push_str(&format!("{}\n\n", ui.bold("Veltris — status")));
        out.push_str(&format!("  node       {}\n", ui.yellow("not started yet")));
        out.push_str(&format!(
            "  {}\n",
            ui.dim("Setting up creates the wallet and the config; starting creates the chain.")
        ));
        out.push_str(&format!("\n  {}\n", ui.cyan("veltris start")));
        out.push_str(&format!(
            "\n  {}\n",
            ui.dim(&paths.home.display().to_string())
        ));
        return out;
    }
    if !s.refusal.is_empty() {
        out.push_str(&format!("{}\n\n", ui.bold("Veltris — status")));
        out.push_str(&format!("  {}\n", ui.red("the node could not be read")));
        for l in s.refusal.lines().take(6) {
            out.push_str(&format!("  {}\n", ui.dim(l.trim())));
        }
        out.push_str(&format!(
            "\n  {}\n",
            ui.dim("`veltris doctor` checks the things that usually cause this.")
        ));
        return out;
    }

    out.push_str(&format!("{}\n\n", ui.bold("Veltris — status")));
    // EACH CASE SAID AS WHAT IT IS. Only an answer from the node's own
    // /status, carrying this chain's genesis, is "running".
    match &s.live {
        Liveness::Verified(f) => {
            out.push_str(&format!(
                "  node       {}\n",
                ui.green(&format!(
                    "running — {} up {}",
                    f.version,
                    uptime(f.uptime_secs)
                ))
            ));
        }
        Liveness::OtherChain { genesis, network } => {
            out.push_str(&format!(
                "  node       {}\n",
                ui.red("a node answered, but it is NOT on this chain")
            ));
            out.push_str(&format!(
                "             {}\n",
                ui.dim(&format!(
                    "it reports network {network}, genesis {}…",
                    short(genesis)
                ))
            ));
        }
        Liveness::NotVeltris { detail } => {
            out.push_str(&format!(
                "  node       {}\n",
                ui.red("something else is on the port this node would use")
            ));
            out.push_str(&format!("             {}\n", ui.dim(detail)));
        }
        Liveness::NoAnswer => {
            out.push_str(&format!("  node       {}\n", ui.yellow("not running")));
        }
        Liveness::Unverifiable { p2p_port_held } => {
            out.push_str(&format!(
                "  node       {}\n",
                ui.yellow("cannot be verified")
            ));
            match p2p_port_held {
                Some(p) => out.push_str(&format!(
                    "             {}\n",
                    ui.dim(&format!(
                        "something holds port {p}, which is not proof that it is a \
                         Veltris node — anything can hold a port"
                    ))
                )),
                None => out.push_str(&format!(
                    "             {}\n",
                    ui.dim("nothing holds the p2p port, so probably nothing is running")
                )),
            }
            out.push_str(&format!(
                "             {}\n",
                ui.dim("to let this be checked properly, set observe_enabled = true in node.toml")
            ));
        }
        Liveness::Unreadable => {
            out.push_str(&format!("  node       {}\n", ui.yellow("unknown")));
        }
    }
    out.push_str(&format!("  network    {}\n", ui.cyan(&s.network)));
    match s.height {
        Some(h) => out.push_str(&format!("  height     {h}\n")),
        None => out.push_str("  height     unknown\n"),
    }
    if !s.tip.is_empty() {
        let short: String = s.tip.chars().take(16).collect();
        out.push_str(&format!("  tip        {}…\n", ui.dim(&short)));
    }
    if let Some(i) = s.issuance {
        out.push_str(&format!("  issued     {}\n", format_vltr(i)));
    }
    if !s.wallet.is_empty() {
        out.push_str(&format!("  wallet     {}\n", humanise_wallet(&s.wallet)));
    }

    if !s.index.is_empty() {
        out.push_str(&format!("  index      {}\n", s.index));
    }

    // PEERS, CONNECTIONS, SYNCHRONIZATION AND MINING ONLY FROM A VERIFIED
    // NODE, and the first three come from the node's own answer rather than
    // from the files. `status` prints all of them from a stopped directory,
    // where they read "0 peers, 0 connections, mining off" -- true in the
    // uninteresting sense that nothing is happening, and read by a person as
    // "you have no peers", which is a different and more worrying statement.
    // Height, tip, issuance, wallet and index above are file state and are
    // shown either way.
    if let Liveness::Verified(f) = &s.live {
        let peers_text = format!(
            "{} configured, {} connected",
            f.peers_configured, f.connections
        );
        out.push_str(&format!(
            "  peers      {}\n",
            if f.connections == 0 {
                ui.yellow(&peers_text)
            } else {
                ui.green(&peers_text)
            }
        ));
        if f.connections == 0 {
            out.push_str(&format!(
                "             {}\n",
                ui.dim("nobody to synchronize with — see `veltris doctor`")
            ));
        }
        // SYNCHRONIZED IS THE NODE'S OWN WORD, not something inferred from a
        // port being open. With no peer connected it is not synchronization in
        // any useful sense, and saying "synchronized" there would be the exact
        // false reassurance this whole section exists to avoid.
        out.push_str(&format!(
            "  sync       {}\n",
            match (f.synchronized, f.connections) {
                (_, 0) => ui.yellow("not synchronizing — no peer is connected"),
                (true, _) => ui.green("synchronized with its peers"),
                (false, _) => ui.yellow("behind its peers, still catching up"),
            }
        ));
        if let Some(secs) = f.last_peer_answered_secs {
            out.push_str(&format!(
                "             {}\n",
                ui.dim(&format!("a peer last answered {} ago", uptime(secs)))
            ));
        }
        if let Some(m) = s.mempool {
            out.push_str(&format!("  mempool    {m}\n"));
        }
        if let Some(mining) = s.mining {
            out.push_str(&format!(
                "  mining     {}\n",
                if mining {
                    ui.green("on")
                } else {
                    "off".to_string()
                }
            ));
        }
    }

    out.push_str(&format!(
        "\n  {}\n",
        ui.dim(&paths.home.display().to_string())
    ));
    out
}

// =====================================================================
// Doctor
// =====================================================================

struct Check {
    level: &'static str,
    name: String,
    detail: String,
}

impl Check {
    fn pass(name: &str, detail: &str) -> Self {
        Check {
            level: "PASS",
            name: name.into(),
            detail: detail.into(),
        }
    }
    fn warn(name: &str, detail: &str) -> Self {
        Check {
            level: "WARN",
            name: name.into(),
            detail: detail.into(),
        }
    }
    fn fail(name: &str, detail: &str) -> Self {
        Check {
            level: "FAIL",
            name: name.into(),
            detail: detail.into(),
        }
    }
}

fn render_check(ui: &Ui, c: &Check) -> String {
    let tag = match c.level {
        "PASS" => ui.green("PASS"),
        "WARN" => ui.yellow("WARN"),
        _ => ui.red("FAIL"),
    };
    format!("  [{tag}] {:<22} {}", c.name, ui.dim(&c.detail))
}

/// Whether a GPU is visible. Reported for information only: see
/// [`gpu_mining_note`].
fn detect_gpu() -> (bool, String) {
    let probes: [(&str, &[&str]); 2] = [
        ("nvidia-smi", &["--query-gpu=name", "--format=csv,noheader"]),
        ("rocm-smi", &["--showproductname"]),
    ];
    for (tool, args) in probes {
        if let Ok(out) = Command::new(tool).args(args).output() {
            if out.status.success() {
                let name = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !name.is_empty() {
                    return (true, name);
                }
            }
        }
    }
    (false, "none detected".to_string())
}

/// Why `veltris mine --gpu` does not exist.
///
/// NAMED AND REFUSED, NOT QUIETLY ABSENT. The launcher used to offer a GPU
/// mode that ran a `gpu-miner` binary. The release contains three executables —
/// `veltris-node`, `veltris-ops`, `veltris-faucet` — and `gpu-miner` is not one
/// of them; it is prototype tooling, and GPU mining has never been validated
/// against the economic stack. Offering the switch would promise something no
/// shipping executable does.
fn gpu_mining_note() -> &'static str {
    "GPU mining is not available in this release. The node mines on one CPU core. \
     A GPU miner exists in the development tree, is not part of the release, and has \
     not been validated against the economic stack — so it is not offered here."
}

fn run_doctor(paths: &Paths, net: Network) -> Vec<Check> {
    let mut checks = Vec::new();

    // 1. The node binary. Everything else is moot without it.
    match find_node_bin() {
        Some(p) => {
            // FIRST LINE ONLY. `veltris-node --version` prints a banner --
            // version, then network, then genesis -- and pasting three lines
            // into a one-line table row breaks the column for every row after
            // it.
            let v = node_say(&["--version"])
                .ok()
                .filter(|s| s.ok)
                .and_then(|s| {
                    s.text
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| p.display().to_string());
            checks.push(Check::pass("veltris-node", &v));
        }
        None => checks.push(Check::fail(
            "veltris-node",
            "not found beside this program or on PATH; nothing can run without it",
        )),
    }

    // 2. Network.
    if net == Network::Mainnet {
        checks.push(Check::fail("network", "mainnet is not launched"));
    } else {
        checks.push(Check::pass("network", net.id()));
    }

    // 3. The directory.
    if dir_is_writable(&paths.home) {
        checks.push(Check::pass(
            "data directory",
            &paths.home.display().to_string(),
        ));
    } else {
        checks.push(Check::fail(
            "data directory",
            &format!("cannot write to {}", paths.home.display()),
        ));
    }
    // NO FREE-SPACE ROW, RATHER THAN ONE THAT CAN ONLY SAY "NOT MEASURED".
    // `free_disk_bytes` returned `None` unconditionally, so this row was a
    // permanent WARN sitting directly above the peers warning that genuinely
    // needs reading. A warning that is always present is a warning nobody
    // reads. Measuring it needs a `statvfs` or `GetDiskFreeSpaceEx` binding;
    // until that exists, the honest number of checks here is one fewer.

    // 4. Initialisation, and what the node says about its own config. `check`
    //    is the node's own validator: this does not re-implement it.
    if paths.initialised() {
        let dir = paths.node_dir.to_string_lossy().into_owned();
        match node_say(&["check", "--dir", &dir]) {
            Ok(s) if s.ok => checks.push(Check::pass(
                "node.toml",
                "validated by `veltris-node check`",
            )),
            Ok(s) => {
                let first = s
                    .text
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("refused")
                    .trim()
                    .to_string();
                checks.push(Check::fail("node.toml", &first));
            }
            Err(e) => checks.push(Check::fail("node.toml", &e)),
        }
    } else {
        checks.push(Check::warn(
            "setup",
            "not initialised yet — run `veltris setup`",
        ));
    }

    // 4b. Whether a node is running, and whether that can be established at
    //     all. A doctor that cannot tell the difference between "verified" and
    //     "something is on the port" is a doctor that will one day tell someone
    //     their node is fine while a stale process holds the socket.
    if paths.initialised() {
        match liveness(&paths.node_dir) {
            Liveness::Verified(f) => checks.push(Check::pass(
                "node",
                &format!(
                    "{} answered on its own /status, genesis {}…, height {}",
                    f.version,
                    short(&f.genesis),
                    f.height
                ),
            )),
            Liveness::OtherChain { genesis, network } => checks.push(Check::fail(
                "node",
                &format!(
                    "a node answered but it is on `{network}` (genesis {}…), not this \
                     directory's chain — check which data directory it was started with",
                    short(&genesis)
                ),
            )),
            Liveness::NotVeltris { detail } => checks.push(Check::fail(
                "node",
                &format!(
                    "the observe address is held by something that is not a Veltris node: {detail}"
                ),
            )),
            Liveness::NoAnswer => checks.push(Check::pass("node", "not running")),
            Liveness::Unverifiable { p2p_port_held } => checks.push(Check::warn(
                "node",
                &match p2p_port_held {
                    Some(p) => format!(
                        "cannot be verified: observe_enabled is false. Something holds port \
                         {p}, which proves nothing about what it is. Set observe_enabled = \
                         true in node.toml to let this be checked"
                    ),
                    None => "cannot be verified: observe_enabled is false. Set it true in \
                             node.toml to let this be checked"
                        .to_string(),
                },
            )),
            Liveness::Unreadable => checks.push(Check::warn(
                "node",
                "node.toml could not be read, so nothing can be established about a running node",
            )),
        }
    }

    // 5. Ports, read from the config the node wrote rather than guessed.
    if paths.initialised() {
        let toml = std::fs::read_to_string(paths.node_dir.join("node.toml")).unwrap_or_default();
        for key in ["p2p_port", "relay_port", "observe_port"] {
            if let Some(port) = toml.lines().find_map(|l| {
                l.trim()
                    .strip_prefix(key)?
                    .trim()
                    .strip_prefix('=')?
                    .trim()
                    .parse::<u16>()
                    .ok()
            }) {
                if port_is_free(port) {
                    checks.push(Check::pass(key, &format!("{port} free")));
                } else {
                    checks.push(Check::warn(
                        key,
                        &format!("{port} is in use — a node may already be running here"),
                    ));
                }
            }
        }
    }

    // 6. Peers. This is the one that will fail for every newcomer, and it is
    //    not their fault, so it says whose it is.
    if paths.initialised() {
        let toml = std::fs::read_to_string(paths.node_dir.join("node.toml")).unwrap_or_default();
        let has_peer = toml
            .lines()
            .any(|l| l.contains("peers") && l.contains('"') && !l.trim().starts_with('#'));
        if has_peer {
            checks.push(Check::pass("peers", "at least one is configured"));
        } else {
            checks.push(Check::warn(
                "peers",
                "none configured, and the release carries no seed list (M-23): somebody \
                 has to give you an address before this node can synchronize",
            ));
        }
    }

    // 7. GPU, for information.
    let (gpu, name) = detect_gpu();
    if gpu {
        checks.push(Check::warn(
            "gpu",
            &format!("{name} — not usable for mining"),
        ));
    } else {
        checks.push(Check::pass("gpu", "none detected; the node mines on CPU"));
    }

    checks
}

// =====================================================================
// Guides
// =====================================================================

fn mining_guide(ui: &Ui) -> String {
    let mut s = String::new();
    s.push_str(&format!("{}\n\n", ui.bold("Mining Veltris")));
    s.push_str("Mining searches for a block. Finding one pays the block reward to this\n");
    s.push_str("node's wallet. On the public testnet those are TEST coins: they have no\n");
    s.push_str("value, cannot be sold, and do not carry over to any future mainnet.\n\n");
    s.push_str(&format!("{}\n", ui.bold("What it costs")));
    s.push_str("  The proof of work is VeltrisHash with a 16 MiB scratchpad and 524,288\n");
    s.push_str("  iterations on the public testnet — mainnet's parameters. One hash costs\n");
    s.push_str("  about 49 ms on one core in a release build, so the node tries about 20 a\n");
    s.push_str("  second. Each mining thread needs its own 16 MiB.\n\n");
    s.push_str(&format!("{}\n", ui.bold("Start")));
    s.push_str(&format!("  {}\n\n", ui.cyan("veltris start --mine")));
    s.push_str(&format!(
        "{}\n  {}\n",
        ui.bold("GPU"),
        ui.dim(gpu_mining_note())
    ));
    s
}

fn backup_guide(ui: &Ui, paths: &Paths) -> String {
    let mut s = String::new();
    s.push_str(&format!("{}\n\n", ui.bold("Backing up your wallet")));
    s.push_str(&format!(
        "  The file is  {}\n\n",
        ui.cyan(&paths.node_dir.join("wallet.vwlt").display().to_string())
    ));
    s.push_str(&format!(
        "  {}\n",
        ui.yellow("A Veltris wallet has NO seed phrase. The file is the only copy.")
    ));
    s.push_str("  No phrase of words can regenerate these keys, so a copy of the file is\n");
    s.push_str("  the entire backup. If you lose it, the coins it controls are gone.\n\n");
    s.push_str(&format!("{}\n", ui.bold("What to do")));
    s.push_str("  1. Stop the node.\n");
    s.push_str("  2. Copy wallet.vwlt to somewhere that is not this computer.\n");
    s.push_str("  3. Check the copy opens and controls the addresses you expect:\n");
    s.push_str(&format!(
        "       {}\n",
        ui.cyan("veltris-node wallet verify-backup --file <your copy>")
    ));
    s.push_str("     Compare what it prints with `veltris address`.\n\n");
    s.push_str(&format!(
        "  {}\n",
        ui.dim(
            "If the wallet is encrypted, the passphrase is not in the file and not in the \
         backup. Losing the passphrase loses the wallet just as surely as losing the file."
        )
    ));
    s
}

fn report_guide(ui: &Ui) -> String {
    let mut s = String::new();
    s.push_str(&format!("{}\n\n", ui.bold("Reporting a problem")));
    s.push_str("  Security problems go to the contact in SECURITY.md, privately, and not\n");
    s.push_str("  to a public issue. Everything else can be a public issue.\n\n");
    s.push_str(&format!("{}\n", ui.bold("Please include")));
    s.push_str("  * what you ran, and what happened instead of what you expected\n");
    s.push_str("  * the output of `veltris doctor`\n");
    s.push_str("  * the output of `veltris-node --version`\n");
    s.push_str("  * your network (`veltris status` prints it)\n\n");
    s.push_str(&format!(
        "  {}\n",
        ui.yellow("Never include your wallet file, your passphrase, or any private key.")
    ));
    s.push_str(&format!(
        "  {}\n",
        ui.dim("Nothing anyone needs to diagnose a defect requires them.")
    ));
    s
}

/// What this build cannot do, said once and in one place.
///
/// The menu points here rather than scattering the caveats, because a
/// newcomer's first question after "how do I run it" is "what can I do with
/// it", and the honest answer includes a refusal.
fn limits_guide(ui: &Ui) -> String {
    let mut s = String::new();
    s.push_str(&format!("{}\n\n", ui.bold("What this build cannot do yet")));
    s.push_str(&format!(
        "  {}\n",
        ui.yellow("You cannot send transactions.")
    ));
    s.push_str("  Participant transaction signing is not available on the public testnet.\n");
    s.push_str("  Your node builds, stores and verifies blocks, and it can receive coins,\n");
    s.push_str("  but it will not sign a payment out of your wallet. This is deliberate:\n");
    s.push_str("  the signing path has not finished its security review, and shipping it\n");
    s.push_str("  early would put wallet keys behind a boundary nobody has checked.\n");
    s.push_str("  `docs/SIGNING-TRUST.md` is the long version.\n\n");
    s.push_str(&format!("{}\n", ui.bold("Also not available")));
    s.push_str("  * GPU mining. CPU only, one core per thread, 16 MiB each.\n");
    s.push_str("  * A peer list. No seeds ship with this build, so a node you start\n");
    s.push_str("    finds nobody by itself and stays at the height it already has.\n");
    s.push_str("  * Mainnet. It does not exist. There is no coin with a price.\n");
    s.push_str("  * Recovery words. There is no seed phrase, and no way to add one to a\n");
    s.push_str("    wallet that exists. The wallet file is the only copy of your key.\n\n");
    s.push_str(&format!(
        "  {}\n",
        ui.dim("Testnet coins are test data. They are not money and never become money.")
    ));
    s
}

/// Stopping a node, and why this program will not do it for you.
fn stop_guide(ui: &Ui, paths: &Paths) -> String {
    let mut s = String::new();
    s.push_str(&format!("{}\n\n", ui.bold("Stopping the node")));
    // Only the node's OWN answer on THIS directory's chain counts as running.
    // A held port is not a running node (sq804), so `Unverifiable` is reported
    // as "no answer", never as "stopped" and never as "running".
    match liveness(&paths.node_dir) {
        Liveness::Verified(_) => {
            s.push_str(&format!("  {}\n\n", ui.green("A node is running.")));
        }
        _ => {
            s.push_str(&format!(
                "  {}\n\n",
                ui.dim("No running node answered here. It may already be stopped.")
            ));
        }
    }
    s.push_str("  The node runs in the window you started it in. Press Ctrl-C there.\n");
    s.push_str("  That is its clean shutdown: it finishes the write it is in the middle\n");
    s.push_str("  of, closes the chain, and releases the lock on the data directory.\n\n");
    s.push_str(&format!(
        "{}\n",
        ui.bold("This program will not kill it for you")
    ));
    s.push_str("  Ending the process from outside is not the same as stopping it. A node\n");
    s.push_str("  killed between writing a block and committing it has to recover on its\n");
    s.push_str("  next start, and a recovery you did not need is a risk you did not need.\n");
    s.push_str("  Ctrl-C costs nothing and is always correct.\n\n");
    s.push_str(&format!(
        "  {}\n",
        ui.dim("If you closed that window already, the node went with it; start it again.")
    ));
    s
}

/// What to do when something went wrong. Deliberately short: a newcomer in
/// trouble reads the first three lines.
fn recovery_guide(ui: &Ui, paths: &Paths) -> String {
    let mut s = String::new();
    s.push_str(&format!("{}\n\n", ui.bold("Something went wrong")));
    s.push_str(&format!("{}\n", ui.bold("Start here")));
    s.push_str("  1. Run the check (`veltris doctor`). It names the usual causes.\n");
    s.push_str("  2. Start the node again. A node that stopped badly recovers on its\n");
    s.push_str("     next start, by itself, and says so while it does it.\n");
    s.push_str("  3. Read `docs/testnet/Troubleshooting.md`.\n\n");
    s.push_str(&format!(
        "{}\n",
        ui.bold("\"already in use\" or \"locked\"")
    ));
    s.push_str("  Another node still has the data directory. Only one may hold it.\n");
    s.push_str("  Find the window it is running in and press Ctrl-C there.\n\n");
    s.push_str(&format!("{}\n", ui.bold("Your wallet is safe")));
    s.push_str(&format!(
        "  Nothing here rewrites it. `{}` is created once and then only read.\n",
        paths.node_dir.join("wallet.vwlt").display()
    ));
    s.push_str("  Running setup again on a directory that already has a wallet keeps it.\n\n");
    s.push_str(&format!(
        "  {}\n",
        ui.yellow("There is no seed phrase. A lost wallet file is a lost key, so copy it.")
    ));
    s
}

// =====================================================================
// The menu
// =====================================================================

/// One menu entry: what the user types, what it says, and the command it runs.
struct Entry {
    key: &'static str,
    label: &'static str,
    detail: &'static str,
}

/// The menu, in the order a newcomer needs it. Setup first, because nothing
/// else works before it; exit last, because that is where people look for it.
const MENU: &[Entry] = &[
    Entry {
        key: "1",
        label: "Set yourself up",
        detail: "first time only — creates the config and the wallet",
    },
    Entry {
        key: "2",
        label: "Start the node",
        detail: "runs in this window until you press Ctrl-C",
    },
    Entry {
        key: "3",
        label: "Start the node and mine",
        detail: "the same, plus one CPU core on proof of work",
    },
    Entry {
        key: "4",
        label: "Status",
        detail: "network, synchronization, wallet balance, mining",
    },
    Entry {
        key: "5",
        label: "Your wallet address",
        detail: "where testnet coins would arrive",
    },
    Entry {
        key: "6",
        label: "Stop the node",
        detail: "how to stop one cleanly",
    },
    Entry {
        key: "7",
        label: "Check this computer",
        detail: "ports, data directory, node, peers, graphics card",
    },
    Entry {
        key: "8",
        label: "Mining — what it costs",
        detail: "speed on this machine, memory per thread, how to turn it on",
    },
    Entry {
        key: "9",
        label: "Back up your wallet",
        detail: "what to copy, and how to check the copy",
    },
    Entry {
        key: "10",
        label: "Something went wrong",
        detail: "restart, recovery, and the locked-directory case",
    },
    Entry {
        key: "11",
        label: "What this build cannot do yet",
        detail: "including sending transactions",
    },
    Entry {
        key: "12",
        label: "Help",
        detail: "the command line this menu drives",
    },
    Entry {
        key: "0",
        label: "Exit",
        detail: "",
    },
];

/// The menu screen. Separated from the loop so it can be read by a test
/// instead of by a person.
fn menu_screen(ui: &Ui, paths: &Paths) -> String {
    let mut s = String::new();
    s.push_str(&format!("\n{}\n", ui.bold("Veltris")));
    s.push_str(&format!(
        "{}\n\n",
        ui.dim("A test network. The coins are test data and have no value.")
    ));

    // The one thing that changes what a newcomer should do next.
    if !paths.initialised() {
        s.push_str(&format!(
            "  {} {}\n\n",
            ui.yellow("Not set up yet."),
            "Choose 1."
        ));
    } else {
        match liveness(&paths.node_dir) {
            Liveness::Verified(f) => {
                s.push_str(&format!(
                    "  {} {}\n\n",
                    ui.green("Node running."),
                    ui.dim(&format!("height {}", f.height))
                ));
            }
            _ => {
                s.push_str(&format!(
                    "  {}\n\n",
                    ui.dim("Node not answering — stopped, or started without the status port.")
                ));
            }
        }
    }

    for e in MENU {
        if e.detail.is_empty() {
            s.push_str(&format!("  {:>2}  {}\n", e.key, e.label));
        } else {
            s.push_str(&format!(
                "  {:>2}  {:<32} {}\n",
                e.key,
                e.label,
                ui.dim(e.detail)
            ));
        }
    }
    s.push_str(&format!(
        "\n{}\n",
        ui.yellow("You cannot send transactions yet. Choose 11 for why.")
    ));
    s.push_str("\nChoose a number, then press Enter: ");
    s
}

/// The interactive menu. Returns when the user chooses to leave.
///
/// Every entry runs the same function the matching command does, so the menu
/// cannot drift from the command line: there is one implementation of each
/// action, and this is a second way to reach it.
fn run_menu(ui: &Ui, o: &Options) -> Result<(), String> {
    use std::io::Write;
    loop {
        let paths = Paths::new(&o.home);
        print!("{}", menu_screen(ui, &paths));
        let _ = std::io::stdout().flush();

        let mut line = String::new();
        // End of input is not an error. A closed pipe, or Ctrl-Z/Ctrl-D, means
        // nobody is there to answer, and looping forever on an empty read is
        // how a menu becomes a spin.
        match std::io::stdin().read_line(&mut line) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e) => return Err(format!("could not read your choice: {e}")),
        }
        let choice = line.trim();
        println!();

        // Each arm reports its own failure and returns to the menu. A mistyped
        // passphrase or a busy port should not end the session.
        let outcome: Result<(), String> = match choice {
            "" => continue,
            "0" | "q" | "quit" | "exit" => return Ok(()),
            "1" => cmd_setup(ui, o),
            "2" => cmd_start(
                ui,
                &Options {
                    mine: false,
                    ..clone_options(o)
                },
            ),
            "3" => {
                print!("{}", mining_guide(ui));
                println!();
                cmd_start(
                    ui,
                    &Options {
                        mine: true,
                        ..clone_options(o)
                    },
                )
            }
            "4" => cmd_status(ui, o),
            "5" => cmd_address(ui, o),
            "6" => {
                print!("{}", stop_guide(ui, &paths));
                Ok(())
            }
            "7" => {
                let _ = cmd_doctor(ui, o);
                Ok(())
            }
            "8" => {
                print!("{}", mining_guide(ui));
                Ok(())
            }
            "9" => {
                print!("{}", backup_guide(ui, &paths));
                Ok(())
            }
            "10" => {
                print!("{}", recovery_guide(ui, &paths));
                Ok(())
            }
            "11" => {
                print!("{}", limits_guide(ui));
                Ok(())
            }
            "12" | "h" | "help" => {
                print!("{}", usage());
                Ok(())
            }
            other => Err(format!(
                "{other:?} is not one of the choices. Type a number from the list."
            )),
        };
        if let Err(e) = outcome {
            eprintln!("{} {e}", ui.red("error:"));
        }
        println!();
        print!("{}", ui.dim("Press Enter to return to the menu. "));
        let _ = std::io::stdout().flush();
        let mut pause = String::new();
        if matches!(std::io::stdin().read_line(&mut pause), Ok(0)) {
            return Ok(());
        }
    }
}

/// `Options` is not `Clone` because nothing needed it to be; the menu needs to
/// vary one field without taking ownership.
fn clone_options(o: &Options) -> Options {
    Options {
        command: o.command.clone(),
        home: o.home.clone(),
        network: o.network,
        mine: o.mine,
        encryption: o.encryption.clone(),
        no_color: o.no_color,
    }
}

fn usage() -> String {
    "veltris — a friendly front end for a Veltris node

USAGE:
    veltris                    the menu (when a terminal is attached)
    veltris <COMMAND> [OPTIONS]

COMMANDS:
    menu        the interactive menu
    setup       create the data directory, config and encrypted wallet
    start       run the node (add --mine to mine)
    stop        how to stop a running node, and why this program will not
    status      what the node is doing, running or stopped
    address     the address to receive testnet coins at
    backup      how to back the wallet up, and how to check the copy
    doctor      environment diagnostics
    mine        what mining is and what it costs
    recover     what to do when something went wrong
    limits      what this build cannot do yet
    report      how to report a problem
    version     this program and the node it drives
    help        this text

OPTIONS:
    --home <PATH>      where everything lives (default: veltris-data)
    --network <NAME>   public (default) | dev
    --mine             with `start`: mine on one CPU core
    --encryption <K>   with `setup`: passphrase (default) | none
    --no-color         plain output

The node itself is `veltris-node`. This program runs it; it holds no wallet,
no key and no configuration of its own.
"
    .to_string()
}

// =====================================================================
// Options
// =====================================================================

#[derive(Debug)]
struct Options {
    command: String,
    home: PathBuf,
    network: Network,
    mine: bool,
    encryption: String,
    no_color: bool,
}

fn parse_options(argv: &[String]) -> Result<Options, String> {
    let mut o = Options {
        // NO ARGUMENTS IS THE NEWCOMER'S CASE. It used to print the usage text,
        // which on Windows means double-clicking veltris.exe opens a console,
        // prints a list of flags and closes again before it can be read. The
        // menu is what that gesture should reach; `menu` itself falls back to
        // the usage text when no terminal is attached, so pipes and CI are
        // unchanged.
        // AN OPTION IS NOT A COMMAND. `veltris --home D:\veltris` used to be
        // read as the command "--home" with an unknown option after it, which
        // was already wrong and became worse once no arguments meant the menu:
        // the natural way to open the menu somewhere else was the one spelling
        // that failed. Measured: `veltris --home C:\tmp\vmenu-test` answered
        // `unknown option "C:\tmp\vmenu-test"`.
        command: match argv.first() {
            // `--help`, `-h` and `--version` are spelled as flags everywhere
            // else, so they are accepted as commands here too.
            Some(a) if a == "--help" || a == "-h" => "help".into(),
            Some(a) if a == "--version" || a == "-V" => "version".into(),
            Some(a) if !a.starts_with('-') => a.clone(),
            // Empty means "no command was given", which `main` treats as the
            // menu only when a terminal is attached. It is deliberately not
            // the string "menu": `veltris menu` is an explicit request and
            // obeys regardless, and the two cases must stay distinguishable.
            _ => String::new(),
        },
        home: default_home(),
        network: Network::PublicTestnet,
        mine: false,
        encryption: "passphrase".into(),
        no_color: false,
    };
    // Skip the command word only when there IS one. When the first argument is
    // an option, it is also the first option, and starting at 1 would silently
    // drop it.
    let mut i = match argv.first() {
        Some(a) if a.starts_with('-') => 0,
        _ => 1,
    };
    while i < argv.len() {
        match argv[i].as_str() {
            // Already turned into the command above; accepted again so that
            // `veltris status --help` does not fail on an unknown option.
            "--help" | "-h" | "--version" | "-V" => {}
            "--home" => {
                i += 1;
                o.home = PathBuf::from(argv.get(i).ok_or("--home needs a path")?);
            }
            "--network" => {
                i += 1;
                let n = argv.get(i).ok_or("--network needs a name")?;
                o.network = Network::parse(n).ok_or_else(|| {
                    format!(
                        "unknown network {n:?}. Use `public`, `dev`, or a full identifier \
                         like `veltris-public-testnet-1`."
                    )
                })?;
            }
            "--encryption" => {
                i += 1;
                let e = argv.get(i).ok_or("--encryption needs a value")?;
                if e != "passphrase" && e != "none" {
                    return Err(format!(
                        "--encryption must be `passphrase` or `none`, not {e:?}"
                    ));
                }
                o.encryption = e.clone();
            }
            "--mine" => o.mine = true,
            "--no-color" => o.no_color = true,
            other => {
                return Err(format!(
                    "unknown option {other:?}. `veltris help` lists them."
                ));
            }
        }
        i += 1;
    }
    Ok(o)
}

// =====================================================================
// Commands
// =====================================================================

/// First-run setup. Creates nothing itself beyond folders: the node's own
/// `init` writes the config and the wallet.
fn cmd_setup(ui: &Ui, o: &Options) -> Result<(), String> {
    refuse_mainnet(o.network)?;
    let paths = Paths::new(&o.home);

    println!("{}", ui.bold("Welcome to Veltris — let's set you up.\n"));
    println!(
        "  network    {} — {}",
        ui.cyan(o.network.id()),
        o.network.describe()
    );
    println!("  folder     {}", paths.home.display());
    println!();

    // ONE FOLDER, AND NO LOG FOLDER. The launcher used to create `logs/` and
    // name a `node.log` inside it, from when it captured the child's output.
    // It no longer captures: the node's stdio is inherited so its own
    // passphrase prompt reaches the user, which means its output goes straight
    // to the terminal. An empty `logs/` that never receives anything is worse
    // than no folder — it is somewhere a user would go looking.
    std::fs::create_dir_all(&paths.home)
        .map_err(|e| format!("cannot create {}: {e}", paths.home.display()))?;
    println!("  {} the folder", ui.green("✓ created"));

    if paths.initialised() {
        println!(
            "  {} this folder is already set up; nothing was changed",
            ui.green("✓")
        );
    } else {
        // READ BEFORE `init` RUNS, because afterwards a wallet is there either
        // way and the two cases are indistinguishable.
        let had_wallet = paths.wallet_exists();
        if o.encryption == "passphrase" {
            println!();
            println!("  {}", ui.bold("The node will now ask for a passphrase."));
            println!(
                "  {}",
                ui.dim(
                    "It asks, not this program: the passphrase goes straight to the node and \
                 never passes through here or onto a command line."
                )
            );
            println!(
                "  {}",
                ui.yellow("There is no seed phrase and no recovery. Write the passphrase down.")
            );
            println!();
        }
        let dir = paths.node_dir.to_string_lossy().into_owned();
        // false: setup prints its own next steps, so the node's raw
        // `Next: veltris-node start --dir <long path>` stays off the screen.
        let ok = node_interactive(
            &[
                "init",
                "--dir",
                &dir,
                "--network",
                o.network.id(),
                "--wallet-encryption",
                &o.encryption,
                // A PARTICIPANT'S NODE MUST BE CHECKABLE. Without this the
                // read-only surface is off, and `veltris status` can only
                // report that something holds the port -- which proves
                // nothing about what it is -- with no peer count and no
                // synchronization state, on a node that is working
                // perfectly. The surface binds to loopback, is read-only,
                // and carries no address, balance or key.
                "--observe",
            ],
            false,
        )?;
        if !ok {
            return Err("`veltris-node init` refused. Nothing was set up.".into());
        }
        println!();
        if had_wallet {
            println!("  {} the configuration", ui.green("✓ created"));
            println!(
                "  {} a wallet was already here, and it was kept, not replaced",
                ui.green("✓")
            );
            println!(
                "    {}",
                ui.dim(
                    "the address below is that same wallet's, so an existing backup still \
                     matches it"
                )
            );
        } else {
            println!("  {} config and wallet", ui.green("✓ created"));
        }
    }

    // `address` PRINTS THE BARE ADDRESS, WITH NO KEY. This first asked for a
    // field called "address" and found none, so on success it printed nothing
    // at all -- a branch that succeeded and said nothing, which is the quietest
    // kind of wrong. There is a `println!("address    {}")` elsewhere in the
    // node's CLI, which is what the guess was built on; it belongs to another
    // command. Measured rather than assumed, and `sole_address` pins it.
    match node_say(&["address", "--dir", &paths.node_dir.to_string_lossy()]) {
        Ok(s) if s.ok && sole_address(&s.text).is_some() => {
            let a = sole_address(&s.text).unwrap_or_default();
            println!("  {} {}", ui.dim("your address:"), ui.cyan(&a));
        }
        // An encrypted wallet will not give up an address without its
        // passphrase, and that is correct, not an error.
        _ => println!(
            "  {}",
            ui.dim("`veltris address` will show your address (it may ask for the passphrase).")
        ),
    }

    println!();
    println!("  {}", ui.bold("Next"));
    println!("    {}   check your environment", ui.cyan("veltris doctor"));
    println!("    {}   back up the wallet", ui.cyan("veltris backup"));
    println!("    {}    run the node", ui.cyan("veltris start"));
    println!();
    println!(
        "  {}",
        ui.yellow(
            "You will need a peer address from somebody before this node can synchronize: \
             the release carries no seed list yet."
        )
    );
    Ok(())
}

fn cmd_start(ui: &Ui, o: &Options) -> Result<(), String> {
    refuse_mainnet(o.network)?;
    let paths = Paths::new(&o.home);
    if !paths.initialised() {
        return Err(format!(
            "{} is not set up yet. Run `veltris setup` first.",
            paths.home.display()
        ));
    }
    let bin = find_node_bin().ok_or("veltris-node was not found")?;
    let dir = paths.node_dir.to_string_lossy().into_owned();
    let mut args: Vec<&str> = vec!["start", "--dir", &dir];
    if o.mine {
        args.push("--mine");
    }

    println!("{}", ui.bold("Starting the node."));
    if o.mine {
        println!(
            "  {}",
            ui.dim("Mining on one CPU core. Ctrl-C stops the node.")
        );
    } else {
        println!("  {}", ui.dim("Ctrl-C stops the node."));
    }
    println!();

    // Stdio is INHERITED, deliberately. An encrypted wallet makes the node
    // prompt for its passphrase on start; capturing stdio would capture the
    // prompt and the user would type into a pipe nobody reads. It also means
    // Ctrl-C reaches the node directly, so its own clean shutdown runs — which
    // is the shutdown path, not a kill.
    let mut child = Command::new(&bin)
        .args(&args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", bin.display()))?;

    let status = child
        .wait()
        .map_err(|e| format!("could not wait for the node: {e}"))?;
    println!();
    if status.success() {
        println!("  {}", ui.green("the node stopped cleanly"));
        Ok(())
    } else {
        Err(format!(
            "the node exited with {}. `veltris doctor` checks the usual causes.",
            status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "a signal".into())
        ))
    }
}

fn cmd_status(ui: &Ui, o: &Options) -> Result<(), String> {
    let paths = Paths::new(&o.home);
    // NOT SET UP AT ALL IS A DIFFERENT CASE FROM NOT STARTED YET, and asking
    // the node about a directory that does not exist produces a refusal about
    // running `veltris-node init --dir ... --wallet-encryption none|passphrase`
    // -- correct, and precisely the command this launcher exists to spare a
    // newcomer from composing. Measured: it was what `veltris status` printed
    // for a home that had never been set up, under the heading "the node could
    // not be read", which reads like a fault rather than a next step.
    if !paths.initialised() {
        print!("{}", render_not_set_up(ui, &paths));
        return Ok(());
    }
    let snap = read_status(&paths);
    print!("{}", render_status(ui, &snap, &paths));
    Ok(())
}

/// What to say about a home that `setup` has never run in.
fn render_not_set_up(ui: &Ui, paths: &Paths) -> String {
    let mut out = String::new();
    out.push_str(&format!("{}\n\n", ui.bold("Veltris — status")));
    out.push_str(&format!("  node       {}\n", ui.yellow("not set up yet")));
    out.push_str(&format!(
        "\n  {}\n",
        ui.dim(&format!(
            "nothing has been created in {}",
            paths.home.display()
        ))
    ));
    out.push_str(&format!(
        "\n  {}\n",
        "Run `veltris setup` to create the folder, the configuration and a wallet."
    ));
    out
}

fn cmd_address(ui: &Ui, o: &Options) -> Result<(), String> {
    let paths = Paths::new(&o.home);
    if !paths.initialised() {
        return Err("not set up yet. Run `veltris setup` first.".into());
    }
    println!("{}", ui.bold("Your receive address\n"));
    // Interactive: an encrypted wallet asks for its passphrase, and the node
    // must do the asking.
    // true: the address IS the output of this command.
    let ok = node_interactive(
        &["address", "--dir", &paths.node_dir.to_string_lossy()],
        true,
    )?;
    if !ok {
        return Err("the node would not print an address.".into());
    }
    println!();
    println!(
        "  {}",
        ui.dim("Testnet coins only. They have no value and do not carry to mainnet.")
    );
    Ok(())
}

fn cmd_doctor(ui: &Ui, o: &Options) -> i32 {
    let paths = Paths::new(&o.home);
    println!("{}", ui.bold("Veltris — environment check\n"));
    let checks = run_doctor(&paths, o.network);
    let mut worst = 0;
    for c in &checks {
        println!("{}", render_check(ui, c));
        if c.level == "FAIL" {
            worst = 2;
        } else if c.level == "WARN" && worst == 0 {
            worst = 1;
        }
    }
    println!();
    match worst {
        0 => println!("  {}", ui.green("everything checks out")),
        1 => println!("  {}", ui.yellow("usable, with warnings above")),
        _ => println!("  {}", ui.red("something above must be fixed first")),
    }
    // A warning is not a failure: exit 0 so a script is not broken by "you have
    // no peers yet", which is true for everybody until M-23 is satisfied.
    if worst == 2 { 1 } else { 0 }
}

// THE LOG-STREAMING MACHINERY IS GONE, NOT SILENCED. This file carried a
// `spawn_log_reader`, a `stop_children`, a `wait_briefly`, a backtrace-noise
// filter and a log-level classifier, from when it ran two children and merged
// their output into one coloured screen. It now runs one child with inherited
// stdio, so the node's output is already on the terminal and none of that code
// has a caller. Keeping it behind `#[allow(dead_code)]` would have made the
// build quiet while leaving five functions that look maintained and are not,
// and the tests over them would have gone on passing while measuring nothing —
// which is the fault this cycle has already found four times in other files.

// =====================================================================
// main
// =====================================================================

fn main() -> std::process::ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let probe_no_color = argv.iter().any(|a| a == "--no-color");
    let ui = Ui {
        color: colors_enabled(probe_no_color),
    };

    let opts = match parse_options(&argv) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{} {e}", ui.red("error:"));
            return std::process::ExitCode::from(2);
        }
    };

    let result = match opts.command.as_str() {
        // Asked for by name, the menu runs whatever stdin is: end of input
        // leaves it immediately, so a pipe cannot spin, and a pipe is the only
        // way to drive it from a test.
        "menu" => run_menu(&ui, &opts),
        // NOT asked for by name. Running `veltris` with nothing is the
        // newcomer's gesture and should reach the menu, but it is also what a
        // script does by accident, and a prompt nobody can answer is worse than
        // a flag list. With no terminal, this stays the old behaviour.
        "" => {
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                run_menu(&ui, &opts)
            } else {
                print!("{}", usage());
                Ok(())
            }
        }
        "setup" => cmd_setup(&ui, &opts),
        "start" => cmd_start(&ui, &opts),
        "stop" => {
            print!("{}", stop_guide(&ui, &Paths::new(&opts.home)));
            Ok(())
        }
        "recover" => {
            print!("{}", recovery_guide(&ui, &Paths::new(&opts.home)));
            Ok(())
        }
        "limits" => {
            print!("{}", limits_guide(&ui));
            Ok(())
        }
        "status" => cmd_status(&ui, &opts),
        "address" => cmd_address(&ui, &opts),
        "backup" => {
            print!("{}", backup_guide(&ui, &Paths::new(&opts.home)));
            Ok(())
        }
        "doctor" => return int_to_exit(cmd_doctor(&ui, &opts)),
        "mine" => {
            print!("{}", mining_guide(&ui));
            Ok(())
        }
        "report" => {
            print!("{}", report_guide(&ui));
            Ok(())
        }
        "version" => {
            println!("veltris {} (launcher)", env!("CARGO_PKG_VERSION"));
            match node_say(&["--version"]) {
                Ok(s) if s.ok => println!("node    {}", s.text.trim()),
                _ => println!("node    not found"),
            }
            Ok(())
        }
        "help" | "--help" | "-h" => {
            print!("{}", usage());
            Ok(())
        }
        other => Err(format!(
            "unknown command {other:?}. `veltris help` lists them."
        )),
    };

    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!();
            eprintln!("{} {e}", ui.red("error:"));
            std::process::ExitCode::FAILURE
        }
    }
}

fn int_to_exit(code: i32) -> std::process::ExitCode {
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}

// =====================================================================
// Tests
// =====================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn ui_plain() -> Ui {
        Ui { color: false }
    }

    /// The real answer, as `observe.rs::status_json` writes it.
    fn real_status(genesis: &str, connections: u64, synchronized: bool) -> String {
        format!(
            "{{\"network\":\"veltris-public-testnet-1\",\"version\":\"0.1.37\",\
             \"genesis\":\"{genesis}\",\"height\":1451,\"tip\":\"0329e0\",\
             \"issuance\":145100000000000,\"mempool_txs\":0,\"peers_configured\":2,\
             \"connections\":{connections},\"uptime_secs\":4210,\"p2p\":\"127.0.0.1:28444\",\
             \"relay\":null,\"synchronized\":{synchronized},\
             \"last_peer_answered_secs\":12,\"header_pulls_answered\":9,\
             \"relay_sessions_completed\":3,\"sample_micros\":41}}"
        )
    }

    const OURS: &str = "005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab";

    #[test]
    fn sq803_only_the_nodes_own_answer_on_our_chain_counts_as_running() {
        // THE REQUIREMENT THIS TEST EXISTS FOR: a different service occupying
        // the configured port must not be represented as a working Veltris
        // node, and must not be represented as connectivity or
        // synchronization. An earlier version of this launcher decided
        // "running" from `TcpListener::bind` failing, which anything at all
        // can cause.
        let verified = judge_answer(200, &real_status(OURS, 3, true), OURS);
        match &verified {
            Liveness::Verified(f) => {
                assert_eq!(f.version, "0.1.37");
                assert_eq!(f.height, 1451);
                assert_eq!(f.connections, 3);
                assert!(f.synchronized);
                assert_eq!(f.last_peer_answered_secs, Some(12));
            }
            other => panic!("the real answer must verify, got {other:?}"),
        }

        // Each of these is something that could plausibly be holding that port
        // on somebody's machine. None of them is a Veltris node.
        let impostors: [(&str, u16, &str); 6] = [
            (
                "an nginx welcome page",
                200,
                "<html><h1>Welcome to nginx!</h1></html>",
            ),
            ("an empty body", 200, ""),
            (
                "some other service's JSON",
                200,
                "{\"status\":\"ok\",\"height\":1451}",
            ),
            // The nastiest one: it contains the right words, in a shape that
            // is not a status. A looser reader would take it.
            (
                "a page that merely mentions the right words",
                200,
                "{\"note\":\"network genesis height uptime_secs synchronized\"}",
            ),
            ("a redirect", 302, "{\"network\":\"x\"}"),
            ("an error page", 500, "internal server error"),
        ];
        for (what, code, body) in impostors {
            match judge_answer(code, body, OURS) {
                Liveness::NotVeltris { .. } => {}
                other => panic!("{what} must not be taken for a node, got {other:?}"),
            }
        }

        // A real Veltris node, answering properly, on a DIFFERENT chain. This
        // is the case where the port is held by something that is genuinely a
        // node, so a "is it Veltris?" check alone would pass it.
        let theirs = "1111111111111111111111111111111111111111111111111111111111111111";
        match judge_answer(200, &real_status(theirs, 5, true), OURS) {
            Liveness::OtherChain { genesis, .. } => assert_eq!(genesis, theirs),
            other => panic!("another chain's node must not count as ours, got {other:?}"),
        }
    }

    #[test]
    fn sq804_a_held_port_is_never_rendered_as_running_or_synchronized() {
        let ui = ui_plain();
        let paths = Paths::new(Path::new("home"));

        // Observe off and the p2p port held: the exact situation the earlier
        // version called "running (listening on port 28444)".
        let held = Snapshot {
            live: Liveness::Unverifiable {
                p2p_port_held: Some(28444),
            },
            network: "veltris-public-testnet-1".into(),
            height: Some(1451),
            mempool: Some(0),
            mining: Some(true),
            ..Default::default()
        };
        let out = render_status(&ui, &held, &paths);
        assert!(out.contains("cannot be verified"), "{out}");
        assert!(
            out.contains("anything can hold a port"),
            "the reason must be stated, not just the verdict: {out}"
        );
        assert!(!out.contains("running"), "{out}");
        // And none of the live figures appear, because none of them was
        // established: they came out of files a dead node left behind.
        for live_only in ["sync ", "peers ", "mempool", "mining"] {
            assert!(
                !out.contains(live_only),
                "{live_only:?} must not be shown without a verified node: {out}"
            );
        }

        // Something else on the port is stronger than "cannot be verified":
        // it is a fault, and it is named as one.
        let impostor = Snapshot {
            live: Liveness::NotVeltris {
                detail: "answered 200, but not with a Veltris node's /status".into(),
            },
            network: "veltris-public-testnet-1".into(),
            ..Default::default()
        };
        let out = render_status(&ui, &impostor, &paths);
        assert!(out.contains("something else is on the port"), "{out}");
        assert!(!out.contains("running"), "{out}");

        // A verified node with zero connections is running but NOT
        // synchronizing, and saying "synchronized" there would be the false
        // reassurance this whole section exists to avoid.
        let lonely = Snapshot {
            live: Liveness::Verified(Box::new(NodeFacts {
                network: "veltris-public-testnet-1".into(),
                version: "0.1.37".into(),
                genesis: OURS.into(),
                height: 1451,
                connections: 0,
                peers_configured: 0,
                uptime_secs: 4210,
                synchronized: true,
                last_peer_answered_secs: None,
            })),
            network: "veltris-public-testnet-1".into(),
            height: Some(1451),
            ..Default::default()
        };
        let out = render_status(&ui, &lonely, &paths);
        assert!(out.contains("running — 0.1.37 up 1h 10m"), "{out}");
        assert!(
            out.contains("not synchronizing — no peer is connected"),
            "a node reporting synchronized=true with no peer is not synchronizing: {out}"
        );
        assert!(!out.contains("synchronized with its peers"), "{out}");
    }

    #[test]
    fn json_fields_are_read_without_being_fooled_by_neighbouring_text() {
        let b = "{\"network\":\"a\",\"height\":7,\"synchronized\":false,\"tip\":\"\"}";
        assert_eq!(json_str(b, "network").as_deref(), Some("a"));
        assert_eq!(json_str(b, "tip").as_deref(), Some(""));
        assert_eq!(json_num(b, "height"), Some(7));
        assert_eq!(json_bool(b, "synchronized"), Some(false));
        // A key that is not there is absent, not defaulted.
        assert_eq!(json_num(b, "connections"), None);
        assert_eq!(json_str(b, "genesis"), None);
        // A number asked for as a string, and the reverse, do not cross over.
        assert_eq!(json_str(b, "height"), None);
        assert_eq!(json_num(b, "network"), None);
    }

    #[test]
    fn uptime_reads_as_a_duration() {
        assert_eq!(uptime(0), "0s");
        assert_eq!(uptime(59), "59s");
        assert_eq!(uptime(600), "10m");
        assert_eq!(uptime(4210), "1h 10m");
        assert_eq!(uptime(200_000), "2d 7h");
    }

    #[test]
    fn networks_are_the_identifiers_the_node_accepts() {
        // THE WHOLE POINT OF THE RE-POINT. The names this launcher used before
        // -- devnet, beta, testnet -- are the retired prototype's namespace and
        // `veltris-node --network` rejects them. These three are the ones
        // `NetworkProfile` knows.
        assert_eq!(Network::PublicTestnet.id(), "veltris-public-testnet-1");
        assert_eq!(Network::Development.id(), "veltris-private-testnet-1");
        assert_eq!(Network::Mainnet.id(), "veltris-mainnet");
        assert_eq!(Network::parse("public"), Some(Network::PublicTestnet));
        assert_eq!(Network::parse("dev"), Some(Network::Development));
        assert_eq!(
            Network::parse("veltris-private-testnet-1"),
            Some(Network::Development)
        );
        // The old names are not silently accepted and mapped to something:
        // `beta` meant a network that does not exist.
        assert_eq!(Network::parse("beta"), None);
    }

    #[test]
    fn mainnet_is_refused_with_a_sentence() {
        let e = refuse_mainnet(Network::Mainnet).unwrap_err();
        assert!(e.contains("not launched"), "{e}");
        assert!(refuse_mainnet(Network::PublicTestnet).is_ok());
        assert!(refuse_mainnet(Network::Development).is_ok());
    }

    /// A LOST `node.toml` MUST NOT READ AS "NO WALLET HERE".
    ///
    /// Setup decides what to say about key material from these two predicates,
    /// and the message it used to print -- "created config and wallet" -- was
    /// wrong precisely when they disagree. Measured against the built bundle:
    /// with `node.toml` removed and `wallet.vwlt` left in place, `init` kept the
    /// wallet and reported the SAME payout address, so the key was never at
    /// risk; only the sentence was. This pins the disagreement the sentence now
    /// depends on, so a future change to either predicate cannot quietly put the
    /// false claim back.
    #[test]
    fn a_wallet_without_a_config_is_still_a_wallet() {
        let home =
            std::env::temp_dir().join(format!("veltris-launcher-wallet-{}", std::process::id()));
        let node = home.join("node");
        std::fs::create_dir_all(&node).unwrap();
        let paths = Paths::new(&home);

        assert!(!paths.initialised(), "a bare directory is not initialised");
        assert!(!paths.wallet_exists(), "and carries no wallet");

        std::fs::write(node.join("wallet.vwlt"), b"not a real wallet").unwrap();
        assert!(
            paths.wallet_exists(),
            "the wallet must be seen without a node.toml beside it"
        );
        assert!(
            !paths.initialised(),
            "and that must NOT make the directory look initialised, or setup \
             would skip init and never create the configuration"
        );

        std::fs::write(node.join("node.toml"), b"# placeholder").unwrap();
        assert!(paths.initialised());
        assert!(paths.wallet_exists());

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn fields_are_split_on_whitespace_not_on_a_column() {
        // The node pads its keys differently per command: `init` writes
        // "network        x" and `status` writes "network    x". A parser that
        // assumed a column would read one of them and not the other.
        let a = Said {
            ok: true,
            text: "network        veltris-public-testnet-1\npayout address pvltr1qxyz\n".into(),
        };
        let b = Said {
            ok: true,
            text: "network    veltris-public-testnet-1\nheight     7\n\
                   wallet     100 confirmed / 100 available (stardust)\n"
                .into(),
        };
        assert_eq!(
            a.field("network").as_deref(),
            Some("veltris-public-testnet-1")
        );
        assert_eq!(
            b.field("network").as_deref(),
            Some("veltris-public-testnet-1")
        );
        assert_eq!(b.field("height").as_deref(), Some("7"));
        assert_eq!(
            b.field("wallet").as_deref(),
            Some("100 confirmed / 100 available (stardust)")
        );
        assert_eq!(b.field("mining"), None);
    }

    #[test]
    fn an_address_is_read_bare_and_a_refusal_is_never_mistaken_for_one() {
        // Measured: `veltris-node address` prints the address and nothing else.
        let real = "tvltr1qqf5e64l2xl5f4vw7034v9gj5dufxxrykukwxygyrwm504e2u80rkv0dj6gq";
        assert_eq!(sole_address(&format!("{real}\n")).as_deref(), Some(real));
        assert_eq!(
            sole_address(&format!("  {real}  \n\n")).as_deref(),
            Some(real)
        );

        // THE CASE THAT MATTERS. A refusal must never be handed back as an
        // address: this is the one output in this program where being wrong
        // costs the user coins instead of a retry.
        assert_eq!(
            sole_address("error: another process holds the wallet in /x (pid 42)"),
            None
        );
        assert_eq!(sole_address(""), None);
        assert_eq!(sole_address("wallet is locked\nsupply a passphrase"), None);
        // Right shape, wrong prefix, and too short to be anything.
        assert_eq!(sole_address("vltr1short"), None);
        assert_eq!(sole_address("bc1qw508d6qejxtdg4y5r3zarvary0c5xw7k"), None);
    }

    #[test]
    fn the_wallet_line_reads_in_coins_and_an_unexpected_shape_is_left_alone() {
        // MEASURED FROM A LIVE NODE: "5640000000000 confirmed / 4650000000000
        // available (stardust)" -- thirteen digits a user has to count to learn
        // they hold 56,400 coins.
        let got = humanise_wallet("5640000000000 confirmed / 4650000000000 available (stardust)");
        assert!(got.contains("56400 VLTR confirmed"), "{got}");
        assert!(got.contains("46500 VLTR spendable"), "{got}");
        // The gap is named, not left as a puzzle: freshly mined coinbase is not
        // yet spendable.
        assert!(got.contains("not yet mature"), "{got}");

        // Equal figures say nothing extra.
        let equal = humanise_wallet("100 confirmed / 100 available (stardust)");
        assert!(!equal.contains("not yet mature"), "{equal}");

        // ANYTHING OF AN UNEXPECTED SHAPE IS PASSED THROUGH UNTOUCHED. A
        // presentation layer that mangles what it does not recognise is worse
        // than one that does nothing.
        for odd in [
            "locked",
            "unavailable: the wallet is encrypted and was not unlocked",
            "1 / 2 / 3",
            "lots confirmed / some available",
        ] {
            assert_eq!(humanise_wallet(odd), odd, "must pass through: {odd}");
        }
        // Available above confirmed is not a shape this understands, so it is
        // shown as the node wrote it rather than reordered into a reassurance.
        assert_eq!(
            humanise_wallet("1 confirmed / 9 available (stardust)"),
            "1 confirmed / 9 available (stardust)"
        );
    }

    #[test]
    fn stardust_renders_as_vltr_with_eight_places() {
        assert_eq!(format_vltr(0), "0 VLTR");
        assert_eq!(format_vltr(100_000_000), "1 VLTR");
        assert_eq!(format_vltr(10_000_000_000), "100 VLTR");
        // Ten blocks of the testnet reward, the figure the mining demonstration
        // produced.
        assert_eq!(format_vltr(100_000_000_000), "1000 VLTR");
        assert_eq!(format_vltr(150_000_000), "1.5 VLTR");
        assert_eq!(format_vltr(1), "0.00000001 VLTR");
    }

    #[test]
    fn status_lines_a_stopped_node_also_prints_are_not_treated_as_liveness() {
        // THIS TEST REPLACES ONE THAT ASSERTED THE WRONG THING AND COULD NOT
        // HAVE KNOWN BETTER. The old version said "`peers` is reported only by
        // a running node", built a Snapshot by hand with that belief baked in,
        // and passed. Running `status` against a directory whose node had just
        // been killed printed peers, connections, mining and uptime exactly the
        // same -- the node's own comment above `print_status_view` says the
        // lines are identical whether a node answered or the files were read --
        // so the screen said "running" with nothing running. A hand-built
        // fixture can only ever confirm the belief that built it.
        let ui = ui_plain();
        let paths = Paths::new(Path::new("somewhere"));

        // Exactly what a stopped directory answers: every live-looking field
        // present, and zero. Measured, not imagined.
        let stopped = Snapshot {
            live: Liveness::NoAnswer,
            network: "veltris-public-testnet-1".into(),
            height: Some(1451),
            issuance: Some(145_100_000_000_000),
            mempool: Some(0),
            mining: Some(false),
            index: "height 1451".into(),
            ..Default::default()
        };
        let out = render_status(&ui, &stopped, &paths);
        assert!(out.contains("not running"), "{out}");
        // Chain figures are file state and stay.
        assert!(out.contains("height     1451"), "{out}");
        assert!(out.contains("index      height 1451"), "{out}");
        // Live-only figures do not: "0 peers" from a stopped node reads as "you
        // have no peers" rather than "nothing is running".
        assert!(!out.contains("peers "), "{out}");
        assert!(!out.contains("mempool"), "{out}");
        assert!(!out.contains("mining"), "{out}");

        // A VERIFIED node: the live figures come from its own answer, and the
        // chain figures still come from the files.
        let running = Snapshot {
            live: Liveness::Verified(Box::new(NodeFacts {
                network: "veltris-public-testnet-1".into(),
                version: "0.1.37".into(),
                genesis: OURS.into(),
                height: 10,
                connections: 0,
                peers_configured: 0,
                uptime_secs: 30,
                synchronized: false,
                last_peer_answered_secs: None,
            })),
            network: "veltris-public-testnet-1".into(),
            height: Some(10),
            issuance: Some(100_000_000_000),
            mempool: Some(0),
            mining: Some(true),
            ..Default::default()
        };
        let out = render_status(&ui, &running, &paths);
        assert!(out.contains("running — 0.1.37 up 30s"), "{out}");
        assert!(out.contains("1000 VLTR"), "{out}");
        assert!(out.contains("mining     on"), "{out}");
        // Having no peers is called out, because for every newcomer it will be
        // true and it is not their mistake.
        assert!(out.contains("nobody to synchronize with"), "{out}");
    }

    #[test]
    fn the_expected_first_refusal_is_explained_and_every_other_one_is_not() {
        let ui = ui_plain();
        let paths = Paths::new(Path::new("home"));

        // What a newcomer meets after `setup`: init made the wallet and the
        // config, `status` is read-only and will not create a chain. Correct,
        // and four paragraphs long.
        let fresh = Snapshot {
            refusal: "error: this command does not change anything, and reporting on the \
                      chain in this data directory would have had to: /x/chain/net does not \
                      exist. Creating it is initialisation, which a read-only command must \
                      not do. Run `veltris-node start` to create the chain"
                .into(),
            ..Default::default()
        };
        assert!(is_not_started_yet(&fresh.refusal));
        let out = render_status(&ui, &fresh, &paths);
        assert!(out.contains("not started yet"), "{out}");
        assert!(out.contains("veltris start"), "{out}");
        assert!(
            !out.contains("initialisation"),
            "the wall of text is the thing being replaced: {out}"
        );

        // ANY OTHER REFUSAL IS STILL SHOWN IN FULL. A front end that
        // paraphrases every refusal will one day paraphrase a real fault into
        // a shrug, so the match is narrow and this pins it.
        for other in [
            "another process holds the wallet in /x (pid 42), and it did not identify itself",
            "error: the chain could not be opened: record CRC mismatch at height 7",
            "unauthorized: this node signs nothing for anyone",
        ] {
            assert!(!is_not_started_yet(other), "must not be swallowed: {other}");
        }
    }

    #[test]
    fn a_refusal_is_shown_as_a_refusal_and_not_as_zeroes() {
        // A status screen that renders "height 0, peers 0" when the node could
        // not be read at all is a screen that lies quietly.
        let ui = ui_plain();
        let paths = Paths::new(Path::new("somewhere"));
        let snap = Snapshot {
            refusal: "another process holds the wallet".into(),
            ..Default::default()
        };
        let out = render_status(&ui, &snap, &paths);
        assert!(out.contains("could not be read"), "{out}");
        assert!(out.contains("another process holds the wallet"), "{out}");
        assert!(!out.contains("height"), "nothing should be reported: {out}");
    }

    #[test]
    fn gpu_mining_is_named_and_refused() {
        let note = gpu_mining_note();
        assert!(note.contains("not available"), "{note}");
        assert!(note.contains("not part of the release"), "{note}");
        // And the guide says so where a user would look for the switch.
        let g = mining_guide(&ui_plain());
        assert!(g.contains("GPU"), "{g}");
        assert!(g.contains("not available"), "{g}");
    }

    #[test]
    fn the_backup_guide_says_there_is_no_seed_phrase() {
        // The single most dangerous wrong belief a user can bring from other
        // coins: that a phrase of words can rebuild this wallet.
        let g = backup_guide(&ui_plain(), &Paths::new(Path::new("home")));
        assert!(g.contains("NO seed phrase"), "{g}");
        assert!(g.contains("only copy"), "{g}");
        assert!(g.contains("verify-backup"), "{g}");
    }

    #[test]
    fn the_report_guide_refuses_to_ask_for_secrets() {
        let g = report_guide(&ui_plain());
        assert!(g.contains("Never include your wallet file"), "{g}");
        assert!(g.contains("doctor"), "{g}");
    }

    #[test]
    fn paths_put_the_node_directory_under_home() {
        let p = Paths::new(Path::new("home"));
        assert_eq!(p.node_dir, Path::new("home").join("node"));
        // And nothing here names a wallet or a config: the node owns those.
        assert!(!p.node_dir.join("wallet.json").exists());
    }

    #[test]
    fn options_default_to_the_public_testnet_and_an_encrypted_wallet() {
        let o = parse_options(&["setup".into()]).unwrap();
        assert_eq!(o.command, "setup");
        assert_eq!(o.network, Network::PublicTestnet);
        assert_eq!(o.encryption, "passphrase");
        assert!(!o.mine);

        let o = parse_options(&[
            "start".into(),
            "--home".into(),
            "/x".into(),
            "--network".into(),
            "dev".into(),
            "--mine".into(),
        ])
        .unwrap();
        assert_eq!(o.home, PathBuf::from("/x"));
        assert_eq!(o.network, Network::Development);
        assert!(o.mine);

        // An unknown network is refused by name rather than defaulted, because
        // defaulting a network is how a fixture ends up on the wrong one.
        let e = parse_options(&["setup".into(), "--network".into(), "beta".into()]).unwrap_err();
        assert!(e.contains("unknown network"), "{e}");
        let e =
            parse_options(&["setup".into(), "--encryption".into(), "maybe".into()]).unwrap_err();
        assert!(e.contains("passphrase"), "{e}");
    }

    #[test]
    fn color_is_opt_in() {
        assert!(!colors_enabled(true));
        let ui = Ui { color: false };
        assert_eq!(ui.red("x"), "x");
        let ui = Ui { color: true };
        assert!(ui.red("x").contains("\x1b["));
    }

    #[test]
    #[test]
    fn the_menu_reaches_every_action_a_participant_needs() {
        // The requirement is a list, so this is a list. Each entry must be
        // reachable by typing one thing, and the screen must say what it does.
        let dir = std::env::temp_dir().join(format!("veltris-menu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::new(&dir);
        let screen = menu_screen(&ui_plain(), &paths);
        for needed in [
            "Set yourself up",
            "Start the node",
            "Start the node and mine",
            "Status",
            "Your wallet address",
            "Stop the node",
            "Check this computer",
            "Mining",
            "Back up your wallet",
            "Something went wrong",
            "What this build cannot do yet",
            "Help",
            "Exit",
        ] {
            assert!(screen.contains(needed), "the menu never offers {needed:?}");
        }
        // Balance is read on the status screen, not a screen of its own, and
        // the menu has to say so or nobody finds it.
        assert!(
            screen.contains("wallet balance"),
            "the menu never says where a balance is read: {screen}"
        );
        // Every key in the table is offered, and nothing is offered twice.
        let mut keys: Vec<&str> = MENU.iter().map(|e| e.key).collect();
        let before = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(before, keys.len(), "two menu entries share a key");
        // An unconfigured home points at the one action that works.
        assert!(
            screen.contains("Not set up yet"),
            "a home with no config should say so: {screen}"
        );
        // And it never claims a node is running in a directory that has none.
        assert!(!screen.contains("Node running"), "{screen}");
    }

    #[test]
    fn the_menu_says_what_is_unavailable_without_being_asked() {
        // "Do not present an incomplete capability as functional." The refusal
        // has to be on the first screen, not only behind the entry that
        // explains it -- somebody who never chooses 11 must still learn this.
        let dir = std::env::temp_dir().join(format!("veltris-menu-u-{}", std::process::id()));
        let paths = Paths::new(&dir);
        let screen = menu_screen(&ui_plain(), &paths);
        assert!(
            screen.contains("cannot send transactions"),
            "the menu must say so up front: {screen}"
        );
        assert!(
            screen.to_lowercase().contains("no value"),
            "the menu must say the coins are not money: {screen}"
        );

        let limits = limits_guide(&ui_plain());
        for needed in [
            "You cannot send transactions.",
            "Participant transaction signing is not available",
            "GPU mining",
            "Mainnet",
            "no seed phrase",
        ] {
            assert!(
                limits.to_lowercase().contains(&needed.to_lowercase()),
                "the limits page never mentions {needed:?}"
            );
        }
    }

    #[test]
    fn stopping_is_explained_and_never_done_by_force() {
        // The launcher must not grow a kill path. If this test ever has to
        // change, that is the change it is here to catch.
        let dir = std::env::temp_dir().join(format!("veltris-menu-s-{}", std::process::id()));
        let paths = Paths::new(&dir);
        let guide = stop_guide(&ui_plain(), &paths);
        assert!(guide.contains("Ctrl-C"), "{guide}");
        assert!(
            guide.contains("will not kill it"),
            "the guide must say why it refuses: {guide}"
        );
        // A directory with no node must not be called running.
        assert!(!guide.contains("A node is running."), "{guide}");

        let recover = recovery_guide(&ui_plain(), &paths);
        assert!(recover.contains("doctor"), "{recover}");
        assert!(
            recover.contains("no seed phrase"),
            "recovery must not imply a seed phrase exists: {recover}"
        );
        assert!(
            recover.contains("keeps it"),
            "recovery must say setup does not overwrite a wallet: {recover}"
        );
    }

    #[test]
    fn no_arguments_opens_the_menu_and_every_menu_command_is_documented() {
        // The newcomer's gesture -- run it with nothing -- must not land on a
        // flag list. `menu` itself decides whether a terminal is there.
        let o = parse_options(&[]).expect("no arguments parses");
        assert_eq!(o.command, "", "no command given is not the command `menu`");
        // And an option with no command is still no command, not a command
        // called `--home`.
        let o = parse_options(&["--home".into(), "D:\\veltris".into()]).expect("parses");
        assert_eq!(o.command, "");
        assert_eq!(o.home, PathBuf::from("D:\\veltris"));
        // `--help` and `--version` are the one pair of flags that are commands.
        assert_eq!(parse_options(&["--help".into()]).unwrap().command, "help");
        assert_eq!(
            parse_options(&["--version".into()]).unwrap().command,
            "version"
        );

        // Anything the menu or the usage text names has to be a command main
        // actually dispatches, or the help lies.
        let help = usage();
        for cmd in [
            "menu", "setup", "start", "stop", "status", "address", "backup", "doctor", "mine",
            "recover", "limits", "report", "version", "help",
        ] {
            assert!(help.contains(cmd), "usage never lists {cmd:?}");
            let parsed = parse_options(&[cmd.to_string()]).expect("parses");
            assert_eq!(parsed.command, cmd);
        }
    }

    #[test]
    fn usage_names_the_node_and_disclaims_holding_keys() {
        let u = usage();
        assert!(u.contains("veltris-node"), "{u}");
        assert!(u.contains("holds no wallet"), "{u}");
        for c in [
            "setup", "start", "status", "address", "backup", "doctor", "report",
        ] {
            assert!(u.contains(c), "usage should list {c}: {u}");
        }
    }
}
