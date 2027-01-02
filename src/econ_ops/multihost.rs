//! The multi-host validation harness (Phase 126, milestone 5).
//!
//! Drives a fleet of Veltris nodes described by an **inventory** and records
//! what happened, in a form a person can read and a script can diff.
//!
//! # How it reaches a node
//!
//! Through the read-only operator surface that milestone 2 built: `/health`,
//! `/status`, `/metrics` over HTTP. That is the whole mechanism, and choosing it
//! settles several questions at once.
//!
//! * **One host and twenty hosts are the same code.** A local node and a node
//!   across a tunnel differ only in the URL.
//! * **No protocol change.** The p2p transports are untouched; nothing here
//!   speaks them. That matters because a node rejects an unknown frame magic and
//!   scores the sender for it, so a harness that invented a probe message would
//!   get itself banned.
//! * **Nothing here can spend or stop anything.** The surface it reads has no
//!   wallet and no controls, so pointing this at production infrastructure is
//!   safe by construction rather than by care.
//!
//! # Two kinds of host, and why the difference is visible in the output
//!
//! A host the harness **started** can be stopped, restarted, and sampled for
//! memory and CPU. A host it merely **attached to** — anything remote, or a node
//! somebody else launched — can only be read.
//!
//! Rather than hide that, every record carries it. Scenarios that need process
//! control are recorded as `Skipped` with the reason when no host offers it, and
//! resource fields are `null` rather than `0`. The rule from [`super`] applies
//! without exception: **a measurement that could not be taken is `None`, not
//! zero**, because a report claiming 0 MB for a node it could not see is worse
//! than one that admits it did not look.
//!
//! # Three states, not two
//!
//! **Unreachable** and **unhealthy** are separate conditions everywhere: in
//! [`HostState`], in two separate scenarios, in the JSON, in the CSV, and in the
//! text table. The node has both states — one whose lock is poisoned answers its
//! operator surface with `503 {"status":"unavailable"}`, so the port is open, the
//! process is alive, and there is nothing to read — and an operator sent to look
//! at a firewall for that would be looking in the wrong place entirely.
//!
//! The difference is also load-bearing in two places where it changes behaviour
//! rather than wording: `--start-local` skips any host that **answered**, because
//! a live unhealthy process still holds its data-directory lock; and
//! `restart-recovery` waits for a host to become **readable**, because answering
//! is not recovering.
//!
//! # What this milestone actually executed
//!
//! One host. There was one machine available and it runs Windows, so every
//! scenario below ran against nodes on `127.0.0.1`. The harness is built for
//! more and has not met more. [`Run::host_summary`] states the host count in
//! every report it writes, so a run against one machine can never be mistaken
//! for a run across a network.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::OpsError;
use super::resources::{cpu_micros_of, rss_bytes_of, sampling_source, sampling_supported};
// The ports a node takes when its configuration does not say: what a bare seed
// entry is completed with (`ServiceSettings::default`).
use crate::econ_node::testnet::{DEFAULT_P2P_PORT, DEFAULT_RELAY_PORT};

/// The schema version of the JSON and CSV this module writes.
///
/// Bumped when a field changes meaning or disappears, never when one is added.
/// A regression comparison across releases needs to know whether two reports are
/// commensurable, and "look at the git log" is not an answer a script can use.
///
/// **2** (Phase 127 M4 preparation, G2): `all_loopback` is decided from where
/// each node's peers reach it — its `p2p` address — rather than from the URL the
/// harness reads it through. Under schema 1 a fleet read through SSH tunnels
/// reported `all_loopback: true` however far apart its nodes were.
pub const REPORT_SCHEMA: u32 = 2;

/// What a host is for. Affects which scenarios apply to it, and nothing else.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// A published address other nodes are told about.
    Seed,
    /// Runs the built-in miner.
    Miner,
    /// Follows the chain and relays.
    Follower,
    /// A node with a hot key that hands out coins.
    Faucet,
    /// A node joining the network, started by someone else and observed by
    /// `clean-join` as **secondary** evidence only: the harness cannot know what
    /// its data directory held before it started.
    Joiner,
}

impl Role {
    /// The spelling the inventory uses.
    pub fn name(self) -> &'static str {
        match self {
            Role::Seed => "seed",
            Role::Miner => "miner",
            Role::Follower => "follower",
            Role::Faucet => "faucet",
            Role::Joiner => "joiner",
        }
    }
}

/// One node in the fleet.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    /// A short name, unique in the inventory. Appears in every record.
    pub name: String,
    /// What it is for.
    pub role: Role,
    /// Where its operator surface answers, e.g. `http://127.0.0.1:28446`.
    ///
    /// This is the only field the harness strictly needs: everything it measures
    /// comes from here.
    pub observe: String,
    /// Its header+body address, as peers dial it. Recorded, not contacted.
    #[serde(default)]
    pub p2p: Option<String>,
    /// Its relay address. Recorded, not contacted.
    #[serde(default)]
    pub relay: Option<String>,
    /// Its data directory, when it is on **this** machine.
    ///
    /// With a directory the harness can start it, stop it, and sample its memory
    /// and CPU. Without one — and without [`Host::control`] — it is read-only,
    /// and every scenario that needs more says so.
    #[serde(default)]
    pub dir: Option<PathBuf>,
    /// How to stop and start it when it runs somewhere else, under systemd.
    ///
    /// Acted on only when the operator passes `--allow-control`; without that the
    /// host is as read-only as one with no control at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<Control>,
    /// Stop and start commands set **in code**, never read from an inventory.
    ///
    /// An inventory can only say "SSH to this host and use systemd on this unit"
    /// ([`Control`]); it cannot name a program. This exists so tests can drive a
    /// local node through exactly the path a remote one takes.
    #[serde(skip)]
    pub local_commands: Option<ControlCommands>,
    /// Its faucet's front door, e.g. `http://127.0.0.1:38450`, on a host with
    /// role `faucet`. Used only by the opt-in `tx-relay` scenario, which asks it
    /// for exactly one payout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faucet: Option<String>,
}

/// How the harness stops and starts a node it did not launch: SSH to the host,
/// then systemd on one unit.
///
/// This is the only form an inventory can express, on purpose. The argv is fixed
/// here and the inventory supplies three values, each validated to a character
/// set that cannot carry an option or a shell word — `ssh` hands the remote part
/// to the remote user's shell as one string, so the unit name is exactly what
/// keeps that string from being anything but `sudo -n systemctl <verb> <unit>`.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    /// `[login@]host`, as `ssh` takes it.
    pub ssh: String,
    /// The systemd unit to stop and start.
    #[serde(default = "default_unit")]
    pub unit: String,
    /// The SSH port, when it is not 22.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

fn default_unit() -> String {
    "veltris-node".to_string()
}

impl Control {
    /// The argv that stops the node.
    pub fn stop_argv(&self) -> Vec<String> {
        self.argv("stop")
    }

    /// The argv that starts the node.
    pub fn start_argv(&self) -> Vec<String> {
        self.argv("start")
    }

    /// `BatchMode=yes` and `sudo -n` so that nothing can ever stop to ask for a
    /// password: a missing key or sudo rule fails at once, in ssh's or sudo's own
    /// words, instead of hanging the run until its timeout.
    fn argv(&self, verb: &str) -> Vec<String> {
        let mut v: Vec<String> = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        if let Some(port) = self.port {
            v.push("-p".to_string());
            v.push(port.to_string());
        }
        v.push(self.ssh.clone());
        for s in ["sudo", "-n", "systemctl", verb, self.unit.as_str()] {
            v.push(s.to_string());
        }
        v
    }

    fn validate(&self) -> Result<(), String> {
        validate_ssh_target(&self.ssh)?;
        validate_unit(&self.unit)?;
        if self.port == Some(0) {
            return Err("control.port must not be 0".to_string());
        }
        Ok(())
    }
}

/// `http://host:port` reduced to the `host:port` a socket needs.
fn url_endpoint(url: &str) -> Result<String, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("must start with http:// — got `{url}`"))?;
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() || !rest.contains(':') {
        return Err(format!("must be http://host:port — got `{url}`"));
    }
    Ok(rest.to_string())
}

/// Explicit stop and start argv. See [`Host::local_commands`].
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ControlCommands {
    /// Run to stop the node.
    pub stop: Vec<String>,
    /// Run to start it again.
    pub start: Vec<String>,
}

/// `[login@]host`: a user of `[A-Za-z0-9_.-]`, a host of `[A-Za-z0-9.:-]`, and
/// neither starting with `-` — a leading dash is how a destination becomes an
/// ssh option (`-oProxyCommand=…`).
fn validate_ssh_target(target: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("control.ssh `{target}` {why}"));
    if target.is_empty() {
        return bad("is empty");
    }
    let (user, host) = match target.split_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, target),
    };
    if let Some(u) = user {
        if u.is_empty() {
            return bad("has an empty user before `@`");
        }
        if u.starts_with('-') {
            return bad("starts with `-`");
        }
        if !u
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        {
            return bad("has a user outside [A-Za-z0-9_.-]");
        }
    }
    if host.is_empty() {
        return bad("has no host");
    }
    if host.starts_with('-') {
        return bad("starts with `-`");
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-'))
    {
        return bad("has a host outside [A-Za-z0-9.:-]");
    }
    Ok(())
}

/// A systemd unit name of `[A-Za-z0-9@._-]`, not starting with `-`.
fn validate_unit(unit: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("control.unit `{unit}` {why}"));
    if unit.is_empty() {
        return bad("is empty");
    }
    if unit.len() > 256 {
        return bad("is longer than 256 characters");
    }
    if unit.starts_with('-') {
        return bad("starts with `-`");
    }
    if !unit
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-'))
    {
        return bad("has a character outside [A-Za-z0-9@._-]");
    }
    Ok(())
}

impl Host {
    /// Whether this harness can stop and start this host at all — locally from
    /// its `dir`, or remotely through [`Host::control`]. Remote control is still
    /// only *used* with `--allow-control`.
    pub fn controllable(&self) -> bool {
        self.dir.is_some() || self.remote_controllable()
    }

    /// Whether it is stopped and started by commands rather than as a child.
    pub fn remote_controllable(&self) -> bool {
        self.control.is_some() || self.local_commands.is_some()
    }

    /// The stop and start argv for a remotely controlled host.
    fn commands(&self) -> Option<ControlCommands> {
        if let Some(c) = &self.local_commands {
            return Some(c.clone());
        }
        self.control.as_ref().map(|c| ControlCommands {
            stop: c.stop_argv(),
            start: c.start_argv(),
        })
    }

    /// `http://host:port` reduced to the `host:port` a socket needs.
    fn endpoint(&self) -> Result<String, String> {
        url_endpoint(&self.observe).map_err(|e| format!("`observe` {e}"))
    }
}

/// How long the harness waits for things.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deadlines {
    /// Per-probe socket timeout.
    pub probe_secs: u64,
    /// How long a fleet may take to agree on one tip.
    pub converge_secs: u64,
    /// How long a restarted node may take to answer again.
    pub restart_secs: u64,
    /// How long the chain is watched for a new block.
    pub progress_secs: u64,
    /// How long one remote stop or start command may run before it is killed.
    #[serde(default = "default_control_secs")]
    pub control_secs: u64,
    /// How long `tx-relay` waits for the origin to be seen holding its
    /// transaction, and then — a fresh window, once it does — for the receivers.
    #[serde(default = "default_relay_secs")]
    pub relay_secs: u64,
    /// How long `clean-join` waits for a clean node to catch up.
    #[serde(default = "default_join_secs")]
    pub join_secs: u64,
}

fn default_join_secs() -> u64 {
    300
}

fn default_control_secs() -> u64 {
    60
}

fn default_relay_secs() -> u64 {
    60
}

impl Default for Deadlines {
    fn default() -> Deadlines {
        Deadlines {
            probe_secs: 5,
            converge_secs: 120,
            restart_secs: 60,
            progress_secs: 90,
            control_secs: default_control_secs(),
            relay_secs: default_relay_secs(),
            join_secs: default_join_secs(),
        }
    }
}

/// The fleet, as an operator describes it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    /// The network every host must report. A host on another network is a
    /// failure, not a curiosity — see [`Scenario::Identity`].
    pub network: String,
    /// How long to wait for things.
    #[serde(default)]
    pub deadlines: Deadlines,
    /// The hosts, in the order they are reported.
    #[serde(rename = "host")]
    pub hosts: Vec<Host>,
    /// The clean node `clean-join` starts, when the inventory asks for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<JoinSpec>,
}

/// What `clean-join` needs to start a clean node of its own: the one host it
/// may synchronize from, and how far ahead of genesis the network must be.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinSpec {
    /// The inventory host whose `p2p` address is the clean node's only peer.
    pub peer: String,
    /// The lowest established height at which a join means anything. At least
    /// 1: a network still at genesis gives a clean node nothing to catch up to,
    /// and "agreeing" there proves nothing.
    #[serde(default = "default_min_height")]
    pub min_height: u64,
    /// Where the clean node's new directory is created. The system temporary
    /// directory when absent. The directory is kept after the run, as evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,
}

fn default_min_height() -> u64 {
    1
}

impl Inventory {
    /// Reject an inventory the harness cannot act on.
    pub fn validate(&self) -> Result<(), String> {
        if self.hosts.is_empty() {
            return Err("the inventory lists no hosts".to_string());
        }
        let mut seen: Vec<&str> = Vec::new();
        for h in &self.hosts {
            if h.name.trim().is_empty() {
                return Err("a host has an empty name".to_string());
            }
            if seen.contains(&h.name.as_str()) {
                return Err(format!("two hosts are both named `{}`", h.name));
            }
            seen.push(&h.name);
            h.endpoint()?;
            if h.dir.is_some() && h.remote_controllable() {
                return Err(format!(
                    "`{}` has both `dir` and `control`: a host is either started here or \
                     controlled remotely, not both",
                    h.name
                ));
            }
            if let Some(c) = &h.control {
                c.validate().map_err(|e| format!("`{}`: {e}", h.name))?;
            }
            if let Some(f) = &h.faucet {
                url_endpoint(f).map_err(|e| format!("`{}`: faucet {e}", h.name))?;
            }
            if let Some(c) = &h.local_commands
                && (c.stop.is_empty() || c.start.is_empty())
            {
                return Err(format!("`{}` has an empty stop or start command", h.name));
            }
        }
        if self.deadlines.probe_secs == 0 {
            return Err("deadlines.probe_secs must be at least 1".to_string());
        }
        if self.deadlines.control_secs == 0 {
            return Err("deadlines.control_secs must be at least 1".to_string());
        }
        if let Some(j) = &self.join {
            let peer = self
                .hosts
                .iter()
                .find(|h| h.name == j.peer)
                .ok_or_else(|| format!("join.peer `{}` is not a host in this inventory", j.peer))?;
            if peer.role == Role::Joiner {
                return Err(format!("join.peer `{}` is itself a joiner", j.peer));
            }
            if peer.p2p.as_deref().is_none_or(|p| p.trim().is_empty()) {
                return Err(format!(
                    "join.peer `{}` has no `p2p` address for the clean node to dial",
                    j.peer
                ));
            }
            if j.min_height == 0 {
                return Err(
                    "join.min_height must be at least 1: agreeing at genesis proves nothing"
                        .to_string(),
                );
            }
        }
        Ok(())
    }

    /// Parse from TOML, validating.
    pub fn from_toml(text: &str) -> Result<Inventory, String> {
        let inv: Inventory = toml::from_str(text).map_err(|e| e.to_string())?;
        inv.validate()?;
        Ok(inv)
    }

    /// Render as TOML.
    pub fn to_toml(&self) -> Result<String, String> {
        toml::to_string_pretty(self).map_err(|e| e.to_string())
    }

    /// Read from a file.
    pub fn load(path: &Path) -> Result<Inventory, OpsError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| OpsError::Fleet(format!("could not read {}: {e}", path.display())))?;
        Inventory::from_toml(&text).map_err(OpsError::Fleet)
    }

    /// Write to a file.
    pub fn save(&self, path: &Path) -> Result<(), OpsError> {
        let text = self.to_toml().map_err(OpsError::Fleet)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(path, text)
            .map_err(|e| OpsError::Fleet(format!("could not write {}: {e}", path.display())))
    }

    /// How many hosts this harness can control.
    pub fn controllable(&self) -> usize {
        self.hosts.iter().filter(|h| h.controllable()).count()
    }
}

// ---- scope: where the nodes are, as their peers see them ------------------

/// What kind of address a host's peers reach it at.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AddrClass {
    /// This machine: `127.0.0.0/8`, `::1`, `localhost`.
    Loopback,
    /// A private network: RFC 1918, link-local, IPv6 unique- or link-local.
    Private,
    /// Anything else that resolved.
    Public,
    /// `0.0.0.0` or `::` — a bind, not an address anyone can dial.
    Unusable,
    /// Did not resolve, or not within the deadline. Never counted as remote:
    /// an address the harness could not look up is not evidence of anything.
    Unresolved,
}

impl AddrClass {
    /// The spelling used in JSON and text.
    pub fn name(self) -> &'static str {
        match self {
            AddrClass::Loopback => "loopback",
            AddrClass::Private => "private",
            AddrClass::Public => "public",
            AddrClass::Unusable => "unusable",
            AddrClass::Unresolved => "unresolved",
        }
    }
}

/// Which address a host's place in the scope was decided from.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScopeBasis {
    /// Its `p2p` address: where its peers dial it. The one that matters.
    P2p,
    /// Its operator surface, because the inventory gave no `p2p`. Weaker: a
    /// surface can be a tunnel and says nothing about where the node runs.
    Observe,
}

/// One host's place in the scope.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct HostScope {
    /// Which host.
    pub host: String,
    /// Which address this was decided from.
    pub basis: ScopeBasis,
    /// That address, as the inventory wrote it.
    pub address: String,
    /// What it resolved to. Empty when it did not.
    pub resolved: Vec<String>,
    /// What kind of address it is.
    pub class: AddrClass,
    /// Whether its operator surface is on loopback while its `p2p` is not — it
    /// is being read through a local tunnel or proxy.
    pub observe_tunnelled: bool,
}

/// Where the fleet's nodes are, as their peers see them.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Scope {
    /// One record per host, in inventory order.
    pub hosts: Vec<HostScope>,
    /// Distinct IP addresses among the hosts that resolved to a usable one. Two
    /// hosts on one IP with different ports are one machine, not two.
    pub distinct_addresses: usize,
    /// Hosts on loopback.
    pub loopback_hosts: usize,
    /// Hosts whose address did not resolve.
    pub unresolved_hosts: usize,
    /// Hosts whose address is `0.0.0.0` or `::`.
    pub unusable_hosts: usize,
    /// Hosts read through a local tunnel or proxy.
    pub observe_tunnelled: usize,
    /// Things about the scope worth knowing that are not failures.
    pub warnings: Vec<String>,
}

impl Scope {
    /// Whether every host is on this machine: the run proved nothing about
    /// crossing a network.
    pub fn all_loopback(&self) -> bool {
        !self.hosts.is_empty() && self.hosts.iter().all(|h| h.class == AddrClass::Loopback)
    }

    /// Hosts that share an IP with an earlier host.
    fn shared(&self) -> usize {
        let usable = self
            .hosts
            .iter()
            .filter(|h| !matches!(h.class, AddrClass::Unresolved | AddrClass::Unusable))
            .count();
        usable.saturating_sub(self.distinct_addresses)
    }
}

/// How names are turned into addresses. Replaceable so that tests need no
/// network and can make a lookup slow on purpose.
pub type Resolver = std::sync::Arc<dyn Fn(&str) -> std::io::Result<Vec<IpAddr>> + Send + Sync>;

/// The system resolver.
pub fn system_resolver() -> Resolver {
    std::sync::Arc::new(|host_port: &str| {
        use std::net::ToSocketAddrs;
        Ok(host_port.to_socket_addrs()?.map(|a| a.ip()).collect())
    })
}

/// `host:port`, `[v6]:port`, a bare IP, or a bare name, to addresses.
///
/// A literal IP is never looked up. A name is, on its own thread, and a lookup
/// that has not answered within `timeout` is abandoned as unresolved rather than
/// allowed to hold the run: a slow DNS server is not a reason to stop measuring.
fn resolve_with(address: &str, timeout: Duration, resolver: &Resolver) -> Option<Vec<IpAddr>> {
    if let Ok(sa) = address.parse::<std::net::SocketAddr>() {
        return Some(vec![sa.ip()]);
    }
    if let Ok(ip) = address
        .trim_matches(|c| c == '[' || c == ']')
        .parse::<IpAddr>()
    {
        return Some(vec![ip]);
    }
    // A name. `to_socket_addrs` needs a port; one that is absent does not
    // change where a name points.
    let has_port = address
        .rsplit_once(':')
        .is_some_and(|(_, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let query = if has_port {
        address.to_string()
    } else {
        format!("{address}:0")
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let resolver = resolver.clone();
    std::thread::spawn(move || {
        let _ = tx.send(resolver(&query));
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(ips)) if !ips.is_empty() => Some(ips),
        _ => None,
    }
}

/// One IP's class.
fn classify_ip(ip: IpAddr) -> AddrClass {
    if ip.is_unspecified() {
        return AddrClass::Unusable;
    }
    if ip.is_loopback() {
        return AddrClass::Loopback;
    }
    let private = match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
    };
    if private {
        AddrClass::Private
    } else {
        AddrClass::Public
    }
}

/// A host's class from all the addresses its name resolved to: loopback only
/// if every one is, public if any is, private otherwise.
fn classify(ips: &[IpAddr]) -> AddrClass {
    let classes: Vec<AddrClass> = ips.iter().map(|ip| classify_ip(*ip)).collect();
    if classes.is_empty() {
        AddrClass::Unresolved
    } else if classes.iter().all(|c| *c == AddrClass::Unusable) {
        AddrClass::Unusable
    } else if classes.iter().all(|c| *c == AddrClass::Loopback) {
        AddrClass::Loopback
    } else if classes.contains(&AddrClass::Public) {
        AddrClass::Public
    } else {
        AddrClass::Private
    }
}

/// Where each node is, decided from its `p2p` address, or its surface without one.
pub fn compute_scope(inventory: &Inventory, timeout: Duration, resolver: &Resolver) -> Scope {
    let mut scope = Scope::default();
    let mut seen: Vec<IpAddr> = Vec::new();
    for h in &inventory.hosts {
        let observe = h.endpoint().unwrap_or_default();
        let (basis, address) = match &h.p2p {
            Some(p) if !p.trim().is_empty() => (ScopeBasis::P2p, p.trim().to_string()),
            _ => (ScopeBasis::Observe, observe.clone()),
        };
        let ips = resolve_with(&address, timeout, resolver);
        let class = ips
            .as_deref()
            .map(classify)
            .unwrap_or(AddrClass::Unresolved);
        let observe_loopback = resolve_with(&observe, timeout, resolver)
            .is_some_and(|ips| classify(&ips) == AddrClass::Loopback);
        let observe_tunnelled =
            basis == ScopeBasis::P2p && observe_loopback && class != AddrClass::Loopback;
        match class {
            AddrClass::Loopback => scope.loopback_hosts += 1,
            AddrClass::Unresolved => {
                scope.unresolved_hosts += 1;
                scope.warnings.push(format!(
                    "{}: `{address}` did not resolve within {}s, so it is not counted as \
                     crossing a network",
                    h.name,
                    timeout.as_secs()
                ));
            }
            AddrClass::Unusable => {
                scope.unusable_hosts += 1;
                scope.warnings.push(format!(
                    "{}: `{address}` is a bind address, not one a peer can dial",
                    h.name
                ));
            }
            _ => {}
        }
        if basis == ScopeBasis::Observe {
            scope.warnings.push(format!(
                "{}: no `p2p` in the inventory, so its place was judged from its operator \
                 surface, which may be a tunnel and says nothing about where the node runs",
                h.name
            ));
        }
        if observe_tunnelled {
            scope.observe_tunnelled += 1;
        }
        let resolved = ips.clone().unwrap_or_default();
        if !matches!(class, AddrClass::Unresolved | AddrClass::Unusable) {
            // A host with several addresses counts once, by its first.
            if let Some(first) = resolved.first()
                && !seen.contains(first)
            {
                seen.push(*first);
            }
        }
        scope.hosts.push(HostScope {
            host: h.name.clone(),
            basis,
            address,
            resolved: resolved.iter().map(|ip| ip.to_string()).collect(),
            class,
            observe_tunnelled,
        });
    }
    scope.distinct_addresses = seen.len();
    scope
}

/// Whether a host could be reached, and whether it was fit to be read.
///
/// Three states rather than two, because the node itself has three. A node whose
/// state lock is poisoned answers its operator surface with `503` and
/// `{"status":"unavailable"}` — the process is alive, the port is open, the TCP
/// connection succeeds, and there is still nothing to read. Folding that into
/// "unreachable" would send an operator to look at a firewall for a problem that
/// is entirely inside the node, which is the most expensive kind of wrong answer
/// a monitoring tool can give.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostState {
    /// Answered `/status`, and the answer was a node status.
    Up,
    /// **Answered, and is not fit to be read.** Either the node reported itself
    /// unavailable, or what came back was not a node status. Communication
    /// worked; the node did not.
    Unhealthy,
    /// **Did not answer at all.** Nothing was reached: no route, no listener, no
    /// response, or a response from something that is not this surface.
    Unreachable,
}

impl HostState {
    /// The spelling used in JSON, CSV, and the text table.
    pub fn name(self) -> &'static str {
        match self {
            HostState::Up => "up",
            HostState::Unhealthy => "unhealthy",
            HostState::Unreachable => "unreachable",
        }
    }

    /// Whether the harness got an answer. True for an unhealthy host: it
    /// answered, and the answer was bad news.
    pub fn answered(self) -> bool {
        !matches!(self, HostState::Unreachable)
    }

    /// Whether the reading can be used for anything — a height, a tip, a version.
    ///
    /// This, not [`answered`](HostState::answered), is what every downstream
    /// scenario filters on: an unhealthy host contributes no numbers, and letting
    /// it into a convergence comparison would compare against `None`.
    pub fn usable(self) -> bool {
        matches!(self, HostState::Up)
    }
}

/// One reading of one host, at one moment.
///
/// Every numeric field is `Option` for the same reason: a host that did not
/// answer has no height, and reporting `0` would make an unreachable node
/// indistinguishable from a node at genesis.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct HostReading {
    /// Which host.
    pub host: String,
    /// Its role, so a report can be read without the inventory beside it.
    pub role: Role,
    /// Reached and readable, reached and unfit, or not reached.
    pub state: HostState,
    /// Milliseconds the probe took, including connect.
    pub probe_ms: u64,
    /// The build the node reports.
    pub version: Option<String>,
    /// The network it reports.
    pub network: Option<String>,
    /// Its genesis hash, hex.
    pub genesis: Option<String>,
    /// Active economic height.
    pub height: Option<u64>,
    /// Active tip, hex.
    pub tip: Option<String>,
    /// Coins issued, in Stardust.
    pub issuance: Option<u64>,
    /// Transactions in its mempool.
    pub mempool_txs: Option<u64>,
    /// Peers named in its configuration.
    pub peers_configured: Option<u64>,
    /// Inbound peer connections it is holding open.
    pub connections: Option<u64>,
    /// Relay sessions it has COMPLETED with its relay peers, from its own
    /// `/status`.
    ///
    /// This is the signal `connections` is not. A relay session counts only when
    /// the connect, the inventory request and every `tx_rpc` round-trip
    /// completed, so `0` means this node has never once finished talking to a
    /// relay peer — and a node whose last session FAILED is then skipped
    /// silently for `PEER_COOLDOWN`, neither dialling nor logging. Run
    /// 51988259720 failed with exactly that state and nothing printed it, which
    /// is why it took four cycles: the number was already in `/status` and no
    /// report read it.
    #[serde(default)]
    pub relay_sessions: Option<u64>,
    /// Seconds it has been up.
    pub uptime_secs: Option<u64>,
    /// Where the node says its p2p listener is bound, from its own `/status`.
    #[serde(default)]
    pub p2p_listen: Option<String>,
    /// Working set, bytes. `None` unless this harness started the process.
    pub rss_bytes: Option<u64>,
    /// CPU time consumed, microseconds. `None` unless this harness started it.
    pub cpu_micros: Option<u64>,
    /// Why the reading is incomplete, when it is.
    pub error: Option<String>,
}

impl HostReading {
    /// Whether this reading can be used for a height, a tip, or a version.
    pub fn usable(&self) -> bool {
        self.state.usable()
    }

    /// Whether the host answered at all, healthy or not.
    pub fn answered(&self) -> bool {
        self.state.answered()
    }

    /// A reading with no numbers in it, because none were taken.
    ///
    /// One constructor for both bad outcomes, so it is impossible to add a state
    /// that accidentally reports a zero: there is exactly one place that decides
    /// what an unread field looks like.
    fn blank(host: &Host, state: HostState, probe_ms: u64, error: String) -> HostReading {
        HostReading {
            host: host.name.clone(),
            role: host.role,
            state,
            probe_ms,
            version: None,
            network: None,
            genesis: None,
            height: None,
            tip: None,
            issuance: None,
            mempool_txs: None,
            peers_configured: None,
            connections: None,
            relay_sessions: None,
            uptime_secs: None,
            p2p_listen: None,
            rss_bytes: None,
            cpu_micros: None,
            error: Some(error),
        }
    }

    /// Nothing was reached.
    fn unreachable(host: &Host, probe_ms: u64, error: String) -> HostReading {
        HostReading::blank(host, HostState::Unreachable, probe_ms, error)
    }

    /// Something answered, and it is not a node worth reading.
    fn unhealthy(host: &Host, probe_ms: u64, error: String) -> HostReading {
        HostReading::blank(host, HostState::Unhealthy, probe_ms, error)
    }
}

/// What a scenario concluded.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// It held.
    Pass,
    /// It did not.
    Fail,
    /// It could not run here, and the record says why.
    ///
    /// Deliberately distinct from `Pass`. The module's honesty rules make an
    /// un-runnable *check* a failure; a scenario that needs a capability this
    /// fleet does not have — process control, a second miner — is a different
    /// thing, and collapsing the two would either hide gaps or invent failures.
    Skipped,
}

impl Outcome {
    /// A fixed-width label for the text report.
    pub fn label(self) -> &'static str {
        match self {
            Outcome::Pass => "PASS",
            Outcome::Fail => "FAIL",
            Outcome::Skipped => "SKIP",
        }
    }
}

/// Which scenarios exist.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scenario {
    /// Every host answers its operator surface at all.
    Reachability,
    /// Every host that answered is fit to be read.
    Health,
    /// Every host reports the same network and genesis.
    Identity,
    /// Every host is running the same build.
    BuildUniformity,
    /// Every host has at least one peer configured.
    PeerTopology,
    /// Every host agrees on one height and tip, within the deadline.
    Convergence,
    /// The chain advances while watched.
    ChainProgress,
    /// A controllable host is restarted and rejoins at the fleet tip.
    RestartRecovery,
    /// A controllable host is stopped, the fleet keeps going, and it catches up.
    PeerLossAndCatchUp,
    /// One faucet payout, and every other node seen holding it through the
    /// relay protocol. **Opt-in**: not in [`Scenario::all`], so a default run
    /// never asks a faucet for anything.
    TxRelay,
    /// A node started from nothing reaches the established chain through one
    /// configured peer. **Opt-in**: not in [`Scenario::all`].
    CleanJoin,
}

impl Scenario {
    /// Every scenario, in the order the harness runs them.
    ///
    /// Order matters: the cheap read-only checks come first, so a fleet that is
    /// simply unreachable fails in a second rather than after two minutes of
    /// waiting for convergence that was never going to happen.
    pub fn all() -> &'static [Scenario] {
        &[
            Scenario::Reachability,
            Scenario::Health,
            Scenario::Identity,
            Scenario::BuildUniformity,
            Scenario::PeerTopology,
            Scenario::Convergence,
            Scenario::ChainProgress,
            Scenario::RestartRecovery,
            Scenario::PeerLossAndCatchUp,
        ]
    }

    /// The name used on the command line, in JSON, and in CSV.
    pub fn name(self) -> &'static str {
        match self {
            Scenario::Reachability => "reachability",
            Scenario::Health => "health",
            Scenario::Identity => "identity",
            Scenario::BuildUniformity => "build-uniformity",
            Scenario::PeerTopology => "peer-topology",
            Scenario::Convergence => "convergence",
            Scenario::ChainProgress => "chain-progress",
            Scenario::RestartRecovery => "restart-recovery",
            Scenario::PeerLossAndCatchUp => "peer-loss-and-catch-up",
            Scenario::TxRelay => "tx-relay",
            Scenario::CleanJoin => "clean-join",
        }
    }

    /// Every scenario that can be named: the default set, and the opt-in ones.
    pub fn known() -> &'static [Scenario] {
        &[
            Scenario::Reachability,
            Scenario::Health,
            Scenario::Identity,
            Scenario::BuildUniformity,
            Scenario::PeerTopology,
            Scenario::Convergence,
            Scenario::ChainProgress,
            Scenario::RestartRecovery,
            Scenario::PeerLossAndCatchUp,
            Scenario::TxRelay,
            Scenario::CleanJoin,
        ]
    }

    /// Parse a name from the command line.
    pub fn parse(name: &str) -> Option<Scenario> {
        Scenario::known().iter().copied().find(|s| s.name() == name)
    }

    /// Whether it needs to start or stop a node.
    pub fn needs_control(self) -> bool {
        matches!(
            self,
            Scenario::RestartRecovery | Scenario::PeerLossAndCatchUp
        )
    }
}

/// What one scenario did.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ScenarioRecord {
    /// Which scenario.
    pub scenario: &'static str,
    /// Pass, fail, or skipped.
    pub outcome: Outcome,
    /// One sentence of evidence.
    pub detail: String,
    /// Wall time it took.
    pub duration_ms: u64,
    /// Seconds the fleet took to agree, where the scenario measured that.
    pub sync_secs: Option<f64>,
    /// The height every host agreed on, where they did.
    pub agreed_height: Option<u64>,
    /// The tip every host agreed on, where they did.
    pub agreed_tip: Option<String>,
    /// Things worth knowing that are not failures.
    pub warnings: Vec<String>,
    /// Things that went wrong, whether or not they caused the failure.
    pub errors: Vec<String>,
    /// Every stop and start the harness performed, with the command, how it
    /// ended, and how long it took — the evidence that a node was touched.
    #[serde(default)]
    pub actions: Vec<String>,
    /// `tx-relay` only: what was sent, who held it, and how that was known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<RelayEvidence>,
    /// `clean-join` only: where the clean node started, what it was allowed to
    /// dial, and how it caught up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<JoinEvidence>,
    /// The readings this scenario finished with, one per host.
    pub readings: Vec<HostReading>,
}

impl ScenarioRecord {
    fn new(scenario: Scenario) -> ScenarioRecord {
        ScenarioRecord {
            scenario: scenario.name(),
            outcome: Outcome::Fail,
            detail: String::new(),
            duration_ms: 0,
            sync_secs: None,
            agreed_height: None,
            agreed_tip: None,
            warnings: Vec::new(),
            errors: Vec::new(),
            actions: Vec::new(),
            relay: None,
            join: None,
            readings: Vec::new(),
        }
    }
}

/// What `tx-relay` sent, and how each node was known to hold it.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct RelayEvidence {
    /// The transaction, as the faucet named it (hex).
    pub txid: String,
    /// The host whose faucet was asked for the payout.
    pub origin: String,
    /// What the faucet said: `granted` or `replayed`.
    pub faucet_status: String,
    /// The address paid: unspendable, derived from this run's id, so no wallet
    /// anywhere was involved.
    pub recipient: String,
    /// Seconds from the grant until the origin node was seen holding it.
    pub origin_held_after_secs: Option<f64>,
    /// How every other node was checked, and what it answered.
    pub receivers: Vec<ReceiverEvidence>,
}

/// One receiver's answer to "do you hold this transaction?".
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ReceiverEvidence {
    /// Which host.
    pub host: String,
    /// The relay address it was asked on.
    pub relay: String,
    /// Whether it served the origin's transaction, byte for byte.
    pub observed: bool,
    /// Seconds from the grant until it did.
    pub after_secs: Option<f64>,
    /// How many times it was asked.
    pub polls: u32,
    /// Its last answer: `found`, `not-found`, `mismatch: …`, `unreachable: …`,
    /// or `unexpected: …`.
    pub last_answer: String,
    /// Where its peers reach it (G2), so a pass among loopback nodes cannot be
    /// read as propagation across a network.
    pub class: Option<AddrClass>,
    /// How holding it was established.
    pub method: String,
}

/// How a receiver is asked, stated once so the report cannot drift from the code.
pub const RELAY_METHOD: &str = "VTP1 RequestTx -> Transaction from the node's own mempool; \
     txid recomputed from the bytes; bytes equal to the origin's";

/// One reading of a joining node.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct JoinSample {
    /// Seconds since the clean node was started, or the observation began.
    pub secs: f64,
    /// Its height.
    pub height: Option<u64>,
    /// Its tip.
    pub tip: Option<String>,
}

/// An established node's state before and after, so a join cannot have been
/// helped by restarting or rewinding it.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct EstablishedCheck {
    /// Which host.
    pub host: String,
    /// Uptime and height before the clean node started.
    pub uptime_before: Option<u64>,
    /// Height before.
    pub height_before: Option<u64>,
    /// Uptime after the scenario.
    pub uptime_after: Option<u64>,
    /// Height after.
    pub height_after: Option<u64>,
    /// `unchanged`, or what was wrong.
    pub verdict: String,
}

/// The clean node's configuration, read back from its `node.toml` before it
/// was started.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct JoinConfigReadback {
    /// Block peers.
    pub peers: Vec<String>,
    /// Seeds: must be empty, so nothing else can be dialled.
    pub seeds: Vec<String>,
    /// Relay peers.
    pub relay_peers: Vec<String>,
    /// Block port, read back where the configuration fixes it (`--seed-list`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p2p_port: Option<u16>,
    /// Relay port, read back where the configuration fixes it (`--seed-list`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_port: Option<u16>,
}

/// `clean-join --seed-list`: the published list the clean node was given, and
/// the node's own account of what it made of it (Phase 127 M4 preparation, G6).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SeedListEvidence {
    /// The file, as given.
    pub path: String,
    /// SHA-256 of its bytes: ties the run to one exact download.
    pub sha256: String,
    /// The network it declares.
    pub network: String,
    /// Its `seeds`, verbatim.
    pub seeds: Vec<String>,
    /// Its `relay_peers`, verbatim; empty in the bare form.
    pub relay_peers: Vec<String>,
    /// Each seed entry, the established host it names, and its G2 class.
    pub entries: Vec<SeedListEntry>,
    /// The address the clean node listened on, at the default ports.
    pub bind: String,
    /// `veltris-node check` on the clean node's directory, before it started.
    pub check: Vec<String>,
    /// Peers for blocks and for relay, as `check` counted them.
    pub check_peers: Option<PeerCounts>,
    /// The same, from the clean node's own startup log.
    pub start_peers: Option<PeerCounts>,
}

/// One entry of a published seed list.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SeedListEntry {
    /// The entry, verbatim.
    pub entry: String,
    /// The inventory host whose `p2p` address it is.
    pub host: String,
    /// Its G2 address class.
    pub class: AddrClass,
}

/// How many peers a node dials on each transport, in its own words.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct PeerCounts {
    /// Dialled for headers and bodies.
    pub blocks: usize,
    /// Dialled for transaction relay.
    pub relay: usize,
}

/// A joiner started by someone else: reported, never the proof.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ObservedJoiner {
    /// Which host.
    pub host: String,
    /// Its first reading.
    pub first: Option<JoinSample>,
    /// Its last reading.
    pub last: Option<JoinSample>,
    /// Whether it matched an established (height, tip).
    pub agreed: bool,
    /// What this can and cannot show.
    pub note: String,
}

/// What `clean-join` did and saw.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct JoinEvidence {
    /// `harness-started (authoritative)`, or `observed only (secondary)`.
    pub mode: String,
    /// The clean node's name in this report.
    pub joiner: String,
    /// The host it was allowed to dial.
    pub join_peer: String,
    /// The address it dialled.
    pub peer_address: String,
    /// That address's G2 class.
    pub peer_class: Option<AddrClass>,
    /// Its directory: created new by this run, and kept as evidence.
    pub directory: Option<String>,
    /// Its configuration, read back before it started.
    pub config_readback: Option<JoinConfigReadback>,
    /// The node's own statement of where it started, from its log.
    pub start_line: Option<String>,
    /// `peers_configured` from its own `/status`.
    pub peers_configured: Option<u64>,
    /// Its first readable reading.
    pub first: Option<JoinSample>,
    /// The genesis every node must share.
    pub genesis: Option<String>,
    /// The join peer's height when the clean node started (H0).
    pub baseline_height: Option<u64>,
    /// The join peer's tip then.
    pub baseline_tip: Option<String>,
    /// The minimum baseline height for a meaningful join.
    pub min_height: u64,
    /// Every change in the clean node's height.
    pub timeline: Vec<JoinSample>,
    /// Where it matched the established chain.
    pub agreed_height: Option<u64>,
    /// The tip it matched on.
    pub agreed_tip: Option<String>,
    /// When, from its start.
    pub agreed_after_secs: Option<f64>,
    /// Every established node, before and after.
    pub established: Vec<EstablishedCheck>,
    /// The node's own `sync` lines.
    pub log_excerpt: Vec<String>,
    /// What this result does and does not establish about the network.
    pub scope_statement: String,
    /// Joiners started by someone else, reported as secondary evidence.
    pub observed: Vec<ObservedJoiner>,
    /// `--seed-list` only: the published list, and what the node made of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed_list: Option<SeedListEvidence>,
}

/// A complete run: what was asked, what was found, and on how many machines.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Run {
    /// The schema of this document.
    pub schema: u32,
    /// The harness build.
    pub version: &'static str,
    /// When the run started, seconds since the Unix epoch.
    pub started_unix: u64,
    /// Where the inventory came from.
    pub inventory: String,
    /// The network the inventory declared.
    pub network: String,
    /// How many hosts were in it.
    pub hosts: usize,
    /// How many the harness could control.
    pub controllable_hosts: usize,
    /// Whether every host was on this machine, judged from where its peers reach
    /// it (see [`Scope`]). Schema 2; under schema 1 it was judged from the URL
    /// the harness read it through.
    pub all_loopback: bool,
    /// Where each host is, as its peers see it.
    #[serde(default)]
    pub scope: Scope,
    /// Whether the operator allowed remote stop and start (`--allow-control`).
    #[serde(default)]
    pub control_allowed: bool,
    /// Whether memory and CPU can be read on this platform at all.
    pub resource_sampling: bool,
    /// Where resource numbers come from, or why there are none.
    pub resource_source: &'static str,
    /// What each scenario did.
    pub scenarios: Vec<ScenarioRecord>,
}

impl Run {
    /// Passed, failed, skipped.
    pub fn tally(&self) -> (usize, usize, usize) {
        let mut pass = 0;
        let mut fail = 0;
        let mut skip = 0;
        for s in &self.scenarios {
            match s.outcome {
                Outcome::Pass => pass += 1,
                Outcome::Fail => fail += 1,
                Outcome::Skipped => skip += 1,
            }
        }
        (pass, fail, skip)
    }

    /// Whether nothing failed. Skipped scenarios do not fail a run — they are
    /// reported, and a reader decides whether the gap matters.
    pub fn passed(&self) -> bool {
        self.tally().1 == 0
    }

    /// The sentence that keeps a single-host rehearsal from being read as a
    /// distributed result. It appears in every output format, always.
    pub fn host_summary(&self) -> String {
        if self.all_loopback {
            return format!(
                "{} host(s), {} controllable, all on this machine (127.0.0.1) — nothing here \
                 crossed a network",
                self.hosts, self.controllable_hosts
            );
        }
        let sc = &self.scope;
        let mut out = format!(
            "{} host(s), {} controllable; p2p on {} distinct address(es) ({} loopback, {} \
             unresolved",
            self.hosts,
            self.controllable_hosts,
            sc.distinct_addresses,
            sc.loopback_hosts,
            sc.unresolved_hosts
        );
        if sc.unusable_hosts > 0 {
            out.push_str(&format!(", {} unusable", sc.unusable_hosts));
        }
        out.push(')');
        if sc.loopback_hosts > 0 {
            let names: Vec<&str> = sc
                .hosts
                .iter()
                .filter(|h| h.class == AddrClass::Loopback)
                .map(|h| h.host.as_str())
                .collect();
            out.push_str(&format!("; on this machine: {}", names.join(", ")));
        }
        let shared = sc.shared();
        if shared > 0 {
            out.push_str(&format!(
                "; {shared} host(s) share an address with another — one machine, not two"
            ));
        }
        if sc.observe_tunnelled > 0 {
            out.push_str(&format!(
                "; {} operator surface(s) read through local tunnels",
                sc.observe_tunnelled
            ));
        }
        out
    }

    /// The whole run as JSON.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self)
            .unwrap_or_else(|e| format!("{{\"error\":\"could not render: {e}\"}}"))
    }

    /// One CSV row per host per scenario, with a stable column order.
    ///
    /// Flat and wide on purpose: this is the format that gets loaded into a
    /// spreadsheet and diffed against last week's run, and a nested shape would
    /// have to be flattened by whoever does that.
    pub fn to_csv(&self) -> String {
        let mut out = String::with_capacity(4096);
        out.push_str(
            "scenario,outcome,duration_ms,sync_secs,agreed_height,agreed_tip,\
             host,role,state,probe_ms,version,network,genesis,height,tip,issuance,\
             mempool_txs,peers_configured,connections,uptime_secs,rss_bytes,cpu_micros,\
             warnings,errors,error,relay_sessions\n",
        );
        // `relay_sessions` is APPENDED, not inserted beside `connections` where it
        // belongs by meaning. REPORT_SCHEMA is "bumped when a field changes
        // meaning or disappears, never when one is added", and that promise only
        // holds for a reader indexing by column if additions go on the end.
        // Inserting it mid-row would have shifted six columns without bumping the
        // schema that says nothing shifted. The text table, which nothing parses
        // by position, does put it next to `conns`.
        for s in &self.scenarios {
            if s.readings.is_empty() {
                out.push_str(&format!(
                    "{},{},{},{},{},{},,,,,,,,,,,,,,,,,{},{},,\n",
                    s.scenario,
                    s.outcome.label(),
                    s.duration_ms,
                    num(s.sync_secs),
                    num(s.agreed_height),
                    csv(s.agreed_tip.as_deref()),
                    s.warnings.len(),
                    s.errors.len(),
                ));
                continue;
            }
            for r in &s.readings {
                out.push_str(&format!(
                    "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},\
                     {}\n",
                    s.scenario,
                    s.outcome.label(),
                    s.duration_ms,
                    num(s.sync_secs),
                    num(s.agreed_height),
                    csv(s.agreed_tip.as_deref()),
                    csv(Some(&r.host)),
                    r.role.name(),
                    r.state.name(),
                    r.probe_ms,
                    csv(r.version.as_deref()),
                    csv(r.network.as_deref()),
                    csv(r.genesis.as_deref()),
                    num(r.height),
                    csv(r.tip.as_deref()),
                    num(r.issuance),
                    num(r.mempool_txs),
                    num(r.peers_configured),
                    num(r.connections),
                    num(r.uptime_secs),
                    num(r.rss_bytes),
                    num(r.cpu_micros),
                    s.warnings.len(),
                    s.errors.len(),
                    csv(r.error.as_deref()),
                    num(r.relay_sessions),
                ));
            }
        }
        out
    }

    /// The report a person reads.
    pub fn to_text(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str("multi-host validation\n\n");
        out.push_str(&format!("  inventory   {}\n", self.inventory));
        out.push_str(&format!("  network     {}\n", self.network));
        out.push_str(&format!("  scope       {}\n", self.host_summary()));
        for w in &self.scope.warnings {
            out.push_str(&format!("              warning  {w}\n"));
        }
        out.push_str(&format!(
            "  resources   {}\n\n",
            if self.resource_sampling {
                self.resource_source
            } else {
                "unavailable on this platform"
            }
        ));

        for s in &self.scenarios {
            out.push_str(&format!(
                "  [{}] {:<24} {}\n",
                s.outcome.label(),
                s.scenario,
                s.detail
            ));
            for w in &s.warnings {
                out.push_str(&format!("         warning  {w}\n"));
            }
            for e in &s.errors {
                out.push_str(&format!("         error    {e}\n"));
            }
            for a in &s.actions {
                out.push_str(&format!("         action   {a}\n"));
            }

            // THE RELAY EVIDENCE, WHICH WAS COLLECTED AND THEN NEVER SHOWN.
            //
            // `RelayEvidence` already records which stage of propagation was
            // reached -- `faucet_status` for the grant, `origin_held_after_secs`
            // for the origin's own mempool, and per receiver the method, the
            // address class, the poll count and the last answer. None of it was
            // printed, and on a hosted runner the text report is the only
            // output there is: run 51988259720 failed on ubuntu with "relayed
            // never served it in 120 poll(s) over 60s; last answer: not-found"
            // and nothing in the log said whether the origin had ever held the
            // transaction at all. That is the difference between relay not
            // carrying it and there being nothing to carry, and the run could
            // not be read either way.
            //
            // Printing it changes no threshold, no deadline and no verdict.
            if let Some(r) = &s.relay {
                out.push_str(&format!(
                    "         relay    txid {} from {} ({}), paid to {}\n",
                    trim(&r.txid, 16),
                    r.origin,
                    r.faucet_status,
                    trim(&r.recipient, 20)
                ));
                out.push_str(&format!(
                    "                  origin held it: {}\n",
                    match r.origin_held_after_secs {
                        Some(s) => format!("yes, after {s:.1}s"),
                        // The one that distinguishes "relay did not carry it"
                        // from "the origin never had it to carry".
                        None => "NO -- it was never seen in the origin's own \
                                 mempool, so no relay could have carried it"
                            .to_string(),
                    }
                ));
                for rv in &r.receivers {
                    out.push_str(&format!(
                        "                  {} on {} [{}]: {}{}, {} poll(s), via {}, last answer: {}\n",
                        rv.host,
                        rv.relay,
                        match rv.class {
                            Some(AddrClass::Loopback) => "loopback",
                            Some(AddrClass::Private) => "private",
                            Some(AddrClass::Public) => "public",
                            Some(AddrClass::Unusable) => "unusable",
                            Some(AddrClass::Unresolved) => "unresolved",
                            None => "address unknown",
                        },
                        if rv.observed { "HELD" } else { "did not hold" },
                        match rv.after_secs {
                            Some(s) => format!(" after {s:.1}s"),
                            None => String::new(),
                        },
                        rv.polls,
                        rv.method,
                        rv.last_answer
                    ));
                }
            }
        }

        // The last full set of readings, as a table: the state the fleet ended in
        // is what somebody reading a failure wants first.
        if let Some(last) = self.scenarios.iter().rev().find(|s| !s.readings.is_empty()) {
            out.push_str(
                "\n  host              role      state        height  tip               conns  \
                 relay  mem      cpu\n",
            );
            for r in &last.readings {
                out.push_str(&format!(
                    "  {:<17} {:<9} {:<12} {:>6}  {:<17} {:>5}  {:>5}  {:<8} {}\n",
                    trim(&r.host, 17),
                    r.role.name(),
                    r.state.name(),
                    r.height
                        .map(|h| h.to_string())
                        .unwrap_or_else(|| "-".into()),
                    r.tip
                        .as_deref()
                        .map(|t| trim(t, 16).to_string())
                        .unwrap_or_else(|| "-".into()),
                    r.connections
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "-".into()),
                    // Relay sessions COMPLETED. `conns` beside it reads 0 on a
                    // healthy loopback fleet (S-38: it is sampled after the
                    // connections close), so it cannot distinguish a relaying
                    // node from a silently cooled-down one. This can.
                    r.relay_sessions
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "-".into()),
                    r.rss_bytes
                        .map(|b| format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)))
                        .unwrap_or_else(|| "n/a".into()),
                    r.cpu_micros
                        .map(|c| format!("{:.2}s", c as f64 / 1_000_000.0))
                        .unwrap_or_else(|| "n/a".into()),
                ));
            }
        }

        let (pass, fail, skip) = self.tally();
        out.push_str(&format!(
            "\n  {} scenario(s): {pass} passed, {fail} failed, {skip} skipped\n",
            self.scenarios.len()
        ));
        out.push_str(&format!(
            "  RESULT: {}\n",
            if self.passed() { "PASS" } else { "FAIL" }
        ));
        out
    }
}

/// A number, or an empty CSV cell when it was not measured.
fn num<T: std::fmt::Display>(v: Option<T>) -> String {
    match v {
        Some(v) => v.to_string(),
        // Empty, not 0: a spreadsheet averaging this column must not be handed a
        // zero that was never observed.
        None => String::new(),
    }
}

/// A CSV field, quoted when it has to be.
fn csv(v: Option<&str>) -> String {
    let s = match v {
        Some(s) => s,
        None => return String::new(),
    };
    if s.contains(',') || s.contains('"') || s.contains('\n') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn trim(s: &str, n: usize) -> &str {
    if s.len() <= n { s } else { &s[..n] }
}

/// Enough of an unexpected response body to recognise it by, on one line.
///
/// Bounded because the thing being quoted is under someone else's control: a
/// harness that pasted an arbitrary HTML error page into its report would be
/// unreadable exactly when it mattered.
fn snippet(body: &str) -> String {
    let flat: String = body
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let flat = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return "empty body".to_string();
    }
    if flat.chars().count() <= 120 {
        flat
    } else {
        // "..." rather than an ellipsis character: this ends up in a CSV cell,
        // where non-ASCII is at the mercy of whatever opens the file.
        format!("{}...", flat.chars().take(120).collect::<String>())
    }
}

// ---------------------------------------------------------------------------
// Probing
// ---------------------------------------------------------------------------

/// One HTTP GET against an operator surface, with no dependency.
///
/// Bounded twice over: a read timeout, and a cap on how much of the response is
/// kept. A validation harness that could be hung or exhausted by the thing it
/// is measuring is not a validation harness.
fn get(endpoint: &str, path: &str, timeout: Duration) -> Result<(u16, String), String> {
    http(endpoint, "GET", path, None, timeout)
}

/// One HTTP/1.1 request, `Connection: close`, and the status code and body of the
/// answer. `body`, when given, is sent as JSON.
fn http(
    endpoint: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    timeout: Duration,
) -> Result<(u16, String), String> {
    const MAX_BODY: usize = 256 * 1024;

    let addr: std::net::SocketAddr = endpoint
        .to_socket_addrs_first()
        .ok_or_else(|| format!("`{endpoint}` is not an address this harness can reach"))?;
    let mut s = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("connect to {endpoint}: {e}"))?;
    s.set_read_timeout(Some(timeout)).ok();
    s.set_write_timeout(Some(timeout)).ok();
    let request = match body {
        Some(b) => format!(
            "{method} {path} HTTP/1.1\r\nHost: {endpoint}\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}",
            b.len()
        ),
        None => {
            format!("{method} {path} HTTP/1.1\r\nHost: {endpoint}\r\nConnection: close\r\n\r\n")
        }
    };
    s.write_all(request.as_bytes())
        .map_err(|e| format!("send to {endpoint}: {e}"))?;
    s.flush().ok();

    let mut raw = Vec::with_capacity(8192);
    let mut buf = [0u8; 4096];
    loop {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() >= MAX_BODY {
                    break;
                }
            }
            Err(e) => {
                if raw.is_empty() {
                    return Err(format!("read from {endpoint}: {e}"));
                }
                break;
            }
        }
    }
    let text = String::from_utf8_lossy(&raw).to_string();
    let code = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| format!("{endpoint} did not answer with a status line"))?;
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    Ok((code, body))
}

/// Resolve `host:port` to one address, preferring whatever the OS lists first.
trait FirstAddr {
    fn to_socket_addrs_first(&self) -> Option<std::net::SocketAddr>;
}

impl FirstAddr for str {
    fn to_socket_addrs_first(&self) -> Option<std::net::SocketAddr> {
        use std::net::ToSocketAddrs;
        self.to_socket_addrs().ok()?.next()
    }
}

/// Pull one string field out of the flat JSON `/status` returns.
///
/// A hand-rolled reader rather than a parser, for the same reason the node's own
/// surface hand-rolls its writer: the document is flat, the fields are known, and
/// the alternative is a dependency for six lookups. It is deliberately strict —
/// a field it cannot find is `None`, never a guess.
fn json_str(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let start = body.find(&needle)? + needle.len();
    let rest = &body[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// Pull one unsigned field out of the same document.
fn json_u64(body: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\":");
    let start = body.find(&needle)? + needle.len();
    let rest = body[start..].trim_start();
    if rest.starts_with('"') {
        return None;
    }
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    rest[..end].parse().ok()
}

/// Find `veltris-node` beside this executable, or on PATH.
///
/// Deliberately **not** [`super::process::ProcessCluster::locate_binary`], which
/// looks for `veltris-ops` because that is the binary its worker subcommand
/// lives in. Reusing it here spawned `veltris-ops start --dir …` — an unknown
/// command — which exited 1 instantly, and with the child's output discarded the
/// harness reported a fleet that "did not answer". Eight scenarios failed and
/// none of them was about the node.
///
/// Two lessons are baked in below: locate the binary this module actually needs,
/// and never launch a child whose output goes nowhere.
pub fn locate_node_binary() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "veltris-node.exe"
    } else {
        "veltris-node"
    };
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let mut dir = parent.to_path_buf();
        // `cargo test` puts test binaries in target/<profile>/deps, so walk up a
        // few levels before giving up.
        for _ in 0..3 {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
            match dir.parent() {
                Some(p) => dir = p.to_path_buf(),
                None => break,
            }
        }
    }
    // PATH, last: an installed node is a legitimate answer, and one the
    // deployment tooling from milestone 4 produces.
    if let Ok(path) = std::env::var("PATH") {
        for entry in std::env::split_paths(&path) {
            let candidate = entry.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Where a host this harness started writes its output.
///
/// Inside the host's own data directory, so it sits beside the chain it belongs
/// to and an operator finds it without being told where to look.
fn child_log(dir: &Path) -> PathBuf {
    dir.join("harness.log")
}

/// Where the `--seed-list` clean node listens when not told otherwise: a
/// loopback address of its own, because a bare seed entry means the default
/// ports, and 127.0.0.1 may already have a node on them.
pub const DEFAULT_JOIN_BIND: &str = "127.0.0.2";

/// What `veltris-node check` says of an entry dialled for blocks and never for
/// transaction relay.
const PINNED_PORT_WARNING: &str = "dialled for blocks but not for transaction relay";

/// A published seed list, given with `--seed-list` (G6).
#[derive(Clone, Debug)]
struct SeedList {
    path: PathBuf,
    sha256: String,
    network: String,
    seeds: Vec<String>,
    relay_peers: Vec<String>,
    /// Each seed entry, and the established host it names.
    hosts: Vec<(String, String)>,
    bind: IpAddr,
}

/// The fields of a published seed list the clean node is given
/// (Static-Bootstrap-Policy.md section 1.2). Anything else in the file is the
/// list's own business, and is covered by its hash.
#[derive(Deserialize)]
struct SeedListFile {
    network: String,
    #[serde(default)]
    seeds: Vec<String>,
    #[serde(default)]
    relay_peers: Vec<String>,
}

/// The IP address a peer entry names: bare, or with a port.
fn entry_ip(entry: &str) -> Option<IpAddr> {
    entry
        .parse::<std::net::SocketAddr>()
        .map(|a| a.ip())
        .ok()
        .or_else(|| entry.trim_matches(|c| c == '[' || c == ']').parse().ok())
}

/// The fleet, with the process handles for whatever the harness started.
pub struct Fleet {
    inventory: Inventory,
    /// Child processes, by host name. Only hosts this harness started appear.
    started: BTreeMap<String, Child>,
    /// The node binary, located once.
    binary: Option<PathBuf>,
    /// Whether remote stop and start may run (`--allow-control`). Off unless
    /// the operator says otherwise: attaching to a fleet must never be able to
    /// stop one of its nodes by accident.
    allow_control: bool,
    /// Hosts the lifecycle scenarios must act on, when the operator named them.
    targets: Vec<String>,
    /// Remote hosts this harness stopped and has not yet started again.
    stopped_remote: BTreeSet<String>,
    /// Stops and starts performed during the current scenario.
    actions: Vec<String>,
    /// How names in the inventory are resolved for the scope.
    resolver: Resolver,
    /// The scope of the current run, for scenarios that report against it.
    scope: Scope,
    /// The published seed list `clean-join` configures its clean node with,
    /// when given (`--seed-list`).
    seed_list: Option<SeedList>,
}

impl Fleet {
    /// Attach to the fleet described by `inventory`, starting nothing.
    pub fn attach(inventory: Inventory) -> Fleet {
        Fleet {
            inventory,
            started: BTreeMap::new(),
            binary: locate_node_binary(),
            allow_control: false,
            targets: Vec::new(),
            stopped_remote: BTreeSet::new(),
            actions: Vec::new(),
            resolver: system_resolver(),
            scope: Scope::default(),
            seed_list: None,
        }
    }

    /// The inventory this fleet was built from.
    pub fn inventory(&self) -> &Inventory {
        &self.inventory
    }

    /// Permit the stop and start commands of remotely controlled hosts.
    pub fn allow_control(&mut self, allow: bool) {
        self.allow_control = allow;
    }

    /// Make the lifecycle scenarios act on these hosts, in this order.
    ///
    /// Refused unless every name is in the inventory and can be stopped and
    /// started — a target the harness cannot act on would otherwise turn into a
    /// quietly skipped scenario, which is the opposite of what naming it asked.
    pub fn set_targets(&mut self, names: &[String]) -> Result<(), OpsError> {
        for n in names {
            let host = self
                .inventory
                .hosts
                .iter()
                .find(|h| &h.name == n)
                .ok_or_else(|| OpsError::Fleet(format!("--target {n}: no such host")))?;
            if !host.controllable() {
                return Err(OpsError::Fleet(format!(
                    "--target {n}: it has neither a `dir` nor `control`, so it cannot be \
                     stopped or started"
                )));
            }
        }
        self.targets = names.to_vec();
        Ok(())
    }

    /// Make `clean-join` configure its clean node with a published seed list,
    /// as Static-Bootstrap-Policy.md P-2 tells an operator to: the list's
    /// `seeds` and `relay_peers` pasted in unchanged, no `peers`, the default
    /// ports a bare entry assumes, listening on `bind` (G6).
    ///
    /// Refused unless the list is for this inventory's network, names at least
    /// one seed, names only established hosts of this inventory — the clean
    /// node is judged against them — and includes `[join].peer`, whose height
    /// the clean node must reach.
    pub fn set_seed_list(&mut self, path: &Path, bind: &str) -> Result<(), OpsError> {
        let err = |m: String| OpsError::Fleet(format!("--seed-list {}: {m}", path.display()));
        let bytes = std::fs::read(path).map_err(|e| err(e.to_string()))?;
        let sha256 = hex::encode(Sha256::digest(&bytes));
        let text = std::str::from_utf8(&bytes).map_err(|_| err("it is not UTF-8 text".into()))?;
        let file: SeedListFile = toml::from_str(text).map_err(|e| err(e.to_string()))?;
        let bind: IpAddr = bind
            .parse()
            .map_err(|_| OpsError::Fleet(format!("--join-bind {bind}: not an IP address")))?;
        if file.network != self.inventory.network {
            return Err(err(format!(
                "it is for network `{}`, and this inventory is `{}`",
                file.network, self.inventory.network
            )));
        }
        if file.seeds.is_empty() {
            return Err(err("it names no seeds".into()));
        }
        let join = self.inventory.join.as_ref().ok_or_else(|| {
            err(
                "it needs a `[join]` section, whose `peer` is the listed seed the clean node \
                 must catch up with"
                    .into(),
            )
        })?;
        let mut hosts = Vec::new();
        for entry in &file.seeds {
            let ip = entry_ip(entry).ok_or_else(|| {
                err(format!(
                    "`{entry}` is not an IP address, and veltris-node accepts only IP-address \
                     peers"
                ))
            })?;
            let host = self
                .inventory
                .hosts
                .iter()
                .filter(|h| h.role != Role::Joiner)
                .find(|h| h.p2p.as_deref().and_then(entry_ip) == Some(ip))
                .ok_or_else(|| {
                    err(format!(
                        "`{entry}` is not the p2p address of any established host in the \
                         inventory, so the clean node could not be judged against it"
                    ))
                })?;
            hosts.push((entry.clone(), host.name.clone()));
        }
        if !hosts.iter().any(|(_, h)| h == &join.peer) {
            return Err(err(format!(
                "`[join].peer` {} is not one of the listed seeds",
                join.peer
            )));
        }
        self.seed_list = Some(SeedList {
            path: path.to_path_buf(),
            sha256,
            network: file.network,
            seeds: file.seeds,
            relay_peers: file.relay_peers,
            hosts,
            bind,
        });
        Ok(())
    }

    /// Put back every remote host this harness stopped. Returns what it did.
    pub fn restore_stopped(&mut self) -> Vec<String> {
        let names: Vec<String> = self.stopped_remote.iter().cloned().collect();
        let mut out = Vec::new();
        for name in names {
            if let Err(e) = self.start_host(&name) {
                out.push(e.to_string());
            }
        }
        out.append(&mut self.actions);
        out
    }

    /// Start every controllable host that is not already answering.
    ///
    /// Returns the names it started. A host that was already up is left alone —
    /// this must be safe to run against a fleet somebody else is operating, and
    /// starting a second node on a data directory would fail on the single-writer
    /// lock anyway.
    pub fn start_controllable(&mut self) -> Result<Vec<String>, OpsError> {
        let binary = self.binary.clone().ok_or_else(|| {
            OpsError::Fleet("veltris-node is not on PATH or beside this binary".into())
        })?;
        let timeout = Duration::from_secs(self.inventory.deadlines.probe_secs);
        let hosts: Vec<Host> = self
            .inventory
            .hosts
            .iter()
            .filter(|h| h.dir.is_some())
            .cloned()
            .collect();

        let mut started = Vec::new();
        for host in hosts {
            // `answered`, deliberately, not `usable`. A host that answers 503 has
            // a live process holding that data directory's lock; starting a second
            // node on top of it would fail on the lock and be reported as a
            // startup failure, when the real finding is an unhealthy node the
            // health scenario is about to name.
            if self.probe(&host, timeout).answered() {
                continue;
            }
            let dir = host.dir.clone().expect("controllable implies a directory");
            self.spawn(&host.name, &dir, &binary)?;
            started.push(host.name.clone());
        }
        Ok(started)
    }

    /// Launch one node and prove it survived being launched.
    ///
    /// The output goes to a file, not to `/dev/null`. That is not tidiness: the
    /// first version of this discarded it, spawned the wrong binary, and reported
    /// three unreachable hosts with no hint that the harness had handed the
    /// operating system a command that could not work.
    fn spawn(&mut self, name: &str, dir: &Path, binary: &Path) -> Result<(), OpsError> {
        let log_path = child_log(dir);
        let log = std::fs::File::create(&log_path)
            .map_err(|e| OpsError::Fleet(format!("could not open {}: {e}", log_path.display())))?;
        let errors = log
            .try_clone()
            .map_err(|e| OpsError::Fleet(format!("could not open {}: {e}", log_path.display())))?;
        let mut child = Command::new(binary)
            .arg("start")
            .arg("--dir")
            .arg(dir)
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(errors))
            .spawn()
            .map_err(|e| OpsError::Fleet(format!("could not start {name}: {e}")))?;

        // A process that exits immediately is the failure mode worth catching
        // here, and it is invisible without this check: `spawn` succeeded, so
        // everything downstream would report an unreachable host and blame the
        // node. Give it a moment, then ask.
        std::thread::sleep(Duration::from_millis(400));
        match child.try_wait() {
            Ok(Some(status)) => {
                let output = std::fs::read_to_string(&log_path).unwrap_or_default();
                let tail: String = output
                    .lines()
                    .rev()
                    .take(3)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join(" | ");
                return Err(OpsError::Fleet(format!(
                    "{name} exited immediately ({status}) — {}. Full output in {}",
                    if tail.is_empty() {
                        "it wrote nothing".to_string()
                    } else {
                        tail
                    },
                    log_path.display()
                )));
            }
            Ok(None) => {}
            Err(e) => {
                return Err(OpsError::Fleet(format!(
                    "could not tell whether {name} is running: {e}"
                )));
            }
        }
        self.started.insert(name.to_string(), child);
        Ok(())
    }

    /// Stop everything this harness started, and nothing it did not.
    pub fn stop_started(&mut self) {
        let names: Vec<String> = self.started.keys().cloned().collect();
        for name in names {
            if let Some(mut child) = self.started.remove(&name) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    /// The pid of a host this harness started, if any.
    fn pid_of(&self, name: &str) -> Option<u32> {
        self.started.get(name).map(|c| c.id())
    }

    /// Take one reading of one host.
    ///
    /// The outcome is one of three, never two:
    ///
    /// * **unreachable** — nothing answered. No address, no route, no listener,
    ///   no response before the timeout.
    /// * **unhealthy** — something answered and it is not a node status. The node
    ///   reporting itself unavailable is the case this exists for; a wrong port
    ///   and a proxy error page land here too, and the error string says which.
    /// * **up** — a node status came back and the numbers in it are real.
    ///
    /// One request, not two. `/health` and `/status` are answered from the same
    /// `Option<Observation>` inside the node, so `/status` already carries the
    /// health signal — and deriving both from one response means they describe
    /// one moment rather than two, which a second request could not promise.
    pub fn probe(&self, host: &Host, timeout: Duration) -> HostReading {
        let began = Instant::now();
        let endpoint = match host.endpoint() {
            Ok(e) => e,
            Err(e) => return HostReading::unreachable(host, 0, e),
        };
        let (code, body) = match get(&endpoint, "/status", timeout) {
            Ok(v) => v,
            Err(e) => {
                return HostReading::unreachable(host, began.elapsed().as_millis() as u64, e);
            }
        };
        let probe_ms = began.elapsed().as_millis() as u64;

        // The node's own words for "I am running and I cannot tell you anything":
        // the constant is imported rather than spelled out here, so the harness
        // cannot drift from the definition the node ships.
        if code == 503 && body.trim() == crate::econ_node::observe::HEALTH_UNAVAILABLE {
            return HostReading::unhealthy(
                host,
                probe_ms,
                // ASCII, deliberately: this string is the one field that ends up
                // in a CSV cell, and a spreadsheet opening UTF-8 without a BOM
                // renders anything else as mojibake.
                "the node reports itself unavailable: it is running and answering, and its \
                 state could not be read"
                    .to_string(),
            );
        }
        if code != 200 {
            return HostReading::unhealthy(
                host,
                probe_ms,
                format!(
                    "answered HTTP {code}, which is not a node status: {}",
                    snippet(&body)
                ),
            );
        }

        let genesis = json_str(&body, "genesis");
        let height = json_u64(&body, "height");
        // A 200 that is not a node status — a wrong port, a proxy's own success
        // page, a future surface this harness does not understand. Calling that
        // `up` with every field null would produce a row nobody could interpret,
        // and would make the fleet look one host healthier than it is.
        if genesis.is_none() || height.is_none() {
            return HostReading::unhealthy(
                host,
                probe_ms,
                format!(
                    "answered HTTP 200 but the body is not a node status (no {} field): {}",
                    if genesis.is_none() {
                        "genesis"
                    } else {
                        "height"
                    },
                    snippet(&body)
                ),
            );
        }

        // Resources only for a process this harness owns. See the module note.
        let (rss, cpu) = match self.pid_of(&host.name) {
            Some(pid) => (rss_bytes_of(pid), cpu_micros_of(pid)),
            None => (None, None),
        };

        HostReading {
            host: host.name.clone(),
            role: host.role,
            state: HostState::Up,
            probe_ms,
            version: json_str(&body, "version"),
            network: json_str(&body, "network"),
            genesis,
            height,
            tip: json_str(&body, "tip"),
            issuance: json_u64(&body, "issuance"),
            mempool_txs: json_u64(&body, "mempool_txs"),
            peers_configured: json_u64(&body, "peers_configured"),
            connections: json_u64(&body, "connections"),
            relay_sessions: json_u64(&body, "relay_sessions_completed"),
            uptime_secs: json_u64(&body, "uptime_secs"),
            p2p_listen: json_str(&body, "p2p"),
            rss_bytes: rss,
            cpu_micros: cpu,
            error: None,
        }
    }

    /// Take one reading of every host.
    pub fn probe_all(&self) -> Vec<HostReading> {
        let timeout = Duration::from_secs(self.inventory.deadlines.probe_secs);
        self.inventory
            .hosts
            .iter()
            .map(|h| self.probe(h, timeout))
            .collect()
    }

    /// Run the named scenarios and produce a report.
    pub fn run(&mut self, scenarios: &[Scenario], inventory_path: &str) -> Run {
        let mut run = Run {
            schema: REPORT_SCHEMA,
            version: crate::BUILD_VERSION,
            started_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            inventory: inventory_path.to_string(),
            network: self.inventory.network.clone(),
            hosts: self.inventory.hosts.len(),
            controllable_hosts: self.inventory.controllable(),
            all_loopback: false,
            scope: Scope::default(),
            control_allowed: self.allow_control,
            resource_sampling: sampling_supported(),
            resource_source: sampling_source(),
            scenarios: Vec::new(),
        };
        let timeout = Duration::from_secs(self.inventory.deadlines.probe_secs);
        run.scope = compute_scope(&self.inventory, timeout, &self.resolver);
        run.all_loopback = run.scope.all_loopback();
        self.scope = run.scope.clone();
        for s in scenarios {
            let record = self.run_one(*s);
            run.scenarios.push(record);
        }
        listen_warnings(&mut run.scope, &run.scenarios);
        run
    }

    fn run_one(&mut self, scenario: Scenario) -> ScenarioRecord {
        let began = Instant::now();
        let mut rec = ScenarioRecord::new(scenario);
        match scenario {
            Scenario::Reachability => self.reachability(&mut rec),
            Scenario::Health => self.health(&mut rec),
            Scenario::Identity => self.identity(&mut rec),
            Scenario::BuildUniformity => self.build_uniformity(&mut rec),
            Scenario::PeerTopology => self.peer_topology(&mut rec),
            Scenario::Convergence => self.convergence(&mut rec),
            Scenario::ChainProgress => self.chain_progress(&mut rec),
            Scenario::RestartRecovery => self.restart_recovery(&mut rec),
            Scenario::PeerLossAndCatchUp => self.peer_loss(&mut rec),
            Scenario::TxRelay => self.tx_relay(&mut rec),
            Scenario::CleanJoin => self.clean_join(&mut rec),
        }
        // Nothing a scenario stopped is left stopped. A scenario that failed
        // part-way may not have put a remote node back; restoring it here, and
        // saying so in this scenario's own record, keeps one failure from
        // becoming a fleet with a seed missing.
        let left: Vec<String> = self.stopped_remote.iter().cloned().collect();
        for name in left {
            rec.errors.push(format!(
                "{name} was left stopped by this scenario; restoring it"
            ));
            if let Err(e) = self.start_host(&name) {
                rec.errors.push(e.to_string());
            }
        }
        rec.actions = std::mem::take(&mut self.actions);
        rec.duration_ms = began.elapsed().as_millis() as u64;
        rec
    }

    // ---- scenarios --------------------------------------------------------

    /// Could the harness communicate with each host at all?
    ///
    /// **Only that.** A host that answers and reports itself unavailable passes
    /// this and fails [`Scenario::Health`], because the two conditions send an
    /// operator to two different places: an unreachable host is a network, a
    /// firewall, or a dead process, and an unhealthy one is a live process with a
    /// broken interior. One combined verdict would hide which.
    fn reachability(&mut self, rec: &mut ScenarioRecord) {
        rec.readings = self.probe_all();
        let total = rec.readings.len();
        let answered = rec.readings.iter().filter(|r| r.answered()).count();
        let unhealthy = rec
            .readings
            .iter()
            .filter(|r| r.state == HostState::Unhealthy)
            .count();
        for r in rec.readings.iter().filter(|r| !r.answered()) {
            rec.errors.push(format!(
                "{} did not answer: {}",
                r.host,
                r.error.as_deref().unwrap_or("no reason recorded")
            ));
        }
        let slowest = rec.readings.iter().map(|r| r.probe_ms).max().unwrap_or(0);
        rec.outcome = if answered == total {
            Outcome::Pass
        } else {
            Outcome::Fail
        };
        // The unhealthy count is stated here even though it does not decide this
        // outcome, so "3 of 3 answered" can never be read as "3 of 3 are fine".
        let health_note = if unhealthy > 0 {
            // "unhealthy", the same word the state and the scenario use. A report
            // with two vocabularies for one condition is a report that gets
            // grepped for the wrong string.
            format!("; {unhealthy} of those answers was unhealthy — see the health scenario")
        } else {
            String::new()
        };
        rec.detail = format!(
            "{answered} of {total} host(s) answered, slowest probe {slowest} ms{health_note}"
        );
    }

    /// Of the hosts that answered, which are fit to be read?
    ///
    /// Separate from reachability on purpose. The node has a state — running,
    /// serving, and unable to read its own chain — that is invisible to a check
    /// that only asks whether the port is open, and it is the state an operator
    /// most needs told apart from a network fault.
    fn health(&mut self, rec: &mut ScenarioRecord) {
        rec.readings = self.probe_all();
        let answered: Vec<&HostReading> = rec.readings.iter().filter(|r| r.answered()).collect();
        let unhealthy: Vec<&HostReading> =
            answered.iter().copied().filter(|r| !r.usable()).collect();
        let silent = rec.readings.len() - answered.len();

        for r in &unhealthy {
            rec.errors.push(format!(
                "{} answered but is not fit to read: {}",
                r.host,
                r.error.as_deref().unwrap_or("no reason recorded")
            ));
        }
        // Hosts that never answered are reachability's finding, not this one's.
        // Repeating them as errors here would double-count one fault.
        if silent > 0 {
            rec.warnings.push(format!(
                "{silent} host(s) did not answer and so have no health to report — \
                 that is the reachability scenario's finding"
            ));
        }

        if answered.is_empty() {
            // Nothing was assessed. The module's rule is that a check which could
            // not run is a failure, never a pass, and this is not a missing
            // capability, so it is not `Skipped` either.
            rec.outcome = Outcome::Fail;
            rec.detail = "no host answered, so no health could be assessed".to_string();
            return;
        }
        rec.outcome = if unhealthy.is_empty() {
            Outcome::Pass
        } else {
            Outcome::Fail
        };
        rec.detail = format!(
            "{} of {} host(s) that answered are healthy",
            answered.len() - unhealthy.len(),
            answered.len()
        );
    }

    fn identity(&mut self, rec: &mut ScenarioRecord) {
        rec.readings = self.probe_all();
        let usable: Vec<&HostReading> = rec.readings.iter().filter(|r| r.usable()).collect();
        if usable.is_empty() {
            rec.outcome = Outcome::Fail;
            rec.detail =
                "no host returned a readable status, so identity could not be compared".to_string();
            return;
        }
        let expected = self.inventory.network.clone();
        let mut wrong_network = Vec::new();
        let mut genesis: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for r in &usable {
            match r.network.as_deref() {
                Some(n) if n == expected => {}
                Some(n) => wrong_network.push(format!("{} reports network `{}`", r.host, n)),
                None => wrong_network.push(format!("{} reported no network", r.host)),
            }
            let g = r.genesis.clone().unwrap_or_else(|| "unknown".to_string());
            genesis.entry(g).or_default().push(r.host.clone());
        }
        for w in &wrong_network {
            rec.errors.push(w.clone());
        }
        // A split genesis is the one failure here that cannot be operated
        // around: those hosts are not on the same network and never will be.
        if genesis.len() > 1 {
            for (g, hosts) in &genesis {
                rec.errors
                    .push(format!("genesis {} on {}", trim(g, 16), hosts.join(", ")));
            }
            rec.outcome = Outcome::Fail;
            rec.detail = format!(
                "{} different genesis hashes across {} host(s) — this is not one network",
                genesis.len(),
                usable.len()
            );
            return;
        }
        rec.outcome = if wrong_network.is_empty() {
            Outcome::Pass
        } else {
            Outcome::Fail
        };
        let g = genesis.keys().next().cloned().unwrap_or_default();
        rec.detail = format!(
            "{} host(s) on `{}`, genesis {}",
            usable.len(),
            expected,
            trim(&g, 16)
        );
    }

    fn build_uniformity(&mut self, rec: &mut ScenarioRecord) {
        rec.readings = self.probe_all();
        let mut by_version: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for r in rec.readings.iter().filter(|r| r.usable()) {
            by_version
                .entry(r.version.clone().unwrap_or_else(|| "unknown".into()))
                .or_default()
                .push(r.host.clone());
        }
        if by_version.is_empty() {
            rec.outcome = Outcome::Fail;
            rec.detail =
                "no host returned a readable status, so no build could be read".to_string();
            return;
        }
        // A mixed fleet is legitimate mid-upgrade and worth seeing, so it is a
        // warning. It is only reportable at all because milestone 4 made the
        // running build visible.
        if by_version.len() > 1 {
            for (v, hosts) in &by_version {
                rec.warnings
                    .push(format!("version {v} on {}", hosts.join(", ")));
            }
            rec.outcome = Outcome::Pass;
            rec.detail = format!(
                "{} different builds are running — an upgrade in progress, or one that stalled",
                by_version.len()
            );
            return;
        }
        rec.outcome = Outcome::Pass;
        rec.detail = format!(
            "every host runs {}",
            by_version.keys().next().cloned().unwrap_or_default()
        );
    }

    fn peer_topology(&mut self, rec: &mut ScenarioRecord) {
        rec.readings = self.probe_all();
        let usable: Vec<&HostReading> = rec.readings.iter().filter(|r| r.usable()).collect();
        if usable.is_empty() {
            rec.outcome = Outcome::Fail;
            rec.detail = "no host returned a readable status".to_string();
            return;
        }
        let mut isolated = Vec::new();
        let mut single = Vec::new();
        for r in &usable {
            match r.peers_configured.unwrap_or(0) {
                0 => isolated.push(r.host.clone()),
                1 => single.push(r.host.clone()),
                _ => {}
            }
        }
        for h in &isolated {
            rec.errors.push(format!(
                "{h} has no peers configured and will never synchronize"
            ));
        }
        // One peer is a working node and a bad idea: it trusts that peer for its
        // whole view of the chain. Software cannot fix it; only configuration can.
        for h in &single {
            rec.warnings.push(format!(
                "{h} has exactly one peer, so its entire view of the chain comes from one source"
            ));
        }
        rec.outcome = if isolated.is_empty() {
            Outcome::Pass
        } else {
            Outcome::Fail
        };
        rec.detail = format!(
            "{} host(s) with peers, {} isolated, {} with only one",
            usable.len() - isolated.len(),
            isolated.len(),
            single.len()
        );
    }

    fn convergence(&mut self, rec: &mut ScenarioRecord) {
        let deadline = Duration::from_secs(self.inventory.deadlines.converge_secs);
        let (agreed, readings, waited) = self.wait_converged(deadline);
        rec.readings = readings;
        rec.sync_secs = Some(waited.as_secs_f64());
        match agreed {
            Some((height, tip)) => {
                rec.outcome = Outcome::Pass;
                rec.agreed_height = Some(height);
                rec.agreed_tip = Some(tip.clone());
                rec.detail = format!(
                    "{} host(s) agree at height {height}, tip {} after {:.1}s",
                    rec.readings.iter().filter(|r| r.usable()).count(),
                    trim(&tip, 16),
                    waited.as_secs_f64()
                );
            }
            None => {
                let mut spread: BTreeMap<String, Vec<String>> = BTreeMap::new();
                for r in rec.readings.iter().filter(|r| r.usable()) {
                    let key = format!(
                        "{}@{}",
                        r.height
                            .map(|h| h.to_string())
                            .unwrap_or_else(|| "?".into()),
                        trim(r.tip.as_deref().unwrap_or("?"), 16)
                    );
                    spread.entry(key).or_default().push(r.host.clone());
                }
                for (k, hosts) in &spread {
                    rec.errors.push(format!("{k} on {}", hosts.join(", ")));
                }
                rec.outcome = Outcome::Fail;
                // "0 distinct tips" would be a true statement that tells a reader
                // nothing: there were no tips because there was nothing readable,
                // which is a different finding from a fleet that disagreed.
                rec.detail = if spread.is_empty() {
                    format!(
                        "no host returned a readable tip in {:.0}s, so convergence could not be judged",
                        waited.as_secs_f64()
                    )
                } else {
                    format!(
                        "{} distinct tip(s) after {:.0}s — the fleet did not converge",
                        spread.len(),
                        waited.as_secs_f64()
                    )
                };
            }
        }
    }

    /// Poll until every readable host reports one height and tip, or time out.
    ///
    /// Convergence is judged on **tip**, not height: two hosts at the same height
    /// on different branches are not converged, and a harness that compared only
    /// heights would call a fork a success.
    fn wait_converged(
        &self,
        within: Duration,
    ) -> (Option<(u64, String)>, Vec<HostReading>, Duration) {
        self.wait_converged_including(within, None)
    }

    /// As [`Fleet::wait_converged`], but agreement counts only once `must` is
    /// among the hosts that agree.
    ///
    /// A host being brought back is not readable the moment its start command
    /// returns — `systemctl start` returns before the node has bound a port — and
    /// agreement among the hosts that happen to answer would then be declared
    /// without it: a rejoin "proved" by the hosts that never left.
    fn wait_converged_including(
        &self,
        within: Duration,
        must: Option<&str>,
    ) -> (Option<(u64, String)>, Vec<HostReading>, Duration) {
        let began = Instant::now();
        let mut readings = self.probe_all();
        loop {
            let usable: Vec<&HostReading> = readings.iter().filter(|r| r.usable()).collect();
            let included = must.is_none_or(|m| usable.iter().any(|r| r.host == m));
            if !usable.is_empty() && included {
                let first = (usable[0].height, usable[0].tip.clone());
                let agreed = usable.iter().all(|r| (r.height, r.tip.clone()) == first);
                if agreed && let (Some(h), Some(t)) = first {
                    return (Some((h, t)), readings, began.elapsed());
                }
            }
            if began.elapsed() >= within {
                return (None, readings, began.elapsed());
            }
            std::thread::sleep(Duration::from_millis(500));
            readings = self.probe_all();
        }
    }

    fn chain_progress(&mut self, rec: &mut ScenarioRecord) {
        let before = self.probe_all();
        let start_height = before
            .iter()
            .filter(|r| r.usable())
            .filter_map(|r| r.height)
            .max();
        let Some(start_height) = start_height else {
            rec.readings = before;
            rec.outcome = Outcome::Fail;
            rec.detail = "no host returned a readable height".to_string();
            return;
        };
        let miners = self
            .inventory
            .hosts
            .iter()
            .filter(|h| h.role == Role::Miner)
            .count();
        if miners == 0 {
            rec.readings = before;
            rec.outcome = Outcome::Skipped;
            rec.detail =
                "no host has role `miner`, so nothing in this fleet is expected to produce blocks"
                    .to_string();
            return;
        }

        let deadline = Duration::from_secs(self.inventory.deadlines.progress_secs);
        let began = Instant::now();
        loop {
            let now = self.probe_all();
            let best = now
                .iter()
                .filter(|r| r.usable())
                .filter_map(|r| r.height)
                .max()
                .unwrap_or(start_height);
            if best > start_height {
                let elapsed = began.elapsed().as_secs_f64();
                rec.readings = now;
                rec.outcome = Outcome::Pass;
                rec.agreed_height = Some(best);
                rec.sync_secs = Some(elapsed);
                rec.detail = format!(
                    "height {start_height} -> {best} in {elapsed:.1}s with {miners} miner(s)"
                );
                return;
            }
            if began.elapsed() >= deadline {
                rec.readings = now;
                rec.outcome = Outcome::Fail;
                rec.detail = format!(
                    "height stayed at {start_height} for {:.0}s with {miners} miner(s) configured",
                    began.elapsed().as_secs_f64()
                );
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn restart_recovery(&mut self, rec: &mut ScenarioRecord) {
        let Some(name) = self.first_started() else {
            rec.readings = self.probe_all();
            rec.outcome = Outcome::Skipped;
            rec.detail = self.why_none_actionable();
            return;
        };

        let before = self.probe_all();
        let target_tip = before
            .iter()
            .find(|r| r.host == name)
            .and_then(|r| r.tip.clone());
        let target_height = before
            .iter()
            .find(|r| r.host == name)
            .and_then(|r| r.height);

        // The clock starts HERE, before the restart is requested — not after the
        // process is known to be alive. `spawn` deliberately waits to see whether
        // the child survived, and excluding that wait would report a recovery
        // time shorter than the one an operator experiences.
        let began = Instant::now();
        if let Err(e) = self.restart(&name) {
            rec.readings = before;
            rec.errors.push(e.to_string());
            rec.outcome = Outcome::Fail;
            rec.detail = format!("{name} could not be restarted");
            return;
        }

        let deadline = Duration::from_secs(self.inventory.deadlines.restart_secs);
        let timeout = Duration::from_secs(self.inventory.deadlines.probe_secs);
        loop {
            let host = self
                .inventory
                .hosts
                .iter()
                .find(|h| h.name == name)
                .cloned()
                .expect("the name came from the inventory");
            let r = self.probe(&host, timeout);
            // Coming back and being readable are different events, and only the
            // second one is a recovery. A node that answers 503 is still starting,
            // or has come back broken; either way there is no height to compare,
            // so keep waiting and record that this is what happened.
            if r.answered() && !r.usable() {
                let note = format!(
                    "{name} answered while restarting but was not fit to read: {}",
                    r.error.as_deref().unwrap_or("no reason recorded")
                );
                if !rec.warnings.contains(&note) {
                    rec.warnings.push(note);
                }
            }
            if r.usable() {
                let elapsed = began.elapsed().as_secs_f64();
                let resumed = r.height;
                rec.sync_secs = Some(elapsed);
                rec.agreed_height = resumed;
                rec.agreed_tip = r.tip.clone();
                // The chain must come back, not merely the process. A node that
                // answers at height 0 after a restart has lost its chain, which
                // is a far worse outcome than one that did not come back at all.
                let kept = match (target_height, resumed) {
                    (Some(before), Some(after)) => after >= before,
                    _ => false,
                };
                rec.readings = self.probe_all();
                if kept {
                    rec.outcome = Outcome::Pass;
                    rec.detail = format!(
                        "{name} answered again in {elapsed:.1}s at height {} (was {}), tip {}",
                        resumed.map(|h| h.to_string()).unwrap_or_else(|| "?".into()),
                        target_height
                            .map(|h| h.to_string())
                            .unwrap_or_else(|| "?".into()),
                        trim(r.tip.as_deref().unwrap_or("?"), 16)
                    );
                } else {
                    rec.outcome = Outcome::Fail;
                    rec.errors.push(format!(
                        "{name} restarted at height {} having been at {} with tip {}",
                        resumed.map(|h| h.to_string()).unwrap_or_else(|| "?".into()),
                        target_height
                            .map(|h| h.to_string())
                            .unwrap_or_else(|| "?".into()),
                        trim(target_tip.as_deref().unwrap_or("?"), 16)
                    ));
                    rec.detail = format!("{name} came back without its chain");
                }
                return;
            }
            if began.elapsed() >= deadline {
                rec.readings = self.probe_all();
                rec.outcome = Outcome::Fail;
                // Which of the two failures this was, in the sentence itself: a
                // node that never answered and one that answered unreadably need
                // different things looked at.
                let last = rec.readings.iter().find(|x| x.host == name);
                let what = match last.map(|x| x.state) {
                    Some(HostState::Unhealthy) => "answered but was never fit to read within",
                    _ => "did not answer within",
                };
                rec.detail = format!(
                    "{name} {what} {:.0}s of being restarted",
                    began.elapsed().as_secs_f64()
                );
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    fn peer_loss(&mut self, rec: &mut ScenarioRecord) {
        if self.inventory.hosts.len() < 2 {
            rec.readings = self.probe_all();
            rec.outcome = Outcome::Skipped;
            rec.detail = format!(
                "this inventory has {} host(s); losing a peer needs at least 2",
                self.inventory.hosts.len()
            );
            return;
        }
        let Some(name) = self.best_to_remove() else {
            rec.readings = self.probe_all();
            rec.outcome = Outcome::Skipped;
            rec.detail = self.why_none_actionable();
            return;
        };

        let before = self.probe_all();
        let survivors: Vec<String> = self
            .inventory
            .hosts
            .iter()
            .filter(|h| h.name != name)
            .map(|h| h.name.clone())
            .collect();

        // Take it away, and confirm it went.
        if let Err(e) = self.stop_host(&name) {
            rec.readings = before;
            rec.errors.push(e.to_string());
            rec.outcome = Outcome::Fail;
            rec.detail = format!("{name} could not be taken away");
            return;
        }

        let departed_height = before
            .iter()
            .find(|r| r.host == name)
            .and_then(|r| r.height)
            .unwrap_or(0);

        // The fleet must not fall over because one node left.
        std::thread::sleep(Duration::from_secs(2));
        let during = self.probe_all();
        let still_up: Vec<&HostReading> = during
            .iter()
            .filter(|r| r.usable() && r.host != name)
            .collect();
        if still_up.len() != survivors.len() {
            for s in &survivors {
                if !still_up.iter().any(|r| &r.host == s) {
                    rec.errors
                        .push(format!("{s} stopped answering when {name} was taken away"));
                }
            }
            rec.readings = during;
            rec.outcome = Outcome::Fail;
            rec.detail = format!("removing {name} took other host(s) with it");
            if let Err(e) = self.start_host(&name) {
                rec.errors.push(e.to_string());
            }
            return;
        }

        // Let the survivors get *ahead* before the node comes back, so that
        // "caught up" measures a real catch-up rather than a fleet that never
        // moved. Without this the scenario passes in 0.0s having proved only
        // that a node which left an idle fleet rejoins an idle fleet.
        //
        // Bounded, and its absence is recorded rather than fatal: a fleet whose
        // only miner is the node we just took away cannot advance, and that is a
        // property of the inventory, not a defect.
        let advance_by = Duration::from_secs(self.inventory.deadlines.progress_secs);
        let waiting = Instant::now();
        let mut ahead = departed_height;
        while waiting.elapsed() < advance_by {
            ahead = self
                .probe_all()
                .iter()
                .filter(|r| r.usable() && r.host != name)
                .filter_map(|r| r.height)
                .max()
                .unwrap_or(departed_height);
            if ahead > departed_height {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        if ahead > departed_height {
            rec.warnings.push(format!(
                "the survivors reached height {ahead} while {name} was away (it left at \
                 {departed_height}), so the catch-up below is a real one"
            ));
        } else {
            rec.warnings.push(format!(
                "the survivors did not advance past height {departed_height} in {:.0}s, so this \
                 measures a rejoin rather than a catch-up — expected when the miner is the host \
                 being removed",
                waiting.elapsed().as_secs_f64()
            ));
        }

        // Put it back and let it catch up. The clock covers the restart itself.
        let began = Instant::now();
        if let Err(e) = self.start_host(&name) {
            rec.readings = during;
            rec.errors.push(e.to_string());
            rec.outcome = Outcome::Fail;
            rec.detail = format!("{name} could not be brought back");
            return;
        }
        let deadline = Duration::from_secs(self.inventory.deadlines.converge_secs);
        let (agreed, readings, _) = self.wait_converged_including(deadline, Some(&name));
        let waited = began.elapsed();
        rec.readings = readings;
        rec.sync_secs = Some(waited.as_secs_f64());
        match agreed {
            Some((height, tip)) => {
                rec.agreed_height = Some(height);
                rec.agreed_tip = Some(tip.clone());
                rec.outcome = Outcome::Pass;
                rec.detail = format!(
                    "{} survivor(s) kept serving without {name}; it rejoined and the fleet \
                     agreed at height {height} in {:.1}s",
                    survivors.len(),
                    waited.as_secs_f64()
                );
            }
            None => {
                rec.outcome = Outcome::Fail;
                rec.detail = format!(
                    "{name} was brought back but the fleet had not re-converged after {:.0}s",
                    waited.as_secs_f64()
                );
            }
        }
    }

    /// A node started here from an empty directory, allowed exactly one peer,
    /// reaching the established chain — or, with no `[join]`, joiners someone
    /// else started, reported as secondary evidence. See
    /// docs/testnet/Multi-Host-Validation.md.
    fn clean_join(&mut self, rec: &mut ScenarioRecord) {
        const JOINER: &str = "clean-joiner";
        let probe = Duration::from_secs(self.inventory.deadlines.probe_secs);
        let window = Duration::from_secs(self.inventory.deadlines.join_secs);
        let established: Vec<Host> = self
            .inventory
            .hosts
            .iter()
            .filter(|h| h.role != Role::Joiner)
            .cloned()
            .collect();
        let observed_hosts: Vec<Host> = self
            .inventory
            .hosts
            .iter()
            .filter(|h| h.role == Role::Joiner)
            .cloned()
            .collect();
        let spec = self.inventory.join.clone();
        if spec.is_none() && observed_hosts.is_empty() {
            rec.readings = self.probe_all();
            rec.outcome = Outcome::Skipped;
            rec.detail =
                "no `[join]` section and no host with role `joiner`: nothing to join".into();
            return;
        }

        // The established chain, before anything starts.
        let before: Vec<HostReading> = established.iter().map(|h| self.probe(h, probe)).collect();
        let peer_name = spec
            .as_ref()
            .map(|j| j.peer.clone())
            .or_else(|| established.first().map(|h| h.name.clone()))
            .unwrap_or_default();
        let Some(peer) = established.iter().find(|h| h.name == peer_name).cloned() else {
            rec.readings = self.probe_all();
            rec.outcome = Outcome::Skipped;
            rec.detail = "no established host to join".into();
            return;
        };
        let peer_before = before.iter().find(|r| r.host == peer.name).cloned();
        let Some(peer_now) = peer_before.filter(|r| r.usable()) else {
            rec.readings = self.probe_all();
            rec.outcome = Outcome::Skipped;
            rec.detail = format!(
                "the join peer {} is not readable, so there is nothing to compare to",
                peer.name
            );
            return;
        };
        let genesis = peer_now.genesis.clone().unwrap_or_default();
        let h0 = peer_now.height.unwrap_or(0);
        let min_height = spec
            .as_ref()
            .map(|j| j.min_height)
            .unwrap_or_else(default_min_height);
        let mut ev = JoinEvidence {
            mode: if spec.is_some() {
                "harness-started (authoritative)".into()
            } else {
                "observed only (secondary)".into()
            },
            joiner: if spec.is_some() {
                JOINER.into()
            } else {
                String::new()
            },
            join_peer: peer.name.clone(),
            peer_address: peer.p2p.clone().unwrap_or_default(),
            peer_class: self
                .scope
                .hosts
                .iter()
                .find(|s| s.host == peer.name)
                .map(|s| s.class),
            directory: None,
            config_readback: None,
            start_line: None,
            peers_configured: None,
            first: None,
            genesis: Some(genesis.clone()),
            baseline_height: Some(h0),
            baseline_tip: peer_now.tip.clone(),
            min_height,
            timeline: Vec::new(),
            agreed_height: None,
            agreed_tip: None,
            agreed_after_secs: None,
            established: Vec::new(),
            log_excerpt: Vec::new(),
            scope_statement: String::new(),
            observed: Vec::new(),
            seed_list: None,
        };
        ev.scope_statement = join_scope_statement(ev.peer_class);
        // With a published list, the clean node's way in is the whole list, and
        // what a pass shows depends on every entry, not on one peer.
        let list = self.seed_list.clone();
        if let Some(list) = &list {
            let entries: Vec<SeedListEntry> = list
                .hosts
                .iter()
                .map(|(entry, host)| SeedListEntry {
                    entry: entry.clone(),
                    host: host.clone(),
                    class: entry_ip(entry).map_or(AddrClass::Unresolved, classify_ip),
                })
                .collect();
            ev.scope_statement = list_scope_statement(&entries);
            ev.seed_list = Some(SeedListEvidence {
                path: list.path.display().to_string(),
                sha256: list.sha256.clone(),
                network: list.network.clone(),
                seeds: list.seeds.clone(),
                relay_peers: list.relay_peers.clone(),
                entries,
                bind: list.bind.to_string(),
                check: Vec::new(),
                check_peers: None,
                start_peers: None,
            });
        }
        let fail = |rec: &mut ScenarioRecord, ev: JoinEvidence, why: String| {
            rec.outcome = Outcome::Fail;
            rec.detail = why;
            rec.join = Some(ev);
        };
        if peer_now.network.as_deref() != Some(self.inventory.network.as_str()) {
            rec.readings = self.probe_all();
            return fail(
                rec,
                ev,
                format!(
                    "the join peer {} reports network {:?}, not {}",
                    peer.name, peer_now.network, self.inventory.network
                ),
            );
        }
        // The genesis trap: a network with nothing past genesis gives a clean node
        // nothing to catch up to, and agreeing at height 0 proves nothing.
        if h0 < min_height {
            rec.readings = self.probe_all();
            rec.outcome = Outcome::Skipped;
            rec.detail = format!(
                "the join peer {} is at height {h0}, below join.min_height {min_height}: a clean \
                 node agreeing with a network at genesis would prove nothing",
                peer.name
            );
            rec.join = Some(ev);
            return;
        }

        // The heights and tips the established nodes report, round by round.
        let mut history: JoinHistory = BTreeMap::new();
        record_history(&mut history, &before, &genesis);

        // The clean node, when this run starts one.
        let mut joiner: Option<(Host, PathBuf)> = None;
        if let Some(spec) = &spec {
            // veltris-node accepts only IP-address peers in node.toml. A name here
            // would make the clean node's configuration invalid; resolving it
            // quietly would hide that from the report.
            let addr = ev.peer_address.clone();
            let is_ip = addr.parse::<std::net::SocketAddr>().is_ok()
                || addr
                    .trim_matches(|c| c == '[' || c == ']')
                    .parse::<IpAddr>()
                    .is_ok();
            if !is_ip {
                rec.readings = self.probe_all();
                rec.outcome = Outcome::Skipped;
                rec.detail = format!(
                    "the join peer's p2p address `{addr}` is not an IP address, and veltris-node \
                     accepts only IP-address peers in node.toml — give {} an IP `p2p` to run \
                     clean-join",
                    peer.name
                );
                rec.join = Some(ev);
                return;
            }
            let Some(binary) = self.binary.clone() else {
                rec.readings = self.probe_all();
                rec.outcome = Outcome::Skipped;
                rec.detail = "veltris-node is not beside this binary or on PATH, so no clean node \
                              can be started"
                    .into();
                rec.join = Some(ev);
                return;
            };
            let root = spec.root.clone().unwrap_or_else(std::env::temp_dir);
            let name = format!("veltris-clean-join-{}", hex::encode(&run_id()[..6]));
            let dir = match create_join_dir(&root, &name) {
                Ok(d) => d,
                Err(e) => {
                    rec.readings = self.probe_all();
                    return fail(rec, ev, e);
                }
            };
            ev.directory = Some(dir.display().to_string());
            // The validation node this harness creates is disposable: its
            // wallet policy is chosen explicitly, never defaulted (M-13
            // OPEN-2), and so is its network. `init` with no `--network` takes
            // whichever network the build can serve, which is not necessarily
            // the one this inventory describes: once the public testnet's
            // ceremony has happened it is the public one, and the clean node
            // would then be asked to join a fleet it can never agree with.
            // Naming the inventory's network keeps the node's own judgement of
            // it -- `init` still refuses an unknown, locked or unavailable
            // network, and the refusal is reported just below -- and nothing
            // here rewrites the configuration after initialization.
            match Command::new(&binary)
                .args([
                    "init",
                    "--network",
                    self.inventory.network.as_str(),
                    "--wallet-encryption",
                    "none",
                    "--dir",
                ])
                .arg(&dir)
                .stdin(Stdio::null())
                .output()
            {
                Ok(o) if o.status.success() => {}
                Ok(o) => {
                    rec.readings = self.probe_all();
                    return fail(
                        rec,
                        ev,
                        format!(
                            "veltris-node init failed: {}",
                            String::from_utf8_lossy(&o.stderr).trim()
                        ),
                    );
                }
                Err(e) => {
                    rec.readings = self.probe_all();
                    return fail(rec, ev, format!("could not run veltris-node init: {e}"));
                }
            }
            let ports = free_local_ports(3);
            let peer_addr = ev.peer_address.clone();
            let written = match &list {
                Some(list) => write_joiner_list_config(&dir, list, ports[2]),
                None => write_joiner_config(&dir, &peer_addr, (ports[0], ports[1], ports[2])),
            };
            let readback = match written {
                Ok(r) => r,
                Err(e) => {
                    rec.readings = self.probe_all();
                    return fail(rec, ev, e);
                }
            };
            ev.config_readback = Some(readback.clone());
            if let Some(list) = &list {
                // The published list, verbatim, and the node's own verdict on it.
                if let Some(why) = judge_list_config(&binary, &dir, &readback, list, &mut ev) {
                    rec.readings = self.probe_all();
                    return fail(rec, ev, why);
                }
            // Path isolation, from the file as written: no seeds, and exactly the
            // one peer. Anything else could let it reach the chain another way.
            } else if !readback.seeds.is_empty() || readback.peers != [peer_addr.clone()] {
                rec.readings = self.probe_all();
                return fail(
                    rec,
                    ev,
                    format!(
                        "the clean node's configuration is not isolated to {peer_addr}: peers {:?}, \
                         seeds {:?}",
                        readback.peers, readback.seeds
                    ),
                );
            }
            let (p2p, relay) = match &list {
                Some(list) => (
                    std::net::SocketAddr::new(list.bind, DEFAULT_P2P_PORT).to_string(),
                    std::net::SocketAddr::new(list.bind, DEFAULT_RELAY_PORT).to_string(),
                ),
                None => (
                    format!("127.0.0.1:{}", ports[0]),
                    format!("127.0.0.1:{}", ports[1]),
                ),
            };
            let host = Host {
                name: JOINER.into(),
                role: Role::Follower,
                observe: format!("http://127.0.0.1:{}", ports[2]),
                p2p: Some(p2p),
                relay: Some(relay),
                dir: None,
                control: None,
                local_commands: None,
                faucet: None,
            };
            if let Err(e) = self.spawn(JOINER, &dir, &binary) {
                rec.readings = self.probe_all();
                return fail(rec, ev, e.to_string());
            }
            self.actions.push(match &list {
                Some(list) => format!(
                    "started a clean node {JOINER} in {} with only the published seed list {} \
                     (sha256 {}): seeds {:?}, relay_peers {:?}, no peers, listening on {} at \
                     {DEFAULT_P2P_PORT}/{DEFAULT_RELAY_PORT}",
                    dir.display(),
                    list.path.display(),
                    list.sha256,
                    list.seeds,
                    list.relay_peers,
                    list.bind
                ),
                None => format!(
                    "started a clean node {JOINER} in {} with its only peer {peer_addr}",
                    dir.display()
                ),
            });
            joiner = Some((host, dir));
        }

        // Watch until it agrees, or the window closes. Established nodes and any
        // observed joiners are read every round; nothing is done to them.
        let began = Instant::now();
        let mut observed: BTreeMap<String, ObservedJoiner> = observed_hosts
            .iter()
            .map(|h| {
                (
                    h.name.clone(),
                    ObservedJoiner {
                        host: h.name.clone(),
                        first: None,
                        last: None,
                        agreed: false,
                        note: String::new(),
                    },
                )
            })
            .collect();
        let mut mismatch: Option<String> = None;
        let mut identity_error: Option<String> = None;
        let mut exited: Option<String> = None;
        loop {
            let secs = began.elapsed().as_secs_f64();
            let round: Vec<HostReading> =
                established.iter().map(|h| self.probe(h, probe)).collect();
            record_history(&mut history, &round, &genesis);
            if let Some((host, _)) = &joiner {
                if let Some(child) = self.started.get_mut(JOINER)
                    && let Ok(Some(status)) = child.try_wait()
                {
                    exited = Some(format!("the clean node exited ({status})"));
                    break;
                }
                let r = self.probe(host, probe);
                if r.usable() {
                    if r.genesis.as_deref() != Some(genesis.as_str())
                        || r.network.as_deref() != Some(self.inventory.network.as_str())
                    {
                        // Network ids and a fixed label, never a
                        // genesis. The comparison above uses the full values;
                        // a genesis hash is confidential until its reveal, and
                        // a truncation of one is not a sanitization, so no
                        // form of it is reported here.
                        identity_error = Some(format!(
                            "the clean node reports network {:?}, not {}, and its genesis {} \
                             the network's",
                            r.network,
                            self.inventory.network,
                            if r.genesis.as_deref() == Some(genesis.as_str()) {
                                "matches"
                            } else {
                                "differs from"
                            }
                        ));
                        break;
                    }
                    let sample = JoinSample {
                        secs,
                        height: r.height,
                        tip: r.tip.clone(),
                    };
                    if ev.first.is_none() {
                        ev.first = Some(sample.clone());
                        ev.peers_configured = r.peers_configured;
                    }
                    if ev.timeline.last().map(|t| (t.height, t.tip.clone()))
                        != Some((r.height, r.tip.clone()))
                    {
                        ev.timeline.push(sample);
                    }
                    if let (Some(h), Some(t)) = (r.height, r.tip.as_deref()) {
                        match judge_join_point(h, t, h0, &history) {
                            JoinPoint::Agreed => {
                                ev.agreed_height = Some(h);
                                ev.agreed_tip = Some(t.to_string());
                                ev.agreed_after_secs = Some(secs);
                            }
                            JoinPoint::Mismatch => {
                                mismatch = Some(format!(
                                    "at height {h} the clean node's tip is {}, which no established \
                                     node reported at that height",
                                    trim(t, 16)
                                ));
                            }
                            JoinPoint::Behind => {}
                        }
                    }
                }
            }
            for h in &observed_hosts {
                let r = self.probe(h, probe);
                if !r.usable() {
                    continue;
                }
                let o = observed.get_mut(&h.name).expect("one per joiner");
                let sample = JoinSample {
                    secs,
                    height: r.height,
                    tip: r.tip.clone(),
                };
                if o.first.is_none() {
                    o.first = Some(sample.clone());
                }
                o.last = Some(sample);
                if let (Some(hh), Some(t)) = (r.height, r.tip.as_deref())
                    && r.genesis.as_deref() == Some(genesis.as_str())
                    && judge_join_point(hh, t, h0, &history) == JoinPoint::Agreed
                {
                    o.agreed = true;
                }
            }
            let joiner_done = joiner.is_none() || ev.agreed_height.is_some();
            let observed_done = observed.values().all(|o| o.agreed);
            if (joiner_done && observed_done) || began.elapsed() >= window {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        let elapsed = began.elapsed().as_secs();

        // With a published list, blocks are half the bootstrap. While the clean
        // node is still running, the tx-relay proof is run with it as one more
        // receiver: one faucet payout, and the clean node must serve that exact
        // transaction, which it can only have pulled through the relay peers the
        // list gave it.
        let mut relay_proof: Option<(Outcome, String)> = None;
        if let (Some(_), Some((host, _))) = (&list, &joiner)
            && exited.is_none()
            && identity_error.is_none()
            && ev.agreed_height.is_some()
        {
            let mut relay = ScenarioRecord::new(Scenario::TxRelay);
            let joiner_relay = host.relay.clone().unwrap_or_default();
            self.tx_relay_with(&mut relay, Some((host.name.clone(), joiner_relay)));
            rec.warnings.append(&mut relay.warnings);
            rec.errors.append(&mut relay.errors);
            rec.relay = relay.relay;
            relay_proof = Some((relay.outcome, relay.detail));
        }

        // Stop the clean node, keep its directory, and take its own account of
        // where it started and how it synchronized.
        if let Some((_, dir)) = &joiner {
            if let Some(child) = self.started.remove(JOINER) {
                stop_gracefully(child);
            }
            let log = std::fs::read_to_string(child_log(dir)).unwrap_or_default();
            if let Some((line, _, _)) = parse_start_line(&log) {
                ev.start_line = Some(line);
            }
            ev.log_excerpt = sync_log_excerpt(&log);
            if let Some(sl) = ev.seed_list.as_mut() {
                sl.start_peers = parse_peer_counts(&log);
            }
        }
        for o in observed.values_mut() {
            o.note = match &o.first {
                Some(JoinSample {
                    height: Some(0), ..
                }) => "observed (secondary): first seen at \
                     genesis, but this harness did not create its directory, so an empty start \
                     is not established"
                    .into(),
                Some(JoinSample {
                    height: Some(h), ..
                }) => format!(
                    "observed (secondary): already at height {h} when first seen — not a clean \
                     start"
                ),
                _ => "observed (secondary): never readable".into(),
            };
        }
        ev.observed = observed.into_values().collect();

        // Nothing established may have been restarted or rewound.
        let after: Vec<HostReading> = established.iter().map(|h| self.probe(h, probe)).collect();
        let mut integrity: Vec<String> = Vec::new();
        for h in &established {
            let b = before.iter().find(|r| r.host == h.name);
            let a = after.iter().find(|r| r.host == h.name);
            let (ub, hb) = (b.and_then(|r| r.uptime_secs), b.and_then(|r| r.height));
            let (ua, ha) = (a.and_then(|r| r.uptime_secs), a.and_then(|r| r.height));
            let verdict = match integrity_verdict(ub, hb, ua, ha, elapsed) {
                Ok(()) => "unchanged".to_string(),
                Err(e) => {
                    integrity.push(format!("{}: {e}", h.name));
                    e
                }
            };
            ev.established.push(EstablishedCheck {
                host: h.name.clone(),
                uptime_before: ub,
                height_before: hb,
                uptime_after: ua,
                height_after: ha,
                verdict,
            });
        }
        rec.readings = self.probe_all();

        // Observed joiners alone never make the proof.
        let Some((_, _)) = &joiner else {
            let agreed = ev.observed.iter().filter(|o| o.agreed).count();
            rec.outcome = Outcome::Skipped;
            rec.detail = format!(
                "no `[join]` section, so no clean node was started: {agreed} of {} observed \
                 joiner(s) agreed with the established chain — secondary evidence only; the \
                 clean-start proof needs a harness-started joiner",
                ev.observed.len()
            );
            rec.join = Some(ev);
            return;
        };

        // The verdict, most fundamental reason first.
        // One peer, or every distinct entry of the published list: the node
        // counts `seeds` and `peers` together, once each.
        let expected_peers = list
            .as_ref()
            .map_or(1, |l| l.seeds.iter().collect::<BTreeSet<_>>().len() as u64);
        let start = ev
            .start_line
            .as_deref()
            .and_then(|l| parse_start_line(l).map(|(_, h, t)| (h, t)));
        let reason = if let Some(e) = exited {
            Some(e)
        } else if let Some(e) = identity_error {
            Some(e)
        } else if start.is_none() {
            Some("the clean node never stated its starting chain in its log".to_string())
        } else if start
            .as_ref()
            .is_some_and(|(h, t)| *h != 0 || *t != genesis)
        {
            let (h, t) = start.clone().unwrap_or_default();
            Some(format!(
                "the clean node did not start at genesis: it started at height {h} tip {}",
                trim(&t, 16)
            ))
        } else if ev.first.is_none() {
            // Diagnostic only: a node never readable also has no
            // `peers_configured`, and fails the next check anyway — this says
            // what actually happened.
            Some(format!(
                "the clean node never became readable on its operator surface ({}) within {}s",
                joiner
                    .as_ref()
                    .map(|(h, _)| h.observe.as_str())
                    .unwrap_or("?"),
                window.as_secs()
            ))
        } else if ev.peers_configured != Some(expected_peers) {
            Some(format!(
                "the clean node reports {:?} configured peer(s), not exactly {expected_peers}",
                ev.peers_configured
            ))
        } else if let Some(why) = ev.seed_list.as_ref().and_then(start_peers_problem) {
            Some(why)
        } else if !integrity.is_empty() {
            Some(format!(
                "an established node changed during the join: {}",
                integrity.join("; ")
            ))
        } else if ev.agreed_height.is_none() {
            let top = ev
                .timeline
                .iter()
                .filter_map(|t| t.height)
                .max()
                .unwrap_or(0);
            Some(match (&mismatch, top) {
                (Some(m), _) => m.clone(),
                (None, 0) if list.is_some() => format!(
                    "the clean node never left genesis in {}s — the published seed list gave it \
                     nothing",
                    window.as_secs()
                ),
                (None, 0) => format!(
                    "the clean node never left genesis in {}s — its only peer, {}, gave it nothing",
                    window.as_secs(),
                    ev.peer_address
                ),
                (None, h) => format!(
                    "the clean node reached height {h} but not the established chain at or above \
                     {h0} within {}s",
                    window.as_secs()
                ),
            })
        } else if let Some((Outcome::Fail, detail)) = &relay_proof {
            Some(format!(
                "the clean node reached the chain from the published seed list, but transaction \
                 relay did not: {detail}"
            ))
        } else {
            None
        };
        for e in &integrity {
            rec.errors.push(e.clone());
        }
        if let Some(m) = &mismatch {
            rec.warnings.push(m.clone());
        }
        match (reason, &list) {
            (Some(why), _) => fail(rec, ev, why),
            // Blocks without relay is half a bootstrap: never a pass. Only a
            // relay proof that could not be made at all — no faucet, or a faucet
            // that would not pay — lands here, and says which.
            (None, Some(_)) if !matches!(relay_proof, Some((Outcome::Pass, _))) => {
                rec.outcome = Outcome::Skipped;
                rec.agreed_height = ev.agreed_height;
                rec.agreed_tip = ev.agreed_tip.clone();
                rec.detail = format!(
                    "a clean node started at genesis with only the published seed list reached \
                     height {} tip {}, but transaction relay could not be tested: {}",
                    ev.agreed_height.unwrap_or(0),
                    trim(ev.agreed_tip.as_deref().unwrap_or("?"), 16),
                    relay_proof
                        .as_ref()
                        .map_or("it was not attempted", |(_, d)| d.as_str())
                );
                rec.join = Some(ev);
            }
            (None, Some(list)) => {
                rec.outcome = Outcome::Pass;
                rec.sync_secs = ev.agreed_after_secs;
                rec.agreed_height = ev.agreed_height;
                rec.agreed_tip = ev.agreed_tip.clone();
                rec.detail = format!(
                    "a clean node started at genesis with only the published seed list {} \
                     (sha256 {}, {} seed(s), dialled {}) reached height {} tip {} (baseline {h0}) \
                     in {:.1}s, and served the faucet's transaction through relay: {}; {}",
                    list.path.display(),
                    trim(&list.sha256, 16),
                    list.seeds.len(),
                    ev.seed_list.as_ref().and_then(|s| s.start_peers).map_or(
                        "?".into(),
                        |c| format!("{} for blocks, {} for relay", c.blocks, c.relay)
                    ),
                    ev.agreed_height.unwrap_or(0),
                    trim(ev.agreed_tip.as_deref().unwrap_or("?"), 16),
                    ev.agreed_after_secs.unwrap_or(0.0),
                    relay_proof.as_ref().map_or("", |(_, d)| d.as_str()),
                    ev.scope_statement
                );
                rec.join = Some(ev);
            }
            (None, None) => {
                rec.outcome = Outcome::Pass;
                rec.sync_secs = ev.agreed_after_secs;
                rec.agreed_height = ev.agreed_height;
                rec.agreed_tip = ev.agreed_tip.clone();
                rec.detail = format!(
                    "a clean node started at genesis, with {} as its only peer, reached height {} \
                     tip {} (baseline {h0}) in {:.1}s; {}",
                    ev.join_peer,
                    ev.agreed_height.unwrap_or(0),
                    trim(ev.agreed_tip.as_deref().unwrap_or("?"), 16),
                    ev.agreed_after_secs.unwrap_or(0.0),
                    ev.scope_statement
                );
                rec.join = Some(ev);
            }
        }
    }

    /// One transaction, created once by the origin's faucet, and every other
    /// node seen holding it — asked through the relay protocol, as a peer would
    /// ask, never told. See docs/testnet/Multi-Host-Validation.md.
    fn tx_relay(&mut self, rec: &mut ScenarioRecord) {
        self.tx_relay_with(rec, None);
    }

    /// [`Self::tx_relay`], with one more receiver that is not in the inventory:
    /// `(name, relay address)`. `clean-join --seed-list` adds its clean node.
    fn tx_relay_with(&mut self, rec: &mut ScenarioRecord, extra: Option<(String, String)>) {
        let probe = Duration::from_secs(self.inventory.deadlines.probe_secs);
        let window = Duration::from_secs(self.inventory.deadlines.relay_secs);
        let skip = |rec: &mut ScenarioRecord, why: String| {
            rec.outcome = Outcome::Skipped;
            rec.detail = why;
        };

        // Who creates it, and who must be seen holding it.
        let Some(origin) = self
            .inventory
            .hosts
            .iter()
            .find(|h| h.role == Role::Faucet && h.faucet.is_some())
            .cloned()
        else {
            rec.readings = self.probe_all();
            return skip(
                rec,
                "no host has role `faucet` and a `faucet` URL, so nothing can create a \
                 transaction"
                    .into(),
            );
        };
        let Some(origin_relay) = origin.relay.clone() else {
            rec.readings = self.probe_all();
            return skip(
                rec,
                format!(
                    "{} has no `relay` address, so it cannot be confirmed to hold the \
                     transaction it creates",
                    origin.name
                ),
            );
        };
        let mut receivers: Vec<(String, String)> = self
            .inventory
            .hosts
            .iter()
            .filter(|h| h.name != origin.name)
            .filter_map(|h| h.relay.clone().map(|r| (h.name.clone(), r)))
            .collect();
        receivers.extend(extra);
        for h in self
            .inventory
            .hosts
            .iter()
            .filter(|h| h.name != origin.name && h.relay.is_none())
        {
            rec.warnings.push(format!(
                "{}: no `relay` address, so it is not checked",
                h.name
            ));
        }
        if receivers.is_empty() {
            rec.readings = self.probe_all();
            return skip(
                rec,
                "no other host has a `relay` address to be asked".into(),
            );
        }
        let Some(network) = address_network(&self.inventory.network) else {
            rec.readings = self.probe_all();
            return skip(
                rec,
                format!(
                    "no address format is known for network `{}`",
                    self.inventory.network
                ),
            );
        };
        let before = self.probe_all();
        let faucet = url_endpoint(origin.faucet.as_deref().unwrap_or_default())
            .expect("validated with the inventory");

        // The faucet must be able to pay before it is asked to.
        match get(&faucet, "/status", probe) {
            Err(e) => {
                rec.readings = before;
                rec.outcome = Outcome::Fail;
                rec.detail = format!("{}'s faucet did not answer", origin.name);
                rec.errors.push(e);
                return;
            }
            Ok((200, body)) => {
                let state = json_str(&body, "state").unwrap_or_else(|| "?".into());
                if body.contains("\"dry_run\":true") {
                    rec.readings = before;
                    return skip(
                        rec,
                        format!(
                            "{}'s faucet is in dry-run, so nothing would be broadcast",
                            origin.name
                        ),
                    );
                }
                if !body.contains("\"paying\":true") {
                    let detail = json_str(&body, "detail").unwrap_or_default();
                    rec.readings = before;
                    return skip(
                        rec,
                        format!(
                            "{}'s faucet is not paying (state {state}): {detail}",
                            origin.name
                        ),
                    );
                }
            }
            Ok((503, body)) => {
                rec.readings = before;
                return skip(
                    rec,
                    format!(
                        "{}'s faucet is unavailable: {}",
                        origin.name,
                        snippet(&body)
                    ),
                );
            }
            Ok((code, body)) => {
                rec.readings = before;
                rec.outcome = Outcome::Fail;
                rec.detail = format!(
                    "{}'s `faucet` URL answered {code}, which is not a faucet status: {}",
                    origin.name,
                    snippet(&body)
                );
                return;
            }
        }

        // Exactly one request, to the origin's faucet. Nothing else is ever sent
        // a transaction by this harness.
        let run_id = run_id();
        let recipient = unspendable_address(network, &run_id);
        let request_id = format!("multihost-tx-relay-{}", hex::encode(&run_id[..8]));
        let body = format!("{{\"address\":\"{recipient}\",\"request_id\":\"{request_id}\"}}");
        let asked = Instant::now();
        let answer = http(&faucet, "POST", "/request", Some(&body), probe);
        let took = asked.elapsed().as_secs_f64();
        let (code, reply) = match answer {
            Ok(a) => a,
            Err(e) => {
                // Left in `self.actions` for `run_one` to collect with the rest:
                // moving it into the record here was overwritten there, and the
                // attempt and its reason vanished from the report.
                self.actions.push(format!(
                    "request payout from {}: POST /request -> {e} after {took:.1}s",
                    origin.name
                ));
                rec.errors
                    .push(format!("POST /request to {}'s faucet: {e}", origin.name));
                rec.readings = before;
                rec.outcome = Outcome::Fail;
                rec.detail = format!("{}'s faucet did not answer the request", origin.name);
                return;
            }
        };
        let status = json_str(&reply, "status").unwrap_or_default();
        self.actions.push(format!(
            "request payout from {} to {recipient} (request_id {request_id}): POST /request -> \
             {code} {status} in {took:.1}s",
            origin.name
        ));
        let txid_hex = match status.as_str() {
            "granted" | "replayed" => match json_str(&reply, "txid") {
                Some(t) => t,
                None => {
                    rec.readings = before;
                    return skip(
                        rec,
                        format!("{}'s faucet replayed a request it never paid", origin.name),
                    );
                }
            },
            "dry-run" => {
                rec.readings = before;
                return skip(
                    rec,
                    format!(
                        "{}'s faucet is in dry-run; nothing was broadcast",
                        origin.name
                    ),
                );
            }
            "refused" => {
                rec.readings = before;
                return skip(
                    rec,
                    format!(
                        "{}'s faucet refused ({}): {}",
                        origin.name,
                        json_str(&reply, "reason").unwrap_or_default(),
                        json_str(&reply, "message").unwrap_or_default()
                    ),
                );
            }
            "unavailable" => {
                rec.readings = before;
                return skip(
                    rec,
                    format!(
                        "{}'s faucet is unavailable ({}): {}",
                        origin.name,
                        json_str(&reply, "state").unwrap_or_default(),
                        json_str(&reply, "detail").unwrap_or_default()
                    ),
                );
            }
            _ => {
                rec.readings = before;
                rec.outcome = Outcome::Fail;
                rec.detail = format!(
                    "{}'s faucet answered {code} with something that is not a faucet reply: {}",
                    origin.name,
                    snippet(&reply)
                );
                return;
            }
        };
        let Some(txid) = parse_txid(&txid_hex) else {
            rec.readings = before;
            rec.outcome = Outcome::Fail;
            rec.detail = format!("the faucet's txid `{txid_hex}` is not 32 bytes of hex");
            return;
        };
        let granted = Instant::now();
        let mut evidence = RelayEvidence {
            txid: txid_hex.clone(),
            origin: origin.name.clone(),
            faucet_status: status.clone(),
            recipient: recipient.clone(),
            origin_held_after_secs: None,
            receivers: Vec::new(),
        };

        // The origin first: a transaction its own node never held cannot have
        // been relayed by it, and saying so separates a faucet problem from a
        // relay problem.
        let mut origin_bytes = None;
        let mut last = String::new();
        while granted.elapsed() < window {
            match ask_for_tx(&origin_relay, &txid, probe) {
                Ok(TxAnswer::Found(bytes)) if tx_matches(&bytes, &txid) => {
                    origin_bytes = Some(bytes);
                    break;
                }
                Ok(a) => last = a.label(),
                Err(e) => last = format!("unreachable: {e}"),
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let Some(origin_bytes) = origin_bytes else {
            rec.readings = self.probe_all();
            rec.relay = Some(evidence);
            rec.outcome = Outcome::Fail;
            rec.detail = format!(
                "the faucet granted {} but the originating node {} never held it within {}s \
                 (last answer: {last})",
                trim(&txid_hex, 16),
                origin.name,
                window.as_secs()
            );
            return;
        };
        evidence.origin_held_after_secs = Some(granted.elapsed().as_secs_f64());
        // The receivers get a full window of their own, from the moment the
        // origin is known to hold it: time the origin took is not time a
        // receiver had. `after_secs` is still measured from the grant.
        let observing = Instant::now();

        // Every receiver, asked independently, until each has served the origin's
        // transaction or the window closes.
        let mut state: Vec<ReceiverEvidence> = receivers
            .iter()
            .map(|(host, relay)| ReceiverEvidence {
                host: host.clone(),
                relay: relay.clone(),
                observed: false,
                after_secs: None,
                polls: 0,
                last_answer: "not asked".into(),
                class: self
                    .scope
                    .hosts
                    .iter()
                    .find(|s| &s.host == host)
                    .map(|s| s.class),
                method: RELAY_METHOD.to_string(),
            })
            .collect();
        while observing.elapsed() < window && state.iter().any(|r| !r.observed) {
            for r in state.iter_mut().filter(|r| !r.observed) {
                r.polls += 1;
                r.last_answer = match ask_for_tx(&r.relay, &txid, probe) {
                    Ok(TxAnswer::Found(bytes))
                        if bytes == origin_bytes && tx_matches(&bytes, &txid) =>
                    {
                        r.observed = true;
                        r.after_secs = Some(granted.elapsed().as_secs_f64());
                        "found".into()
                    }
                    Ok(TxAnswer::Found(bytes)) => format!(
                        "mismatch: served {} byte(s) that are not the origin's transaction{}",
                        bytes.len(),
                        if tx_matches(&bytes, &txid) {
                            " (same txid, different bytes)"
                        } else {
                            ""
                        }
                    ),
                    Ok(a) => a.label(),
                    Err(e) => format!("unreachable: {e}"),
                };
            }
            if state.iter().all(|r| r.observed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }

        let after = self.probe_all();
        for r in state.iter().filter(|r| !r.observed) {
            let h0 = before
                .iter()
                .find(|x| x.host == r.host)
                .and_then(|x| x.height);
            let h1 = after
                .iter()
                .find(|x| x.host == r.host)
                .and_then(|x| x.height);
            if let (Some(a), Some(b)) = (h0, h1)
                && b > a
            {
                rec.warnings.push(format!(
                    "{}: its chain advanced from {a} to {b} during the window; if a block carried \
                     the transaction first, it left the mempool before it was seen there — \
                     block propagation is not transaction relay, so this is not counted",
                    r.host
                ));
            }
        }
        let seen = state.iter().filter(|r| r.observed).count();
        let origin_ip = self
            .scope
            .hosts
            .iter()
            .find(|s| s.host == origin.name)
            .and_then(|s| s.resolved.first().cloned());
        let crossed = state
            .iter()
            .filter(|r| r.observed)
            .filter(|r| {
                self.scope.hosts.iter().any(|s| {
                    s.host == r.host
                        && matches!(s.class, AddrClass::Public | AddrClass::Private)
                        && s.resolved.first() != origin_ip.as_ref()
                })
            })
            .count();
        rec.sync_secs = state.iter().filter_map(|r| r.after_secs).reduce(f64::max);
        rec.readings = after;
        evidence.receivers = state;
        let total = evidence.receivers.len();
        if seen == total {
            rec.outcome = Outcome::Pass;
            rec.detail = format!(
                "txid {} from {} held by {seen} of {total} receiver(s) within {:.1}s; {crossed} of \
                 them on a non-loopback p2p address other than the origin's",
                trim(&txid_hex, 16),
                origin.name,
                rec.sync_secs.unwrap_or(0.0)
            );
        } else {
            rec.outcome = Outcome::Fail;
            for r in evidence.receivers.iter().filter(|r| !r.observed) {
                rec.errors.push(format!(
                    "{} never served it in {} poll(s) over {}s; last answer: {}",
                    r.host,
                    r.polls,
                    window.as_secs(),
                    r.last_answer
                ));
            }
            rec.detail = format!(
                "txid {} from {} held by only {seen} of {total} receiver(s) within {}s",
                trim(&txid_hex, 16),
                origin.name,
                window.as_secs()
            );
        }
        rec.relay = Some(evidence);
    }

    /// Whether a lifecycle scenario may stop and start this host now: one this
    /// harness started, or a remote one with `--allow-control` given.
    fn can_act_on(&self, host: &Host) -> bool {
        self.started.contains_key(&host.name) || (self.allow_control && host.remote_controllable())
    }

    /// The hosts a lifecycle scenario may act on, in order: the `--target`
    /// hosts when given, otherwise the inventory.
    fn actionable(&self) -> Vec<&Host> {
        let hosts: Vec<&Host> = if self.targets.is_empty() {
            self.inventory.hosts.iter().collect()
        } else {
            self.targets
                .iter()
                .filter_map(|t| self.inventory.hosts.iter().find(|h| &h.name == t))
                .collect()
        };
        hosts.into_iter().filter(|h| self.can_act_on(h)).collect()
    }

    /// Why no host can be acted on, in the words an operator needs.
    fn why_none_actionable(&self) -> String {
        let remote = self
            .inventory
            .hosts
            .iter()
            .filter(|h| h.remote_controllable())
            .count();
        if !self.targets.is_empty() {
            return format!(
                "none of the --target host(s) ({}) can be acted on: a local one must have been \
                 started by this harness (--start-local), a remote one needs --allow-control",
                self.targets.join(", ")
            );
        }
        if remote > 0 && !self.allow_control {
            return format!(
                "{remote} host(s) have remote control configured, but it is used only with \
                 --allow-control; without it this harness never stops a node it did not start"
            );
        }
        "no host in this inventory was started by this harness or has remote control, so \
         none can be stopped. Give a host a `dir` and run with --start-local, or give it \
         `control` and run with --allow-control."
            .to_string()
    }

    /// The host to restart: the first actionable one.
    fn first_started(&self) -> Option<String> {
        self.actionable().first().map(|h| h.name.clone())
    }

    /// Which actionable host to take away, when the point is to watch the rest
    /// carry on.
    ///
    /// A non-miner, if there is one. Removing the only miner leaves a fleet that
    /// cannot produce a block, so the node rejoins a chain that never moved and
    /// the measurement is a rejoin rather than a catch-up — true, and much weaker
    /// evidence. Taking a follower instead leaves the miner working, so the
    /// survivors get ahead and the catch-up is real. A `--target` is taken as
    /// given: the operator chose it.
    fn best_to_remove(&self) -> Option<String> {
        let hosts = self.actionable();
        if !self.targets.is_empty() {
            return hosts.first().map(|h| h.name.clone());
        }
        hosts
            .iter()
            .find(|h| h.role != Role::Miner)
            .or_else(|| hosts.first())
            .map(|h| h.name.clone())
    }

    fn host(&self, name: &str) -> Result<Host, OpsError> {
        self.inventory
            .hosts
            .iter()
            .find(|h| h.name == name)
            .cloned()
            .ok_or_else(|| OpsError::Fleet(format!("no host named {name}")))
    }

    /// Stop one host, and confirm it stopped.
    ///
    /// A local child is killed and waited for. A remote host is stopped with its
    /// command, and then the harness waits for its operator surface to **stop
    /// answering**: a stop command that exits 0 over a node that is still
    /// serving has not stopped anything, and every measurement after it would be
    /// of a fleet that never lost the node.
    fn stop_host(&mut self, name: &str) -> Result<(), OpsError> {
        if let Some(mut child) = self.started.remove(name) {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(());
        }
        let host = self.host(name)?;
        let Some(cmds) = host.commands() else {
            return Err(OpsError::Fleet(format!(
                "{name} cannot be stopped by this harness"
            )));
        };
        if !self.allow_control {
            return Err(OpsError::Fleet(format!(
                "{name} has remote control, but --allow-control was not given"
            )));
        }
        // Recorded as stopped BEFORE the command runs. A command that times out
        // may still have stopped the node, and the restore that follows must
        // then start it; `systemctl start` on a running unit does nothing.
        self.stopped_remote.insert(name.to_string());
        self.run_logged(name, "stop", &cmds.stop)?;

        let timeout = Duration::from_secs(self.inventory.deadlines.probe_secs);
        let deadline = Duration::from_secs(self.inventory.deadlines.restart_secs);
        let began = Instant::now();
        loop {
            if !self.probe(&host, timeout).answered() {
                return Ok(());
            }
            if began.elapsed() >= deadline {
                return Err(OpsError::Fleet(format!(
                    "the stop command for {name} succeeded, but it was still answering {:.0}s later",
                    began.elapsed().as_secs_f64()
                )));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Start one host: a local one as a child, a remote one with its command.
    fn start_host(&mut self, name: &str) -> Result<(), OpsError> {
        let host = self.host(name)?;
        if let Some(cmds) = host.commands() {
            if !self.allow_control {
                return Err(OpsError::Fleet(format!(
                    "{name} has remote control, but --allow-control was not given"
                )));
            }
            self.run_logged(name, "start", &cmds.start)?;
            self.stopped_remote.remove(name);
            return Ok(());
        }
        let dir = host
            .dir
            .clone()
            .ok_or_else(|| OpsError::Fleet(format!("{name} has no data directory")))?;
        let binary = self
            .binary
            .clone()
            .ok_or_else(|| OpsError::Fleet("veltris-node is not on PATH".into()))?;
        self.spawn(name, &dir, &binary)
    }

    /// Stop and start one host.
    fn restart(&mut self, name: &str) -> Result<(), OpsError> {
        // For a local child the data directory's lock is released when the
        // process exits, and waiting on it in `stop_host` is what makes that
        // ordering true rather than hopeful. For a remote host `stop_host`
        // waits until it stops answering.
        self.stop_host(name)?;
        self.start_host(name)
    }

    /// Run one control command and record it as evidence, whatever happens.
    fn run_logged(&mut self, name: &str, verb: &str, argv: &[String]) -> Result<(), OpsError> {
        let timeout = Duration::from_secs(self.inventory.deadlines.control_secs);
        let began = Instant::now();
        let result = run_control(argv, timeout);
        let secs = began.elapsed().as_secs_f64();
        let line = argv.join(" ");
        match result {
            Ok(()) => {
                self.actions
                    .push(format!("{verb} {name}: `{line}` -> exit 0 in {secs:.1}s"));
                Ok(())
            }
            Err(e) => {
                self.actions
                    .push(format!("{verb} {name}: `{line}` -> {e} after {secs:.1}s"));
                Err(OpsError::Fleet(format!("could not {verb} {name}: {e}")))
            }
        }
    }
}

/// Tips the established nodes reported, by height.
type JoinHistory = BTreeMap<u64, BTreeSet<String>>;

/// Add a round of established readings to the history — only readings on the
/// expected genesis, so another chain's tips can never be matched.
fn record_history(history: &mut JoinHistory, round: &[HostReading], genesis: &str) {
    for r in round.iter().filter(|r| r.usable()) {
        if r.genesis.as_deref() != Some(genesis) {
            continue;
        }
        if let (Some(h), Some(t)) = (r.height, r.tip.clone()) {
            history.entry(h).or_default().insert(t);
        }
    }
}

/// Where one reading of a joining node stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum JoinPoint {
    /// At or above the baseline, on a tip an established node reported there.
    Agreed,
    /// At a height where established nodes reported other tips: another chain.
    Mismatch,
    /// Not yet anywhere that can be judged.
    Behind,
}

/// Judge one (height, tip) against the history. Height alone never agrees:
/// the tip must be one an established node reported at that same height, and
/// the height must be at least the baseline, and above genesis.
fn judge_join_point(height: u64, tip: &str, h0: u64, history: &JoinHistory) -> JoinPoint {
    match history.get(&height) {
        Some(tips) if !tips.contains(tip) => JoinPoint::Mismatch,
        Some(_) if height >= h0.max(1) => JoinPoint::Agreed,
        _ => JoinPoint::Behind,
    }
}

/// An established node must not have been restarted (its uptime reset) or
/// rewound (its height gone down) while a node joined it.
fn integrity_verdict(
    uptime_before: Option<u64>,
    height_before: Option<u64>,
    uptime_after: Option<u64>,
    height_after: Option<u64>,
    elapsed_secs: u64,
) -> Result<(), String> {
    const SLACK_SECS: u64 = 10;
    let (Some(ub), Some(hb)) = (uptime_before, height_before) else {
        return Err("it could not be read before the join, so it cannot be vouched for".into());
    };
    let (Some(ua), Some(ha)) = (uptime_after, height_after) else {
        return Err("it could not be read after the join, so it cannot be vouched for".into());
    };
    if ua + SLACK_SECS < ub + elapsed_secs {
        return Err(format!(
            "restarted: uptime {ua}s after, against {ub}s before and {elapsed_secs}s elapsed"
        ));
    }
    if ha < hb {
        return Err(format!("its height went backwards, from {hb} to {ha}"));
    }
    Ok(())
}

/// Create `root/name` as a new directory, refusing one that already exists: a
/// directory that held anything before cannot prove a clean start.
fn create_join_dir(root: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = root.join(name);
    if dir.exists() {
        return Err(format!(
            "refusing {}: it already exists, so it cannot be shown to be empty",
            dir.display()
        ));
    }
    std::fs::create_dir_all(root)
        .map_err(|e| format!("could not create {}: {e}", root.display()))?;
    std::fs::create_dir(&dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Point a freshly initialized node at exactly one peer and nothing else, and
/// read the file back so the evidence is what the node will actually load.
fn write_joiner_config(
    dir: &Path,
    peer: &str,
    (p2p, relay, observe): (u16, u16, u16),
) -> Result<JoinConfigReadback, String> {
    use crate::econ_node::NodeConfig;
    let path = NodeConfig::path_in(dir);
    let mut cfg =
        NodeConfig::load(&path).map_err(|e| format!("could not read {}: {e:?}", path.display()))?;
    cfg.peers = vec![peer.to_string()];
    cfg.seeds = Vec::new();
    cfg.relay_peers = Vec::new();
    cfg.services.p2p_port = p2p;
    cfg.services.relay_port = relay;
    cfg.services.observe_port = observe;
    cfg.services.observe_enabled = true;
    cfg.services.observe_bind = "127.0.0.1".to_string();
    cfg.services.bind_address = "127.0.0.1".to_string();
    cfg.mining.enabled = false;
    cfg.save(&path)
        .map_err(|e| format!("could not write {}: {e:?}", path.display()))?;
    let back = NodeConfig::load(&path)
        .map_err(|e| format!("could not re-read {}: {e:?}", path.display()))?;
    Ok(JoinConfigReadback {
        peers: back.peers,
        seeds: back.seeds,
        relay_peers: back.relay_peers,
        p2p_port: None,
        relay_port: None,
    })
}

/// Configure a freshly initialized node with a published seed list exactly as
/// Static-Bootstrap-Policy.md P-2 says — `seeds` and `relay_peers` pasted in
/// unchanged, no `peers`, and the default ports a bare entry is completed with
/// — listening on the list's bind address; then read the file back.
fn write_joiner_list_config(
    dir: &Path,
    list: &SeedList,
    observe: u16,
) -> Result<JoinConfigReadback, String> {
    use crate::econ_node::NodeConfig;
    let path = NodeConfig::path_in(dir);
    let mut cfg =
        NodeConfig::load(&path).map_err(|e| format!("could not read {}: {e:?}", path.display()))?;
    cfg.peers = Vec::new();
    cfg.seeds = list.seeds.clone();
    cfg.relay_peers = list.relay_peers.clone();
    cfg.services.p2p_port = DEFAULT_P2P_PORT;
    cfg.services.relay_port = DEFAULT_RELAY_PORT;
    cfg.services.observe_port = observe;
    cfg.services.observe_enabled = true;
    cfg.services.observe_bind = "127.0.0.1".to_string();
    cfg.services.bind_address = list.bind.to_string();
    cfg.mining.enabled = false;
    cfg.save(&path)
        .map_err(|e| format!("could not write {}: {e:?}", path.display()))?;
    let back = NodeConfig::load(&path)
        .map_err(|e| format!("could not re-read {}: {e:?}", path.display()))?;
    Ok(JoinConfigReadback {
        peers: back.peers,
        seeds: back.seeds,
        relay_peers: back.relay_peers,
        p2p_port: Some(back.services.p2p_port),
        relay_port: Some(back.services.relay_port),
    })
}

/// The clean node's configuration, judged before it starts: the published list
/// verbatim on the default ports, and `veltris-node check` accepting it and
/// dialling it for transaction relay as well as blocks. Records what `check`
/// said; returns why not, if not.
fn judge_list_config(
    binary: &Path,
    dir: &Path,
    readback: &JoinConfigReadback,
    list: &SeedList,
    ev: &mut JoinEvidence,
) -> Option<String> {
    if !readback.peers.is_empty()
        || readback.seeds != list.seeds
        || readback.relay_peers != list.relay_peers
    {
        return Some(format!(
            "the clean node's configuration is not the published list verbatim: peers {:?}, \
             seeds {:?}, relay_peers {:?}",
            readback.peers, readback.seeds, readback.relay_peers
        ));
    }
    if readback.p2p_port != Some(DEFAULT_P2P_PORT)
        || readback.relay_port != Some(DEFAULT_RELAY_PORT)
    {
        return Some(format!(
            "the clean node's ports are {:?}/{:?}, not the defaults {DEFAULT_P2P_PORT}/\
             {DEFAULT_RELAY_PORT} a bare seed entry is completed with",
            readback.p2p_port, readback.relay_port
        ));
    }
    let out = match Command::new(binary)
        .args(["check", "--dir"])
        .arg(dir)
        .stdin(Stdio::null())
        .output()
    {
        Ok(o) => o,
        Err(e) => return Some(format!("could not run veltris-node check: {e}")),
    };
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let counts = parse_peer_counts(&text);
    if let Some(sl) = ev.seed_list.as_mut() {
        sl.check = text.lines().map(|l| l.trim_end().to_string()).collect();
        sl.check_peers = counts;
    }
    if !out.status.success() {
        let said = text
            .lines()
            .find(|l| l.starts_with("error"))
            .or_else(|| text.lines().last())
            .unwrap_or("")
            .trim();
        return Some(format!(
            "veltris-node check refuses the published list: {said}"
        ));
    }
    if text.contains(PINNED_PORT_WARNING) {
        return Some(
            "veltris-node check warns that the published list pins a block port, so it is \
             dialled for blocks and never for transaction relay"
                .into(),
        );
    }
    match counts {
        None => Some("veltris-node check did not state its peer counts".into()),
        Some(c) if c.relay == 0 => Some(format!(
            "veltris-node check reports {} peer(s) for blocks and none for relay",
            c.blocks
        )),
        Some(_) => None,
    }
}

/// The node's own `peers     N for blocks, M for relay` line, from `check` or
/// from its startup log.
fn parse_peer_counts(text: &str) -> Option<PeerCounts> {
    for line in text.lines() {
        let Some(at) = line.find("peers ") else {
            continue;
        };
        let rest = line[at + "peers ".len()..].trim_start();
        let Some((blocks, relay)) = rest.split_once(" for blocks, ") else {
            continue;
        };
        let Some(relay) = relay.trim_end().strip_suffix(" for relay") else {
            continue;
        };
        if let (Ok(blocks), Ok(relay)) = (blocks.trim().parse(), relay.trim().parse()) {
            return Some(PeerCounts { blocks, relay });
        }
    }
    None
}

/// Whether the clean node, once started, dialled what `check` said it would.
fn start_peers_problem(sl: &SeedListEvidence) -> Option<String> {
    match (sl.check_peers, sl.start_peers) {
        (_, None) => Some("the clean node never logged its peer counts at startup".into()),
        (Some(c), Some(s)) if c == s => None,
        (c, Some(s)) => Some(format!(
            "the clean node started with {} peer(s) for blocks and {} for relay, but check \
             reported {:?} for the same file",
            s.blocks, s.relay, c
        )),
    }
}

/// What a clean join from a published list establishes, entry by entry, and
/// what it does not. It never claims more than the addresses show.
fn list_scope_statement(entries: &[SeedListEntry]) -> String {
    let count = |c: AddrClass| entries.iter().filter(|e| e.class == c).count();
    let loopback = count(AddrClass::Loopback);
    if loopback == entries.len() {
        return "every seed entry is loopback: this proves the bootstrap mechanics only; it does \
                not prove synchronization across a network"
            .into();
    }
    format!(
        "the list's {} seed entr{} are {} public, {} private, {loopback} loopback (G2 scope); \
         that classification alone does not establish a separate machine, an independent \
         operator, community participation, or the internet",
        entries.len(),
        if entries.len() == 1 { "y" } else { "ies" },
        count(AddrClass::Public),
        count(AddrClass::Private)
    )
}

/// The node's own `chain     height N tip T` line, printed before its first
/// synchronization round: where it says it started.
fn parse_start_line(log: &str) -> Option<(String, u64, String)> {
    for line in log.lines() {
        let Some(at) = line.find("chain     height ") else {
            continue;
        };
        let rest = &line[at + "chain     height ".len()..];
        let mut words = rest.split_whitespace();
        let height = words.next()?.parse().ok()?;
        if words.next()? != "tip" {
            continue;
        }
        let tip = words.next()?.to_string();
        return Some((line.trim().to_string(), height, tip));
    }
    None
}

/// The node's own `sync` lines: the first and last few.
fn sync_log_excerpt(log: &str) -> Vec<String> {
    let lines: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("  sync  ") || l.contains("synchronization"))
        .collect();
    let mut out: Vec<String> = lines.iter().take(5).map(|l| l.trim().to_string()).collect();
    if lines.len() > 10 {
        out.push(format!("… {} more …", lines.len() - 10));
    }
    let tail_from = lines.len().saturating_sub(5).max(5.min(lines.len()));
    out.extend(lines[tail_from..].iter().map(|l| l.trim().to_string()));
    out
}

/// Ports nothing is listening on right now: bound together, then released.
fn free_local_ports(n: usize) -> Vec<u16> {
    let held: Vec<std::net::TcpListener> = (0..n)
        .filter_map(|_| std::net::TcpListener::bind("127.0.0.1:0").ok())
        .collect();
    held.iter()
        .filter_map(|l| l.local_addr().ok().map(|a| a.port()))
        .collect()
}

/// Ask a child to stop as Ctrl-C would, and make sure it does.
fn stop_gracefully(mut child: Child) {
    #[cfg(unix)]
    // SAFETY: `kill` reads no memory; the pid is our own child's.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGINT);
    }
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(15) {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// What a clean join through a peer of this class establishes, and what it
/// does not. It never claims more than the address shows.
fn join_scope_statement(class: Option<AddrClass>) -> String {
    match class {
        Some(AddrClass::Loopback) => "loopback: this proves clean synchronization mechanics only; \
             it does not prove synchronization across a network"
            .into(),
        Some(c @ (AddrClass::Private | AddrClass::Public)) => format!(
            "the join peer's p2p address is {} (G2 scope); that classification alone does not \
             establish a separate machine, an independent operator, community participation, or \
             the internet",
            c.name()
        ),
        Some(c) => format!(
            "the join peer's p2p address is {} (G2 scope); nothing is claimed about the network",
            c.name()
        ),
        None => {
            "the join peer's address class is unknown; nothing is claimed about the network".into()
        }
    }
}

/// A node's answer to `RequestTx`.
enum TxAnswer {
    /// It served these transaction bytes.
    Found(Vec<u8>),
    /// It does not hold the transaction.
    NotFound,
    /// It answered something else.
    Other(String),
}

impl TxAnswer {
    fn label(&self) -> String {
        match self {
            TxAnswer::Found(b) => format!("found ({} bytes)", b.len()),
            TxAnswer::NotFound => "not-found".into(),
            TxAnswer::Other(s) => format!("unexpected: {s}"),
        }
    }
}

/// Ask one node's relay listener, on a fresh connection, whether it holds
/// `txid` — the request any peer sends before pulling a transaction. It is the
/// only frame this harness ever sends a relay listener: a request, answered
/// read-only from the node's own mempool. A node can offer a transaction to a
/// peer (Phase 127 C-1a: `Announcement`, then `Transaction`), but this harness
/// never sends either, so asking can never deliver one.
fn ask_for_tx(endpoint: &str, txid: &[u8; 32], timeout: Duration) -> Result<TxAnswer, String> {
    use crate::tx_p2p::{
        FRAME_PREFIX_LEN, Message, decode_message, encode_message, frame_total_len,
    };
    let addr = endpoint
        .to_socket_addrs_first()
        .ok_or_else(|| format!("`{endpoint}` is not an address this harness can reach"))?;
    let mut s = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("connect: {e}"))?;
    s.set_read_timeout(Some(timeout)).ok();
    s.set_write_timeout(Some(timeout)).ok();
    s.write_all(&encode_message(&Message::RequestTx(vec![*txid])))
        .map_err(|e| format!("send: {e}"))?;
    let mut frame = vec![0u8; FRAME_PREFIX_LEN];
    s.read_exact(&mut frame).map_err(|e| format!("read: {e}"))?;
    let total = frame_total_len(&frame).map_err(|e| format!("frame: {e:?}"))?;
    frame.resize(total, 0);
    s.read_exact(&mut frame[FRAME_PREFIX_LEN..])
        .map_err(|e| format!("read: {e}"))?;
    let _ = s.shutdown(std::net::Shutdown::Both);
    Ok(
        match decode_message(&frame).map_err(|e| format!("decode: {e:?}"))? {
            Message::Transaction(bytes) => TxAnswer::Found(bytes),
            Message::TransactionNotFound(_) => TxAnswer::NotFound,
            Message::RejectTransaction { code, reason } => {
                TxAnswer::Other(format!("reject {code:?}: {reason}"))
            }
            other => TxAnswer::Other(format!("{other:?}")),
        },
    )
}

/// Whether `bytes` deserialize to a transaction whose own txid is `txid`.
fn tx_matches(bytes: &[u8], txid: &[u8; 32]) -> bool {
    crate::block_body::Transaction::deserialize(bytes).is_ok_and(|t| &t.txid() == txid)
}

/// 64 hex characters to a txid.
fn parse_txid(hex_text: &str) -> Option<[u8; 32]> {
    hex::decode(hex_text.trim()).ok()?.try_into().ok()
}

/// The address format of an inventory's network, when this build knows it.
fn address_network(network: &str) -> Option<crate::econ_address::AddressNetwork> {
    (network == crate::econ_node::testnet::NETWORK_ID)
        .then_some(crate::econ_node::testnet::ADDRESS_NETWORK)
}

/// 32 bytes identifying this run: time, process, and a counter, hashed.
fn run_id() -> [u8; 32] {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut h = blake3::Hasher::new();
    h.update(b"veltris-ops/multihost/tx-relay/run");
    h.update(&nanos.to_le_bytes());
    h.update(&std::process::id().to_le_bytes());
    h.update(&COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    *h.finalize().as_bytes()
}

/// A P2PKH address nobody holds a key for: its key hash is a hash of the run id,
/// not of any public key, so whatever is paid to it can never be spent. The
/// payout proves relay and is then gone — testnet coins, one per run.
fn unspendable_address(network: crate::econ_address::AddressNetwork, run_id: &[u8; 32]) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"veltris-ops/multihost/tx-relay/unspendable");
    h.update(run_id);
    crate::econ_address::Address::p2pkh(network, *h.finalize().as_bytes()).encode()
}

/// A node that listens only on loopback while the inventory says its peers reach
/// it elsewhere cannot be reached by those peers, and a run that "crossed a
/// network" with it did no such thing for that node. Said once per host, from
/// the last reading that carried the node's own answer.
fn listen_warnings(scope: &mut Scope, scenarios: &[ScenarioRecord]) {
    for hs in &scope.hosts {
        if hs.basis != ScopeBasis::P2p
            || matches!(
                hs.class,
                AddrClass::Loopback | AddrClass::Unresolved | AddrClass::Unusable
            )
        {
            continue;
        }
        let listen = scenarios
            .iter()
            .rev()
            .flat_map(|s| s.readings.iter())
            .find(|r| r.host == hs.host && r.p2p_listen.is_some())
            .and_then(|r| r.p2p_listen.clone());
        let Some(listen) = listen else { continue };
        let on_loopback = listen
            .parse::<std::net::SocketAddr>()
            .map(|a| a.ip().is_loopback())
            .unwrap_or(false);
        if on_loopback {
            scope.warnings.push(format!(
                "{}: the node says its p2p listener is on {listen}, but the inventory gives its \
                 peers {} ({}) — peers on other hosts cannot reach it",
                hs.host,
                hs.address,
                hs.class.name()
            ));
        }
    }
}

/// Run one argv, with no shell, and wait at most `timeout` for it.
///
/// `Ok` only on exit 0. Otherwise the error names the exit status (or that it
/// was killed at the timeout) and the last lines of what it wrote to stderr —
/// ssh's and sudo's own explanations are exactly what an operator needs, and a
/// bare "exit 255" would send them looking.
fn run_control(argv: &[String], timeout: Duration) -> Result<(), String> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| "an empty command".to_string())?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // Its own process group, so that the deadline can end everything it
    // started. Killing only the command leaves any child it made alive and
    // holding stderr open — and then "timed out after 30s" would arrive late.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not run `{program}`: {e}"))?;
    // Read stderr on its own thread, so a command that writes more than a pipe
    // holds cannot block on a reader that is busy waiting for it to exit.
    let mut stderr = child.stderr.take();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(s) = stderr.as_mut() {
            let _ = s.read_to_string(&mut text);
        }
        let _ = tx.send(text);
    });
    let began = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if began.elapsed() >= timeout => {
                #[cfg(unix)]
                // SAFETY: `kill` with a negative pid signals that process group;
                // it reads no memory, and the group is the one created above.
                unsafe {
                    libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
                }
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("could not wait for `{program}`: {e}")),
        }
    };
    // Bounded: whatever it wrote is evidence, but not worth outliving the
    // deadline for if something still holds the pipe.
    let text = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    let tail: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = tail[tail.len().saturating_sub(3)..].join(" | ");
    let said = if tail.is_empty() {
        String::new()
    } else {
        format!(": {tail}")
    };
    match status {
        Some(s) if s.success() => Ok(()),
        Some(s) => Err(format!("failed ({s}){said}")),
        None => Err(format!(
            "timed out after {}s and was killed{said}",
            timeout.as_secs()
        )),
    }
}

impl Drop for Fleet {
    /// Nothing this harness started outlives it. A validation run that leaves
    /// nodes behind holding data-directory locks makes the next run fail for a
    /// reason that has nothing to do with the code under test.
    fn drop(&mut self) {
        self.stop_started();
        // And nothing it stopped stays stopped. Normally `run_one` has already
        // put every remote host back; this is for a run that ended some other
        // way, and it says what it did because there is no report left to say it.
        if !self.stopped_remote.is_empty() {
            for line in self.restore_stopped() {
                eprintln!("multihost: restore: {line}");
            }
        }
    }
}

#[cfg(test)]
mod tests;

/// A single-host inventory for one node, generated so an operator has a starting
/// point that is known to parse.
pub fn example_inventory(dir: &Path, observe_port: u16) -> Inventory {
    Inventory {
        network: super::super::econ_node::testnet::NETWORK_ID.to_string(),
        deadlines: Deadlines::default(),
        hosts: vec![Host {
            name: "local-1".to_string(),
            role: Role::Miner,
            observe: format!("http://127.0.0.1:{observe_port}"),
            p2p: Some("127.0.0.1:28444".to_string()),
            relay: Some("127.0.0.1:28445".to_string()),
            dir: Some(dir.to_path_buf()),
            control: None,
            local_commands: None,
            faucet: None,
        }],
        join: None,
    }
}
