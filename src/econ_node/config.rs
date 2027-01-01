//! Node configuration (Phase 121).
//!
//! One TOML file, generated on first run with working defaults, and readable by
//! an operator without reading the code. Every bound a node enforces is either
//! here or derived from here — there is no hidden tuning.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::net_hardening::HardeningLimits;

use super::profile::NetworkProfile;
use super::testnet;

/// Why a configuration could not be loaded, generated, or used.
///
/// Every variant renders as a sentence an operator can act on — see the
/// [`Display`](core::fmt::Display) implementation. A configuration error is the
/// first thing a new operator meets when they get something wrong, and
/// `Malformed("TOML parse error at line 8, column 1\\n  |\\n8 | …")` printed
/// through `Debug` is not an error message, it is a puzzle.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ConfigError {
    /// The file could not be read or written. Never carries the path.
    Io(&'static str),
    /// The file is not valid TOML, or a field has the wrong type.
    Malformed(String),
    /// A value is structurally impossible.
    Invalid(&'static str),
    /// The file asks for a surface nothing has reviewed. Fails closed, and
    /// before any store, listener or lock exists -- see `validate`.
    ExperimentalRefused(&'static str),
    /// The file names a network this build does not serve.
    UnknownNetwork(String),
    /// The file names a network this build knows but cannot run yet.
    NetworkUnavailable {
        /// The network.
        network: &'static str,
        /// What it is still missing.
        reason: &'static str,
    },
    /// A field holds a value this build cannot use. Names the field, what was
    /// there, and what would have been accepted.
    BadValue {
        /// The field, as it is spelled in `node.toml`.
        field: &'static str,
        /// What the file said, truncated.
        got: String,
        /// What the field accepts.
        expected: &'static str,
    },
    /// An address in `peers`, `relay_peers`, or `seeds` is not usable.
    BadAddress {
        /// Which list it came from.
        field: &'static str,
        /// The entry, truncated.
        got: String,
    },
}

impl core::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ConfigError::Io(what) => write!(f, "could not {what}"),
            ConfigError::Malformed(detail) => {
                write!(f, "node.toml is not valid for this build:\n{detail}")
            }
            ConfigError::Invalid(what) => write!(f, "{what}"),
            // THE SAME SENTENCE AS `NodeError::ExperimentalRefused`, and
            // deliberately so: the refusal moved earlier in cycle 14 and an
            // operator must not be able to tell from the message that
            // something about the program changed. What changed is that
            // nothing has been opened or bound by the time they read it.
            ConfigError::ExperimentalRefused(what) => write!(
                f,
                "this node.toml asks for {what}, which is EXPERIMENTAL and has not been \
                 reviewed or approved for use. It is refused rather than started: nothing \
                 is wrong with this directory, the port, or the wallet. Remove that section \
                 from node.toml and the node starts normally. A configuration key is not \
                 how an unreviewed network surface gets turned on."
            ),
            ConfigError::UnknownNetwork(name) => write!(
                f,
                "node.toml is for network `{name}`, but this build serves `{}`. \
                 A data directory belongs to one network; start a new one rather \
                 than editing this field.",
                NetworkProfile::available_ids()
            ),
            ConfigError::NetworkUnavailable { network, reason } => write!(
                f,
                "network `{network}` cannot be run yet: {reason}. Until it can, \
                 this build serves `{}`.",
                NetworkProfile::available_ids()
            ),
            ConfigError::BadValue {
                field,
                got,
                expected,
            } => write!(f, "`{field}` is `{got}`, but it must be {expected}"),
            ConfigError::BadAddress { field, got } => write!(
                f,
                "`{field}` contains `{got}`, which is not an address. Use \
                 `host:port` (for example `203.0.113.4:28444`), or a bare host \
                 to accept this node's own default ports."
            ),
        }
    }
}
impl std::error::Error for ConfigError {}

/// A value, shortened for an error message. Configuration files are operator
/// input; an error must never echo an unbounded amount of it back.
fn shown(value: &str) -> String {
    const MAX: usize = 48;
    if value.chars().count() <= MAX {
        return value.to_string();
    }
    let head: String = value.chars().take(MAX).collect();
    format!("{head}…")
}

/// How much a running node says.
///
/// # Why this is new in Phase 126, milestone 4
///
/// `log_level` has been a field in `node.toml` since Phase 121. It was validated
/// on load, an unknown value was refused with a named reason — and then **it was
/// read by nothing**. An operator who set `log_level = "error"` on a fleet of
/// seed nodes still got a heartbeat every thirty seconds from every one of them;
/// an operator who set `"debug"` while chasing a synchronization problem got not
/// one extra line.
///
/// A field that is enforced but never obeyed is worse than an absent one,
/// because its presence is a promise. Writing the deployment procedures for this
/// milestone is what surfaced it: "set `log_level` before you file a bug report"
/// is a sentence that cannot be written truthfully against a dead field.
///
/// The ordering is deliberate — `Error < Warn < Info < Debug` — so that
/// [`LogLevel::allows`] is a comparison rather than a match that has to be kept
/// in step with the variants.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum LogLevel {
    /// Only what stopped working.
    Error,
    /// That, plus what is degraded or misconfigured.
    Warn,
    /// That, plus the ordinary life of the node: startup, sync, blocks,
    /// heartbeat, shutdown. The default, and what an operator wants steady state.
    Info,
    /// That, plus per-round detail. Rate-limited — see the node's run loop.
    Debug,
}

impl LogLevel {
    /// Parse a `log_level` value. `None` for anything else.
    pub fn parse(name: &str) -> Option<LogLevel> {
        match name {
            "error" => Some(LogLevel::Error),
            "warn" => Some(LogLevel::Warn),
            "info" => Some(LogLevel::Info),
            "debug" => Some(LogLevel::Debug),
            _ => None,
        }
    }

    /// The spelling `node.toml` uses.
    pub fn name(self) -> &'static str {
        match self {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
        }
    }

    /// Whether a line of severity `line` is printed at this level.
    pub fn allows(self, line: LogLevel) -> bool {
        line <= self
    }
}

/// The four log levels `log_level` accepts.
pub const LOG_LEVELS: &[&str] = &["error", "warn", "info", "debug"];

/// The fixed width of the coinbase tag field, in bytes.
pub const COINBASE_TAG_BYTES: usize = 24;

/// Which of a node's two peer-facing protocols an address is dialled for.
///
/// They are separate transports with separate frame magics on separate ports,
/// and — since Phase 123 — separate peer state. Conflating them is finding F-2.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Transport {
    /// Headers and block bodies (`p2p_port`).
    Blocks,
    /// Transaction relay (`relay_port`).
    Relay,
}

impl Transport {
    /// A name for logs and reports.
    pub fn name(self) -> &'static str {
        match self {
            Transport::Blocks => "blocks",
            Transport::Relay => "relay",
        }
    }
}

/// Whether a peer entry already pins a port.
///
/// The same test the node has always used. It is deliberately literal: a bare
/// IPv6 address is not a supported peer entry, and never has been — a bracketed
/// `[::1]:9000` is.
fn has_port(entry: &str) -> bool {
    entry.contains(':')
}

/// A peer entry with `port` appended when it does not pin one.
fn with_port(entry: &str, port: u16) -> String {
    if has_port(entry) {
        entry.to_string()
    } else {
        format!("{entry}:{port}")
    }
}

/// Hardening switches, as an operator sets them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HardeningSettings {
    /// The master switch. **On by default**; turning it off is a deliberate act.
    pub enabled: bool,
    /// Simultaneous inbound connections per listener.
    pub max_connections: usize,
    /// Simultaneous inbound connections from one address.
    pub max_connections_per_ip: usize,
    /// Accepts allowed in a burst.
    pub accept_burst: u64,
    /// Sustained accepts per second.
    pub accepts_per_sec: u64,
    /// Accepts one source group (an IPv4 address, or an IPv6 /64) may make in a
    /// burst. A configuration written before this existed gets the default.
    #[serde(default = "default_per_source_accept_burst")]
    pub per_source_accept_burst: u64,
    /// Sustained accepts per second for one source group.
    #[serde(default = "default_per_source_accepts_per_sec")]
    pub per_source_accepts_per_sec: u64,
    /// Requests allowed in a burst, per address.
    pub request_burst: u64,
    /// Sustained requests per second, per address.
    pub requests_per_sec: u64,
    /// Seconds a connection may be silent.
    pub idle_timeout_secs: u64,
    /// Seconds a handshake may take.
    pub handshake_timeout_secs: u64,
    /// Score at which a peer is temporarily banned.
    pub ban_threshold: u32,
    /// Seconds a temporary ban lasts.
    pub ban_duration_secs: u64,
    /// Peers tracked for scoring.
    pub max_tracked_peers: usize,
}

fn default_per_source_accept_burst() -> u64 {
    HardeningLimits::default().per_source_accept_burst
}

fn default_per_source_accepts_per_sec() -> u64 {
    HardeningLimits::default().per_source_accepts_per_sec
}

impl Default for HardeningSettings {
    fn default() -> HardeningSettings {
        let d = HardeningLimits::default();
        HardeningSettings {
            enabled: true,
            max_connections: d.max_connections,
            max_connections_per_ip: d.max_connections_per_ip,
            accept_burst: d.accept_burst,
            accepts_per_sec: d.accepts_per_sec,
            per_source_accept_burst: d.per_source_accept_burst,
            per_source_accepts_per_sec: d.per_source_accepts_per_sec,
            request_burst: d.request_burst,
            requests_per_sec: d.requests_per_sec,
            idle_timeout_secs: d.idle_timeout.as_secs(),
            handshake_timeout_secs: d.handshake_timeout.as_secs(),
            ban_threshold: d.ban_threshold,
            ban_duration_secs: d.ban_duration.as_secs(),
            max_tracked_peers: d.max_tracked_peers,
        }
    }
}

impl HardeningSettings {
    /// The [`HardeningLimits`] these settings describe.
    pub fn limits(&self) -> HardeningLimits {
        HardeningLimits {
            max_connections: self.max_connections,
            max_connections_per_ip: self.max_connections_per_ip,
            accept_burst: self.accept_burst,
            accepts_per_sec: self.accepts_per_sec,
            per_source_accept_burst: self.per_source_accept_burst,
            per_source_accepts_per_sec: self.per_source_accepts_per_sec,
            request_burst: self.request_burst,
            requests_per_sec: self.requests_per_sec,
            idle_timeout: Duration::from_secs(self.idle_timeout_secs),
            handshake_timeout: Duration::from_secs(self.handshake_timeout_secs),
            ban_threshold: self.ban_threshold,
            ban_duration: Duration::from_secs(self.ban_duration_secs),
            max_tracked_peers: self.max_tracked_peers,
            ..HardeningLimits::default()
        }
    }

    /// Small bounds for tests.
    pub fn testing() -> HardeningSettings {
        let t = HardeningLimits::testing();
        HardeningSettings {
            enabled: true,
            max_connections: t.max_connections,
            max_connections_per_ip: t.max_connections_per_ip,
            accept_burst: 256,
            accepts_per_sec: 256,
            // Test nodes all dial from loopback, one source group.
            per_source_accept_burst: 256,
            per_source_accepts_per_sec: 256,
            request_burst: 256,
            requests_per_sec: 256,
            idle_timeout_secs: 30,
            handshake_timeout_secs: 10,
            ban_threshold: t.ban_threshold,
            ban_duration_secs: 30,
            max_tracked_peers: t.max_tracked_peers,
        }
    }
}

/// Mining settings.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MiningSettings {
    /// Whether the built-in miner runs.
    pub enabled: bool,
    /// Where the coinbase pays. Empty means "the node wallet's first address",
    /// filled in on first run.
    pub payout_address: String,
    /// Nonces per mining round before the loop checks for new work.
    pub max_hashes_per_round: u64,
    /// The 24-byte coinbase tag, as text (truncated or zero-padded).
    pub coinbase_tag: String,
}

impl Default for MiningSettings {
    fn default() -> MiningSettings {
        MiningSettings {
            enabled: false,
            payout_address: String::new(),
            max_hashes_per_round: 200_000,
            coinbase_tag: "veltris-node/1".to_string(),
        }
    }
}

impl MiningSettings {
    /// The tag as the fixed-width field the coinbase carries.
    pub fn tag_bytes(&self) -> [u8; 24] {
        let mut out = [0u8; 24];
        let src = self.coinbase_tag.as_bytes();
        let n = src.len().min(24);
        out[..n].copy_from_slice(&src[..n]);
        out
    }
}

/// Which listeners run, and where.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceSettings {
    /// Serve the header + block-body protocol.
    pub p2p_enabled: bool,
    /// Port for the header + body protocol.
    pub p2p_port: u16,
    /// Serve transaction relay.
    pub relay_enabled: bool,
    /// Port for transaction relay.
    pub relay_port: u16,
    /// Address the **peer** listeners bind to. Loopback by default; widening it
    /// is what makes a node reachable, and is a deliberate act.
    ///
    /// This does *not* govern the operator surface. Exposing monitoring and
    /// exposing the p2p protocol are separate decisions, and one must never
    /// ride along on the other — see [`ServiceSettings::observe_bind`].
    pub bind_address: String,
    /// Maintain the explorer index.
    pub explorer_enabled: bool,
    /// Serve the read-only operator surface (`/health`, `/status`, `/metrics`).
    ///
    /// **Off by default** (Phase 126). A node that nobody monitors should not be
    /// carrying a listener nobody asked for.
    #[serde(default)]
    pub observe_enabled: bool,
    /// Port for the operator surface.
    #[serde(default = "default_observe_port")]
    pub observe_port: u16,
    /// Address the operator surface binds to. **Loopback by default, and
    /// deliberately separate from [`ServiceSettings::bind_address`]**: a node
    /// that is reachable by peers on `0.0.0.0` must not thereby publish its
    /// monitoring surface to the same audience.
    #[serde(default = "default_observe_bind")]
    pub observe_bind: String,
}

fn default_observe_port() -> u16 {
    testnet::DEFAULT_RPC_PORT
}

fn default_observe_bind() -> String {
    "127.0.0.1".to_string()
}

impl Default for ServiceSettings {
    fn default() -> ServiceSettings {
        ServiceSettings {
            p2p_enabled: true,
            p2p_port: testnet::DEFAULT_P2P_PORT,
            relay_enabled: true,
            relay_port: testnet::DEFAULT_RELAY_PORT,
            bind_address: "127.0.0.1".to_string(),
            explorer_enabled: true,
            observe_enabled: false,
            observe_port: default_observe_port(),
            observe_bind: default_observe_bind(),
        }
    }
}

/// How the wallet file is stored (M-13, docs/wallet/Wallet-Encryption-Design.md
/// §7). A policy only: `node.toml` never holds a passphrase, a key, a salt or
/// anything else secret.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WalletEncryption {
    /// The deliberate plaintext opt-out.
    None,
    /// The wallet file is encrypted under a passphrase.
    Passphrase,
}

impl WalletEncryption {
    /// The value as `node.toml` and `--wallet-encryption` spell it.
    pub fn as_str(self) -> &'static str {
        match self {
            WalletEncryption::None => "none",
            WalletEncryption::Passphrase => "passphrase",
        }
    }

    /// Parse `none` or `passphrase`; nothing else.
    pub fn parse(text: &str) -> Option<WalletEncryption> {
        match text {
            "none" => Some(WalletEncryption::None),
            "passphrase" => Some(WalletEncryption::Passphrase),
            _ => None,
        }
    }
}

/// WHO MAY ASK THIS NODE TO SIGN A TRANSACTION.
///
/// Cycle 18, for the cycle-17 review's open High finding: "`validate_and_sign`
/// still accepts requests from processes able to write as the Veltris Windows
/// account", and W137 measured why no secret can fix that -- a process running
/// as the same account opens this one with `PROCESS_ALL_ACCESS`.
///
/// THE REAL BOUNDARY IS A SECOND WINDOWS ACCOUNT, and it is not here. See
/// `docs/SIGNING-TRUST.md`: the trusted-account model needs an account
/// this process cannot provision, and it needs the send queue's attribution
/// rule INVERTED (today a request must be written by THIS account; there it
/// must be written by a different, named one). Neither can be established
/// safely from inside this build, so the model is not implemented and is not
/// offered as a setting that does nothing.
///
/// What is here is the switch the directive asks for when it cannot be:
/// "leave participant signing disabled and document the blocker".
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SigningTrust {
    /// Any process running as the account that owns the wallet may queue a
    /// request and have it signed. THE BEHAVIOUR OF EVERY CYCLE SO FAR, and
    /// what an unset key still means on the private testnet.
    ///
    /// IT IS NOT AUTHENTICATION and must not be described to a participant as
    /// though it were.
    SameAccount,
    /// No request is signed, by anyone, for any reason. The queue still
    /// accepts, enumerates and answers; nothing reaches the key.
    ///
    /// This is the fail-closed setting for a participant build on a host
    /// where the trusted-account separation has not been established.
    Disabled,
    /// Requests are accepted ONLY over the authenticated send boundary, from an
    /// account the kernel names and the operator listed. M-14 item 6.
    ///
    /// **This is the cross-account model, and unlike `trusted-account` it is a
    /// value only because the enforcement exists.** `send_boundary::Boundary`
    /// asks the kernel who connected before reading a byte from them, and
    /// `send_attribution::authorize` decides. A request found in the queue
    /// directory is `Unattributed` and is refused under this value: presence
    /// establishes nothing.
    ///
    /// What it does not do: name which *program* ran under an authorized
    /// account, or confirm a transfer with a human. Cycle 17's operator
    /// decision 2, the confirmation surface, is still open, so any process
    /// running as an allow-listed account can have a request signed. Wallet
    /// encryption remains the thing between a compromised participant account
    /// and the key. `docs/SIGNING-TRUST.md` says so in the shipped text.
    AuthenticatedBoundary,
}

impl SigningTrust {
    /// The value as `node.toml` spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            SigningTrust::SameAccount => "same-account",
            SigningTrust::Disabled => "disabled",
            SigningTrust::AuthenticatedBoundary => "authenticated-boundary",
        }
    }

    /// Parse `same-account` or `disabled`; nothing else.
    ///
    /// `trusted-account` IS STILL DELIBERATELY NOT ACCEPTED, and M-14 did not
    /// change that. A setting that named the model without enforcing it would
    /// read, to an operator, as though the separation were in force -- and
    /// `trusted-account` never described this design anyway. The value that
    /// does have enforcement behind it is spelled `authenticated-boundary`, and
    /// it says what it is: authentication at a boundary, not a trusted account.
    /// ST803 is unchanged.
    pub fn parse(text: &str) -> Option<SigningTrust> {
        match text {
            "same-account" => Some(SigningTrust::SameAccount),
            "disabled" => Some(SigningTrust::Disabled),
            "authenticated-boundary" => Some(SigningTrust::AuthenticatedBoundary),
            _ => None,
        }
    }

    /// WHAT AN UNSET `signing` KEY MEANS ON `network` — AND IT IS NOT THE SAME
    /// ANSWER EVERYWHERE.
    ///
    /// The private testnet is the development network: it is where this
    /// project's own directories live, no participant runs it, and an unset
    /// key there goes on meaning exactly what it meant in every cycle before
    /// this one. Nothing on a developer's host changes by being read by this
    /// build.
    ///
    /// EVERY OTHER NETWORK FAILS CLOSED, which is the directive's requirement
    /// ("Fail closed when the required trusted-account separation is
    /// unavailable… leave participant signing disabled"). The public testnet
    /// is the participant network and mainnet is the one that holds value;
    /// neither has the trusted-account separation, and on neither is
    /// "whatever process wrote the file" an authorization. An unknown network
    /// id is in the same position for a stronger reason: nothing is known
    /// about it at all.
    ///
    /// A participant who wants this node to sign has to write the key, and
    /// writing it means reading what it says — `same-account`, with
    /// `docs/SIGNING-TRUST.md` next to it.
    pub fn default_when_unset(network: &str) -> SigningTrust {
        if Self::is_development_network(network) {
            SigningTrust::SameAccount
        } else {
            SigningTrust::Disabled
        }
    }

    /// Is `network` THE DEVELOPMENT NETWORK -- the private testnet, which no
    /// participant runs and where this project's own directories live?
    ///
    /// CYCLE 19, PRIORITY 2. One predicate, used by both the default for an
    /// unset key and the refusal of an explicit one, so the two can never
    /// drift into disagreeing about which networks are participant networks.
    pub fn is_development_network(network: &str) -> bool {
        network == crate::econ_node::testnet::NETWORK_ID
    }

    /// May `self` be used on `network` at all?
    ///
    /// ============ CYCLE 19, PRIORITY 2 ============
    ///
    /// "Immediately remove or reject the explicit `same-account`
    /// configuration override in participant release builds... Participant
    /// signing must fail closed, regardless of configuration overrides."
    ///
    /// WHAT CYCLE 18 SHIPPED AND WHY IT WAS NOT ENOUGH. Cycle 18 made an
    /// UNSET key mean `Disabled` off the development network, and reported
    /// that as participant signing being disabled by default. The review
    /// read the same code and said the harder thing: "The disabled gate is
    /// real, but it is a default on participant networks" -- and a default is
    /// not a boundary. `signing = "same-account"` in a participant's
    /// `node.toml` turned it off again, in one line, and the paragraph beside
    /// it in cycle 18's own refusal message TOLD them how ("Setting
    /// `signing = "same-account"` turns it on and accepts that").
    ///
    /// `same-account` IS NOT AUTHENTICATION. W137 measured it: a process
    /// running as the same Windows account opens this one with
    /// `PROCESS_ALL_ACCESS`. So the setting did not let a participant accept
    /// a weaker authentication; it let them accept NONE, on the network that
    /// holds value, by writing a value this build advertised.
    ///
    /// SO IT IS REFUSED, NOT DOWNGRADED. A configuration that is silently
    /// reinterpreted is a configuration an operator still believes is in
    /// force -- the directive's words are "Reject unsupported trusted-account
    /// configurations rather than silently falling back". `NodeConfig::validate`
    /// turns a `false` here into [`ConfigError::BadValue`], so the node does
    /// not start and the operator is told why.
    pub fn permitted_on(self, network: &str) -> bool {
        match self {
            // Nothing is signed. Safe to ask for anywhere, including on the
            // development network, where an operator may want it.
            SigningTrust::Disabled => true,
            // The development network only, and that is not a concession:
            // it is where this build's own tests and fixtures run, nobody
            // else runs it, and an unset key has always meant this there.
            SigningTrust::SameAccount => Self::is_development_network(network),
            // EVERY NETWORK, because this one is the enforcement rather than a
            // name for its absence. The thing that stops it being used is not
            // the network: it is `PARTICIPANT_SIGNING_ACCEPTED`, checked in
            // `validate` and again in `signing_trust`, and the platform check
            // beside it. Gating it by network here as well would hide the real
            // reason behind an unrelated one.
            SigningTrust::AuthenticatedBoundary => true,
        }
    }
}

/// The `[wallet.boundary]` table: where the authenticated send boundary listens
/// and which accounts it will take a request from. M-14 item 6.
///
/// **There is exactly one way to express the policy.** The switch is
/// `[wallet] signing = "authenticated-boundary"`; the parameters are here.
/// Neither half means anything alone, so [`NodeConfig::validate`] refuses the
/// switch without this table and refuses this table without the switch. A
/// configuration that is half-written is refused rather than half-applied.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendBoundarySettings {
    /// The Unix-domain socket the node listens on.
    ///
    /// **Must be absolute.** A relative path is resolved against whatever
    /// directory the node happened to be started from, which makes the endpoint
    /// a different file depending on how it was launched -- and the one thing a
    /// participant has to be able to find is where to connect.
    pub socket: PathBuf,
    /// The accounts that may have a request signed.
    ///
    /// ONE LIST, whose entries are read by shape: all digits is a Unix uid,
    /// `S-1-...` is a Windows SID. Two keys would be two ways to say one thing
    /// and a third state where they disagree. Anything that is neither shape is
    /// refused by name at load, because an entry nobody can classify is an entry
    /// nobody can audit.
    ///
    /// **Empty authorizes nobody and is refused**, rather than read as "no
    /// restriction". `SA004` holds the same rule one layer down.
    pub authorized_accounts: Vec<String>,
}

impl SendBoundarySettings {
    /// Turn the configured account list into principals, or say which entry
    /// could not be read.
    ///
    /// A uid is parsed as `u32` and nothing wider: a value that does not fit is
    /// not a uid on any system this runs on, and accepting it would put a
    /// number in the allow-list that can never match.
    pub(crate) fn principals(&self) -> Result<Vec<super::send_attribution::Principal>, String> {
        use super::send_attribution::Principal;
        let mut out = Vec::with_capacity(self.authorized_accounts.len());
        for entry in &self.authorized_accounts {
            let e = entry.trim();
            if e.is_empty() {
                return Err(
                    "an entry in `wallet.boundary.authorized_accounts` is empty".to_string()
                );
            }
            if e.chars().all(|c| c.is_ascii_digit()) {
                let uid: u32 = e.parse().map_err(|_| {
                    format!("`{e}` is all digits but is not a uid this system could report")
                })?;
                out.push(Principal::Uid(uid));
            } else if e.starts_with("S-1-") {
                out.push(Principal::Sid(e.to_string()));
            } else {
                return Err(format!(
                    "`{e}` is neither a Unix uid (all digits) nor a Windows SID \
                     (`S-1-...`). An entry nobody can classify is an entry nobody \
                     can audit, so it is refused rather than ignored"
                ));
            }
        }
        Ok(out)
    }
}

/// The `[wallet]` table.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalletSettings {
    /// How the wallet file is stored.
    pub encryption: WalletEncryption,
    /// Who may ask this node to sign.
    ///
    /// **ABSENT IS ITS OWN STATE**, like the `[wallet]` table above it, and it
    /// is what every `node.toml` written before cycle 18 carries. It does not
    /// mean one fixed value: see [`SigningTrust::default_when_unset`], which
    /// keeps the private testnet exactly as it was and fails closed on the
    /// participant networks. Reading and saving a file never adds the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing: Option<SigningTrust>,
    /// Where the authenticated send boundary listens, and whom it accepts.
    ///
    /// **Absent is its own state**, and absent is what every `node.toml` written
    /// before M-14 carries. Present without
    /// `signing = "authenticated-boundary"` is refused, and that switch without
    /// this table is refused, so the two cannot drift apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary: Option<SendBoundarySettings>,
}

/// A node's complete configuration.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeConfig {
    /// The network identifier. Must name a [`NetworkProfile`] this build can run.
    pub network: String,
    /// Where the chain, wallet, and index live.
    pub data_dir: PathBuf,
    /// Peers contacted for headers and block bodies.
    ///
    /// An entry is a host (the node's own `p2p_port` is appended) or an explicit
    /// `host:port`. See [`NodeConfig::peers_for`] for why the port matters.
    pub peers: Vec<String>,
    /// Peers contacted for transaction relay, when they are not the same
    /// addresses as [`NodeConfig::peers`].
    ///
    /// Empty is the ordinary case: a peer that publishes one host runs both
    /// listeners on their default ports, and both transports find it. This list
    /// exists for the fleet where they do not — see [`NodeConfig::peers_for`].
    #[serde(default)]
    pub relay_peers: Vec<String>,
    /// Seed nodes contacted first on startup.
    pub seeds: Vec<String>,
    /// Which listeners run.
    pub services: ServiceSettings,
    /// Mining.
    pub mining: MiningSettings,
    /// Hardening.
    pub hardening: HardeningSettings,
    /// Log verbosity: `error`, `warn`, `info`, or `debug`.
    pub log_level: String,
    /// The wallet storage policy. **Absent is its own state**, not `none`: a
    /// directory created before the policy existed has no `[wallet]` table, and
    /// loading and saving such a file never adds one (§7 of the wallet
    /// encryption design). Every directory `init` creates has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallet: Option<WalletSettings>,
    /// Explicit experimental Tor support; absent by default.
    #[cfg(feature = "experimental-ap1")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tor: Option<super::peer_transport::TorSettings>,
}

impl Default for NodeConfig {
    fn default() -> NodeConfig {
        NodeConfig {
            network: testnet::NETWORK_ID.to_string(),
            data_dir: PathBuf::from("veltris-testnet"),
            peers: Vec::new(),
            relay_peers: Vec::new(),
            seeds: testnet::DEFAULT_SEEDS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            services: ServiceSettings::default(),
            mining: MiningSettings::default(),
            hardening: HardeningSettings::default(),
            log_level: "info".to_string(),
            wallet: None,
            #[cfg(feature = "experimental-ap1")]
            tor: None,
        }
    }
}

impl NodeConfig {
    /// A configuration rooted at `data_dir`.
    pub fn for_dir(data_dir: impl Into<PathBuf>) -> NodeConfig {
        NodeConfig {
            data_dir: data_dir.into(),
            ..NodeConfig::default()
        }
    }

    /// A configuration for `profile`'s network, rooted at `data_dir`, with that
    /// network's own ports and seeds. Refused for a network whose ports or seeds
    /// are not decided — they are never borrowed from another network.
    pub fn for_network(
        profile: &NetworkProfile,
        data_dir: impl Into<PathBuf>,
    ) -> Result<NodeConfig, ConfigError> {
        let unavailable = |reason| ConfigError::NetworkUnavailable {
            network: profile.id,
            reason,
        };
        let ports = profile
            .ports
            .ok_or(unavailable("its default ports have not been decided"))?;
        let seeds = profile
            .seeds
            .ok_or(unavailable("its seed nodes have not been decided"))?;
        Ok(NodeConfig {
            network: profile.id.to_string(),
            data_dir: data_dir.into(),
            seeds: seeds.iter().map(|s| s.to_string()).collect(),
            services: ServiceSettings {
                p2p_port: ports.p2p,
                relay_port: ports.relay,
                observe_port: ports.rpc,
                ..ServiceSettings::default()
            },
            mining: MiningSettings {
                max_hashes_per_round: default_hashes_per_round(&profile.pow_params),
                ..MiningSettings::default()
            },
            ..NodeConfig::default()
        })
    }

    /// The network this configuration names — refused if this build does not
    /// know it, or knows it but cannot run it yet.
    pub fn profile(&self) -> Result<NetworkProfile, ConfigError> {
        let profile = NetworkProfile::by_id(&self.network)
            .ok_or_else(|| ConfigError::UnknownNetwork(self.network.clone()))?;
        if let Some(reason) = profile.unavailable_reason() {
            return Err(ConfigError::NetworkUnavailable {
                network: profile.id,
                reason,
            });
        }
        Ok(profile)
    }

    /// The wallet storage policy, or `None` when `node.toml` has no `[wallet]`
    /// table.
    pub fn wallet_encryption(&self) -> Option<WalletEncryption> {
        self.wallet.as_ref().map(|w| w.encryption)
    }

    /// Who may ask this node to sign.
    ///
    /// AN UNSET KEY — AND NO `[wallet]` TABLE AT ALL — IS DECIDED BY THE
    /// NETWORK, not by one global default: [`SigningTrust::default_when_unset`].
    /// The private testnet keeps the behaviour of every earlier cycle, so no
    /// development directory changes meaning by being read by this build; the
    /// participant networks fail closed, because on those the thing an unset
    /// key would be permitting is unauthenticated.
    ///
    /// THIS IS THE WHOLE ENFORCEMENT POINT. `send.rs::validate_and_sign` asks
    /// this and nothing else, as its first statement.
    pub fn signing_trust(&self) -> SigningTrust {
        match self.wallet.as_ref().and_then(|w| w.signing) {
            // FAILS CLOSED EVEN IF THE REFUSAL WAS BYPASSED. CYCLE 19,
            // PRIORITY 2.
            //
            // `validate` refuses this configuration, so a node started from a
            // `node.toml` cannot reach here with it. This is the second
            // layer, and it is not redundant: a `NodeConfig` is an ordinary
            // Rust value that tests, callers and future code construct
            // directly without passing `validate`, and the one thing that
            // must not depend on remembering to validate is whether the
            // signing key can be reached on a participant network.
            Some(explicit) if !explicit.permitted_on(&self.network) => SigningTrust::Disabled,
            // THE SAME SECOND LAYER, FOR THE SAME REASON, AROUND M-14's VALUE.
            //
            // `validate` refuses `authenticated-boundary` while
            // `PARTICIPANT_SIGNING_ACCEPTED` is false, or on a platform with no
            // boundary listener. A `NodeConfig` built in code reaches here
            // without passing `validate`, so the answer is forced again here.
            // If this arm is ever removed, a directly constructed config could
            // reach the key on a build that has not accepted participant
            // signing.
            Some(SigningTrust::AuthenticatedBoundary) if !Self::boundary_signing_available() => {
                SigningTrust::Disabled
            }
            // AND THE SWITCH WITHOUT ITS TABLE IS NOT A POLICY.
            //
            // `validate` refuses the half-written file; this makes the
            // half-written *value* refuse too, so a config assembled in code
            // cannot enable a boundary that has no socket and no allow-list.
            Some(SigningTrust::AuthenticatedBoundary)
                if self
                    .wallet
                    .as_ref()
                    .and_then(|w| w.boundary.as_ref())
                    .is_none() =>
            {
                SigningTrust::Disabled
            }
            Some(explicit) => explicit,
            None => SigningTrust::default_when_unset(&self.network),
        }
    }

    /// Whether this build can honour `authenticated-boundary` at all.
    ///
    /// Two conditions, both of which are facts about the BUILD and not about the
    /// operator's file:
    ///
    /// 1. `PARTICIPANT_SIGNING_ACCEPTED` -- a source constant, `false` in every
    ///    shipping build, so that switching it on requires editing code a
    ///    reviewer reads rather than passing a build flag.
    /// 2. A boundary listener exists for this platform. On Unix it is
    ///    `send_boundary::Boundary` over `SO_PEERCRED`. On Windows the
    ///    authenticated channel is `win_sign_ipc`, whose two bounded-I/O
    ///    limitations are M-14 item 5 and are NOT closed, so this build does not
    ///    offer the value there. Saying so is better than offering a setting
    ///    whose enforcement is half-built.
    pub fn boundary_signing_available() -> bool {
        super::send_attribution::PARTICIPANT_SIGNING_ACCEPTED && cfg!(unix)
    }

    /// Where the configuration file lives inside a data directory.
    pub fn path_in(data_dir: &Path) -> PathBuf {
        data_dir.join("node.toml")
    }
    /// Where the chain lives.
    pub fn chain_dir(&self) -> PathBuf {
        self.data_dir.join("chain")
    }
    /// Where the wallet lives.
    pub fn wallet_path(&self) -> PathBuf {
        self.data_dir.join("wallet.vwlt")
    }
    /// Where the explorer index lives.
    pub fn index_path(&self) -> PathBuf {
        self.data_dir.join("explorer.vexi")
    }

    /// The configured verbosity.
    ///
    /// Falls back to [`LogLevel::Info`] rather than failing: [`validate`] has
    /// already refused anything unparseable, so reaching the fallback means a
    /// caller built a configuration by hand and skipped validation — in which
    /// case the useful behaviour is the default, not a panic in a log call.
    ///
    /// [`validate`]: NodeConfig::validate
    pub fn level(&self) -> LogLevel {
        LogLevel::parse(&self.log_level).unwrap_or(LogLevel::Info)
    }

    /// The bind address for a port.
    pub fn bind(&self, port: u16) -> String {
        format!("{}:{}", self.services.bind_address, port)
    }

    /// Every peer to dial: this network's published seeds, then `seeds` and
    /// `peers` from node.toml, de-duplicated in order.
    ///
    /// The published seeds are read from the network profile compiled into this
    /// binary, not only from the copy `init` wrote into node.toml. So a release
    /// that changes the seed list reaches nodes initialized before it, without
    /// anyone editing a file; a retired seed still listed in node.toml is dialled
    /// too, and simply fails to connect.
    pub fn all_peers(&self) -> Vec<String> {
        let published = NetworkProfile::by_id(&self.network)
            .and_then(|p| p.seeds)
            .unwrap_or(&[]);
        merge_peers(published, &self.seeds, &self.peers)
    }

    /// The peers to dial for one transport, each resolved to `host:port`.
    ///
    /// # Why this is not one list (Phase 123, finding F-2)
    ///
    /// A node speaks two protocols on two ports: headers and block bodies on
    /// `p2p_port`, transaction relay on `relay_port`. They have different frame
    /// magics, and a listener that receives the other family's frame reads a bad
    /// magic — correctly scoring the sender for a malformed packet.
    ///
    /// Until now both transports shared one peer list, and told the ports apart
    /// only by appending the node's own default when an entry had none. That
    /// works for a peer publishing a bare host, and breaks for anything else: an
    /// entry that pins a port pins the **block** port, and the relay transport
    /// dialled it anyway. The result was relay frames arriving at a block-body
    /// listener, malformed-packet offences against a well-behaved peer, and
    /// eventually a ban. A local fleet — where every node has its own
    /// OS-assigned pair of ports — reproduced it in minutes: 6 malformed frames
    /// in 21 connections, one ban.
    ///
    /// So the rule is: **an address is only dialled on a transport when its port
    /// is known to belong to that transport.**
    ///
    /// * `Blocks` — every peer; a bare host gets `p2p_port`.
    /// * `Relay` — [`NodeConfig::relay_peers`] when it is set; otherwise the
    ///   bare-host entries of `peers` with `relay_port` appended. An entry that
    ///   pins a port is **not** relayed to, because that port names a block
    ///   listener. [`NodeConfig::unroutable_relay_peers`] reports those, so the
    ///   omission is visible rather than silent.
    pub fn peers_for(&self, transport: Transport) -> Vec<String> {
        match transport {
            Transport::Blocks => self
                .all_peers()
                .iter()
                .map(|p| with_port(p, self.services.p2p_port))
                .collect(),
            Transport::Relay if !self.relay_peers.is_empty() => {
                let mut out: Vec<String> = Vec::new();
                for p in &self.relay_peers {
                    let entry = with_port(p, self.services.relay_port);
                    if !out.contains(&entry) {
                        out.push(entry);
                    }
                }
                out
            }
            Transport::Relay => self
                .all_peers()
                .iter()
                .filter(|p| !has_port(p))
                .map(|p| with_port(p, self.services.relay_port))
                .collect(),
        }
    }

    /// Peers that cannot be reached for transaction relay: entries that pin a
    /// block port, with no `relay_peers` to say where their relay listener is.
    ///
    /// Not an error — a fleet may deliberately run block-only peers. It is
    /// reported so an operator who expected relay to work can see why it did not.
    pub fn unroutable_relay_peers(&self) -> Vec<String> {
        if !self.relay_peers.is_empty() {
            return Vec::new();
        }
        self.all_peers()
            .into_iter()
            .filter(|p| has_port(p))
            .collect()
    }

    /// Reject a configuration a node cannot run.
    pub fn validate(&self) -> Result<(), ConfigError> {
        // THE EXPERIMENTAL ADMISSION INGRESS IS REFUSED HERE, FIRST, BEFORE
        // ANYTHING IS OPENED OR BOUND (Codex Cycle 13: "the check runs AFTER
        // ordinary P2P and relay listener setup. Move it into configuration
        // validation or the beginning of startup, before stores or services
        // are opened").
        //
        // Cycle 13 refused this surface and refused it too late. The refusal
        // sat in `Node::start` after the P2P and relay listeners had been
        // bound -- and `Node::open` had already opened the chain stores and
        // taken the data-directory lock before that. So a participant who
        // typed the key into node.toml got a refusal, having first opened two
        // network listeners and a chain store. Failing closed means failing
        // before doing anything, not reporting afterwards.
        //
        // `validate` is the earliest point every entry point passes through:
        // `Node::open_with_access` calls it before resolving the profile, and
        // `check` calls it without opening anything at all.
        #[cfg(feature = "experimental-ap1")]
        if self.tor.as_ref().and_then(|t| t.ingress.as_ref()).is_some() {
            return Err(ConfigError::ExperimentalRefused(
                "the experimental anonymous admission ingress ([tor] ingress)",
            ));
        }
        self.profile()?;
        // THE PARTICIPANT SIGNING BOUNDARY, REFUSED AT CONFIGURATION TIME.
        // CYCLE 19, PRIORITY 2. See [`SigningTrust::permitted_on`] for why a
        // refusal and not a downgrade.
        if let Some(explicit) = self.wallet.as_ref().and_then(|w| w.signing) {
            if !explicit.permitted_on(&self.network) {
                return Err(ConfigError::BadValue {
                    field: "wallet.signing",
                    got: explicit.as_str().to_string(),
                    expected: "\"disabled\" on this network. `same-account` means any \
                               process running as this Windows account may have a \
                               transaction signed, which is not authentication (a \
                               same-account process opens this one with \
                               PROCESS_ALL_ACCESS), and it is accepted only on the \
                               private testnet, which is the development network. The \
                               cross-account boundary that would replace it is not \
                               implemented: see docs/SIGNING-TRUST.md. Remove the key \
                               or set it to \"disabled\"",
                });
            }
        }
        // THE AUTHENTICATED BOUNDARY. M-14 item 6.
        //
        // ORDER MATTERS HERE AND IT IS NOT THE OBVIOUS ONE. The acceptance gate
        // -- "this build does not accept participant signing" -- is checked
        // LAST, after the shape of the configuration. Checking it first reads as
        // the safer order and is the worse one, for two reasons:
        //
        //   * An operator who wrote a half-finished boundary configuration has
        //     made a mistake about the file, and telling them about the build
        //     constant instead of about their mistake sends them to the wrong
        //     place.
        //   * Every shape refusal below would become unreachable in a shipping
        //     build, and therefore untestable, and therefore a set of checks
        //     whose failure path nobody had ever observed -- which is exactly
        //     the defect cycle 12 and cycle 16 recorded.
        //
        // So: the file is checked for being a coherent statement of a policy
        // first, and only a coherent one is then refused for not being accepted.
        let wallet_signing = self.wallet.as_ref().and_then(|w| w.signing);
        let boundary = self.wallet.as_ref().and_then(|w| w.boundary.as_ref());
        // THE TWO HALVES TRAVEL TOGETHER. A switch with no parameters and
        // parameters with no switch are both half-written policies, and a
        // half-written policy is refused rather than half-applied.
        if wallet_signing == Some(SigningTrust::AuthenticatedBoundary) && boundary.is_none() {
            return Err(ConfigError::BadValue {
                field: "wallet.signing",
                got: SigningTrust::AuthenticatedBoundary.as_str().to_string(),
                expected: "a `[wallet.boundary]` table beside it, giving `socket` and \
                           `authorized_accounts`. The switch alone names a boundary \
                           with no endpoint and nobody authorized",
            });
        }
        if boundary.is_some() && wallet_signing != Some(SigningTrust::AuthenticatedBoundary) {
            return Err(ConfigError::BadValue {
                field: "wallet.boundary",
                got: "present".to_string(),
                expected: "no `[wallet.boundary]` table unless `signing` is \
                           \"authenticated-boundary\". Parameters for a boundary that \
                           is not switched on read as though it were",
            });
        }
        if let Some(b) = boundary {
            if b.authorized_accounts.is_empty() {
                return Err(ConfigError::BadValue {
                    field: "wallet.boundary.authorized_accounts",
                    got: "[]".to_string(),
                    expected: "at least one account. An empty list authorizes nobody \
                               and is refused rather than read as \"no restriction\"",
                });
            }
            if let Err(why) = b.principals() {
                return Err(ConfigError::BadValue {
                    field: "wallet.boundary.authorized_accounts",
                    got: why,
                    expected: "every entry to be a Unix uid (all digits) or a Windows \
                               SID (`S-1-...`)",
                });
            }
            // A LEADING `/`, CHECKED AS TEXT AND NOT WITH `Path::is_absolute`.
            //
            // `is_absolute` asks the platform doing the asking. On Windows
            // `/run/veltris/send.sock` is NOT absolute -- it has no drive -- so a
            // Windows build running `check` on a participant's node.toml would
            // refuse a perfectly good socket path, and refuse it with a reason
            // that is wrong. The path describes a Unix-domain socket whatever
            // machine reads the file, so the question is a question about the
            // text: does it begin at the root.
            //
            // One file, one answer, on both platforms. An operator who asks
            // somebody on Windows to look at their configuration gets the same
            // verdict they would get on the host it runs on.
            let socket_text = b.socket.to_string_lossy();
            if !socket_text.starts_with('/') {
                return Err(ConfigError::BadValue {
                    field: "wallet.boundary.socket",
                    got: b.socket.display().to_string(),
                    expected: "an absolute Unix path, beginning with `/`. A relative \
                               one is resolved against whatever directory the node was \
                               started from, so the endpoint would move with the launch",
                });
            }
        }
        // AND ONLY NOW: A COHERENT ENABLING POLICY, REFUSED BECAUSE THIS BUILD
        // HAS NOT ACCEPTED PARTICIPANT SIGNING.
        //
        // REFUSED AT LOAD RATHER THAN IGNORED AT THE MOMENT IT MATTERS. An
        // operator who writes this value has decided something; if the node
        // started and quietly signed nothing, they would go on believing it was
        // in force. The message names the constant, because the answer to "why
        // not" is in source a reviewer reads and not in a setting they can
        // change.
        if wallet_signing == Some(SigningTrust::AuthenticatedBoundary)
            && !Self::boundary_signing_available()
        {
            return Err(ConfigError::BadValue {
                field: "wallet.signing",
                got: SigningTrust::AuthenticatedBoundary.as_str().to_string(),
                expected: if cfg!(unix) {
                    "\"disabled\". The authenticated send boundary is implemented \
                     and controlled, but participant signing is not yet an accepted \
                     feature of this build: `PARTICIPANT_SIGNING_ACCEPTED` in \
                     src/econ_node/send_attribution.rs is false and only a source \
                     change a reviewer reads can alter it. Nothing you can write in \
                     this file will turn it on, which is deliberate. See \
                     docs/SIGNING-TRUST.md"
                } else {
                    "\"disabled\". This build has no send-boundary listener on this \
                     platform. The authenticated channel here is the named pipe in \
                     win_sign_ipc, and its two bounded-I/O limitations ARE now \
                     closed -- both the read that precedes identification and the \
                     reply flush are bounded in time as well as in bytes -- but \
                     nothing routes a send request through that pipe: \
                     `accept_authorized_send` takes a Unix-domain listener, and \
                     there is no named-pipe equivalent of it. The component is \
                     ready and the wiring does not exist, so the value is not \
                     offered rather than offered unenforced. See docs/SIGNING-TRUST.md"
                },
            });
        }
        // CYCLE-8 E: TOR-ONLY, checked here so an operator learns at
        // `check` and not after their address has reached a relay. First,
        // before any other field: a node that must not touch the clearnet
        // should refuse for that reason and not for a port clash.
        #[cfg(feature = "experimental-ap1")]
        if let Some(tor) = &self.tor {
            if tor.only {
                for (field, list) in [
                    ("peers", &self.peers),
                    ("relay_peers", &self.relay_peers),
                    ("seeds", &self.seeds),
                ] {
                    if let Some(bad) = list.iter().find(|t| !tor.reachable(t)) {
                        return Err(ConfigError::BadAddress {
                            field,
                            got: shown(bad),
                        });
                    }
                }
                // AND THE SEEDS COMPILED INTO THIS BUILD.
                //
                // The three lists above are the ones an operator writes, and
                // each gets its own field name because that is the useful
                // message. But `peers_for` dials `all_peers()`, which merges
                // the PROFILE'S OWN `seeds` as well — so without this sweep a
                // Tor-only node on a network with clearnet seeds would pass
                // `check` and then refuse every seed at dial time. The
                // guarantee held either way — nothing can build a clearnet
                // target — but the refusal arrived in the wrong place, which
                // is the difference between a configuration error an operator
                // can fix and a node that starts and reaches nothing.
                //
                // Moot today: the public testnet's `DEFAULT_SEEDS` is empty
                // and mainnet's `seeds` is `None`. It is exactly the thing
                // that would bite once the genesis ceremony sets a seed list.
                if let Some(bad) = self.all_peers().iter().find(|t| !tor.reachable(t)) {
                    return Err(ConfigError::BadAddress {
                        field: "seeds (compiled into this build)",
                        got: shown(bad),
                    });
                }
            }
        }
        if self.services.bind_address.is_empty() {
            return Err(ConfigError::Invalid("bind_address must not be empty"));
        }
        // A bind address that does not parse used to be accepted here and fail
        // later, at bind, as `Listener("bind p2p listener")` — a message that
        // says nothing about which field is wrong (Phase 125).
        if self.services.bind_address.parse::<IpAddr>().is_err() {
            return Err(ConfigError::BadValue {
                field: "bind_address",
                got: shown(&self.services.bind_address),
                expected: "an IP address this host owns — `127.0.0.1` for local \
                           only, `0.0.0.0` to accept peers from the network",
            });
        }
        if self.mining.max_hashes_per_round == 0 {
            return Err(ConfigError::Invalid(
                "max_hashes_per_round must be at least 1",
            ));
        }
        // Silently truncating an operator's tag is worse than refusing it: the
        // tag goes in every block this node mines and cannot be changed after.
        if self.mining.coinbase_tag.len() > COINBASE_TAG_BYTES {
            return Err(ConfigError::BadValue {
                field: "coinbase_tag",
                got: shown(&self.mining.coinbase_tag),
                expected: "at most 24 bytes",
            });
        }
        if self.services.observe_bind.parse::<IpAddr>().is_err() {
            return Err(ConfigError::BadValue {
                field: "observe_bind",
                got: shown(&self.services.observe_bind),
                expected: "an IP address this host owns — `127.0.0.1` unless you \
                           have a private interface for monitoring",
            });
        }
        // Two listeners on one port is not a configuration, it is a startup
        // failure with a confusing message. This replaces the p2p/relay-only
        // check that stood here: with a third listener the pairs multiply, and
        // one rule over the whole set cannot go out of step with itself the way
        // three hand-written comparisons can (Phase 126).
        let listeners = [
            (
                self.services.p2p_enabled,
                self.services.p2p_port,
                "p2p_port",
            ),
            (
                self.services.relay_enabled,
                self.services.relay_port,
                "relay_port",
            ),
            (
                self.services.observe_enabled,
                self.services.observe_port,
                "observe_port",
            ),
        ];
        for (i, (on, port, _)) in listeners.iter().enumerate() {
            for (other_on, other_port, other_name) in listeners.iter().skip(i + 1) {
                // Port 0 means "let the OS choose", so two of them never collide.
                if *on && *other_on && port == other_port && *port != 0 {
                    return Err(ConfigError::BadValue {
                        field: other_name,
                        got: other_port.to_string(),
                        expected: "a port no other enabled listener already uses",
                    });
                }
            }
        }
        if !LOG_LEVELS.contains(&self.log_level.as_str()) {
            return Err(ConfigError::BadValue {
                field: "log_level",
                got: shown(&self.log_level),
                expected: "one of `error`, `warn`, `info`, `debug`",
            });
        }
        // Every peer entry, up front. These used to be parsed on the first
        // synchronization round, so a typo in `node.toml` surfaced minutes later
        // as a failed sync rather than at startup.
        #[cfg(feature = "experimental-ap1")]
        if let Some(tor) = &self.tor {
            if !tor.valid() || !self.hardening.enabled {
                return Err(ConfigError::Invalid(
                    "invalid experimental Tor budgets or hardening disabled",
                ));
            }
            if self.services.observe_enabled
                && !self
                    .services
                    .observe_bind
                    .parse::<IpAddr>()
                    .is_ok_and(|a| a.is_loopback())
            {
                return Err(ConfigError::Invalid(
                    "Tor mode requires local-only administration",
                ));
            }
            if tor.ingress.is_some()
                && (!self.services.p2p_enabled
                    || !self.services.relay_enabled
                    || !self
                        .services
                        .bind_address
                        .parse::<IpAddr>()
                        .is_ok_and(|a| a.is_loopback()))
            {
                return Err(ConfigError::Invalid(
                    "Tor ingress requires both hardened local peer services",
                ));
            }
        }
        self.check_addresses("peers", &self.peers, self.services.p2p_port)?;
        self.check_addresses("relay_peers", &self.relay_peers, self.services.relay_port)?;
        self.check_addresses("seeds", &self.seeds, self.services.p2p_port)?;
        self.hardening
            .limits()
            .validate()
            .map_err(ConfigError::Invalid)?;
        Ok(())
    }

    /// Every entry in one peer list must resolve to a socket address once this
    /// node's default port is appended. Resolution is by parse, not by DNS: a
    /// node must be able to validate its configuration offline.
    fn check_addresses(
        &self,
        field: &'static str,
        entries: &[String],
        default_port: u16,
    ) -> Result<(), ConfigError> {
        for entry in entries {
            if entry.trim().is_empty() {
                return Err(ConfigError::BadAddress {
                    field,
                    got: String::new(),
                });
            }
            let direct = with_port(entry, default_port).parse::<SocketAddr>().is_ok();
            #[cfg(feature = "experimental-ap1")]
            let onion = entry == entry.trim()
                && (default_port != 0 || has_port(entry))
                && self.tor.is_some()
                && matches!(
                    crate::anonymous_admission::transport::Endpoint::parse(
                        entry,
                        default_port.max(1)
                    ),
                    Ok(crate::anonymous_admission::transport::Endpoint::Onion { .. })
                );
            #[cfg(not(feature = "experimental-ap1"))]
            let onion = false;
            if !direct && !onion {
                return Err(ConfigError::BadAddress {
                    field,
                    got: shown(entry),
                });
            }
        }
        Ok(())
    }

    /// Configuration that is valid but probably not what the operator meant.
    ///
    /// These are **warnings, never errors**: every one of them is a legitimate
    /// choice for somebody. A node that refused to start over them would be
    /// wrong; a node that stays silent about them leaves an operator wondering
    /// why nobody ever connects.
    pub fn advisories(&self) -> Vec<String> {
        let mut out = Vec::new();
        let loopback = self
            .services
            .bind_address
            .parse::<IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false);
        #[cfg(feature = "experimental-ap1")]
        let tor_configured = self.tor.is_some();
        #[cfg(not(feature = "experimental-ap1"))]
        let tor_configured = false;
        if loopback && tor_configured {
            out.push("peer listeners are loopback-only; the full node dials configured onion peers through local SOCKS. Incoming onion peers require explicit anonymous ingress and separate Tor mappings; do not expose administration.".to_string());
        }
        if loopback && !tor_configured {
            out.push(
                "bind_address is loopback, so no other host can reach this node. \
                 Set it to 0.0.0.0 (and open the ports) to accept peers."
                    .to_string(),
            );
        }
        if self.all_peers().is_empty() {
            out.push(
                "no peers and no seeds are configured, so this node will not \
                 synchronize with anyone. Add at least one under `peers`."
                    .to_string(),
            );
        }
        // The operator surface is read-only and cannot spend or control
        // anything, so this is a warning rather than a refusal. It is still
        // worth saying: it publishes this node's height, tip, and peer count to
        // whoever asks, and it is one more thing to point a flood at.
        if self.services.observe_enabled
            && !self
                .services
                .observe_bind
                .parse::<IpAddr>()
                .map(|ip| ip.is_loopback())
                .unwrap_or(false)
        {
            out.push(format!(
                "observe_bind is {}, so the operator surface is reachable from \
                 outside this host. It is read-only — no wallet, no control — \
                 but it does publish this node's chain state. Prefer loopback \
                 with an SSH tunnel, or a private interface.",
                self.services.observe_bind
            ));
        }
        if !self.hardening.enabled {
            out.push(
                "hardening is disabled: the connection bounds are widened, not \
                 removed. Leave it on unless you are debugging."
                    .to_string(),
            );
        }
        if !loopback && self.mining.payout_address.is_empty() {
            out.push(
                "no payout_address is set, so mining would pay this node's first \
                 wallet key. Set it explicitly if the coins should go elsewhere."
                    .to_string(),
            );
        }
        let unroutable = self.unroutable_relay_peers();
        if !unroutable.is_empty() {
            out.push(format!(
                "{} peer entry/entries pin a port, so they are dialled for blocks \
                 but not for transaction relay. Add their relay address under \
                 `relay_peers` if they run one.",
                unroutable.len()
            ));
        }
        out
    }

    /// Render as TOML.
    pub fn to_toml(&self) -> Result<String, ConfigError> {
        toml::to_string_pretty(self).map_err(|e| ConfigError::Malformed(e.to_string()))
    }

    /// Parse from TOML.
    pub fn from_toml(text: &str) -> Result<NodeConfig, ConfigError> {
        let cfg: NodeConfig =
            toml::from_str(text).map_err(|e| ConfigError::Malformed(e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Write to `path` (creating the parent directory).
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir).map_err(|_| ConfigError::Io("create directory"))?;
            }
        }
        // Atomic (temp, fsync, rename, directory fsync): a failure leaves the
        // old file whole. Never through a symlink; mode at most 0640, owner
        // kept (see `fs_atomic::replace_config`).
        crate::fs_atomic::replace_config(path, self.to_toml()?.as_bytes())
            .map_err(|_| ConfigError::Io("write config"))
    }

    /// Read from `path`.
    pub fn load(path: &Path) -> Result<NodeConfig, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|_| ConfigError::Io("read config"))?;
        NodeConfig::from_toml(&text)
    }

    /// Load the configuration in `data_dir`, generating a default one on first
    /// run. Returns the configuration and whether it was just created.
    pub fn load_or_create(data_dir: &Path) -> Result<(NodeConfig, bool), ConfigError> {
        NodeConfig::load_or_create_for(data_dir, &testnet::profile())
    }

    /// [`NodeConfig::load_or_create`], generating a configuration for `profile`
    /// when there is none. An existing file is loaded as it is.
    pub fn load_or_create_for(
        data_dir: &Path,
        profile: &NetworkProfile,
    ) -> Result<(NodeConfig, bool), ConfigError> {
        let path = NodeConfig::path_in(data_dir);
        if path.exists() {
            return Ok((NodeConfig::load(&path)?, false));
        }
        let cfg = NodeConfig::for_network(profile, data_dir)?;
        cfg.validate()?;
        cfg.save(&path)?;
        Ok((cfg, true))
    }
}

/// Nonces per mining round for a network's proof of work, as `init` writes it.
///
/// The node synchronizes and relays only between rounds, so a round must last
/// seconds, not hours. Development-scale parameters (below the 8 MiB spec
/// minimum) keep the long-standing 200,000. Full-scale ones get about two
/// seconds of single-core work: cost grows with the scratchpad (filled, then
/// hashed: two passes of 64-byte blocks) and with the iterations, at about
/// 60 ns per unit (63 ms per hash measured at 16 MiB / 2^19).
fn default_hashes_per_round(params: &crate::veltrishash::VeltrisHashParams) -> u64 {
    const LIGHT_DEFAULT: u64 = 200_000;
    if params.scratchpad_bytes < crate::veltrishash::MIN_SCRATCHPAD_BYTES {
        return LIGHT_DEFAULT;
    }
    let units = (params.scratchpad_bytes as u64 / 64) * 2 + u64::from(params.iterations);
    (2_000_000_000 / units.saturating_mul(60).max(1)).clamp(1, LIGHT_DEFAULT)
}

/// Published seeds, then configured seeds, then configured peers, each entry
/// once, in first-seen order.
fn merge_peers(published: &[&str], seeds: &[String], peers: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let all = published
        .iter()
        .map(|s| s.to_string())
        .chain(seeds.iter().cloned())
        .chain(peers.iter().cloned());
    for p in all {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

#[cfg(test)]
mod peer_merge_tests {
    use super::merge_peers;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn without_published_seeds_the_file_order_is_unchanged() {
        assert_eq!(
            merge_peers(&[], &s(&["10.0.0.1"]), &s(&["10.0.0.2", "10.0.0.1"])),
            s(&["10.0.0.1", "10.0.0.2"])
        );
    }

    #[test]
    fn published_seeds_come_first_and_reach_an_old_config() {
        // node.toml was written before the seed list changed: it still names the
        // retired 192.0.2.1. The new seeds from the binary are dialled first; the
        // retired one stays (and just fails to connect); nothing is duplicated.
        let published = ["198.51.100.7", "203.0.113.9"];
        let got = merge_peers(
            &published,
            &s(&["192.0.2.1", "203.0.113.9"]),
            &s(&["10.0.0.5"]),
        );
        assert_eq!(
            got,
            s(&["198.51.100.7", "203.0.113.9", "192.0.2.1", "10.0.0.5"])
        );
    }

    #[test]
    fn an_empty_everything_is_empty() {
        assert!(merge_peers(&[], &[], &[]).is_empty());
    }
}

#[cfg(test)]
mod mining_round_tests {
    use super::{NodeConfig, default_hashes_per_round};
    use crate::veltrishash::VeltrisHashParams;

    #[test]
    fn development_parameters_keep_the_existing_round() {
        // The private testnet's 256 KiB / 4096: unchanged.
        let p = VeltrisHashParams::new(256 * 1024, 4096);
        assert_eq!(default_hashes_per_round(&p), 200_000);
        let cfg = NodeConfig::for_network(&crate::econ_node::testnet::profile(), "d").unwrap();
        assert_eq!(cfg.mining.max_hashes_per_round, 200_000);
    }

    #[test]
    fn full_parameters_get_a_round_of_seconds() {
        // 16 MiB / 2^19 is ~63 ms per hash: about 31 hashes, about two seconds.
        let p = VeltrisHashParams::new(16 * 1024 * 1024, 1 << 19);
        assert_eq!(default_hashes_per_round(&p), 31);
        let p8 = VeltrisHashParams::new(8 * 1024 * 1024, 1 << 19);
        assert_eq!(default_hashes_per_round(&p8), 42);
    }
}

// ======================= the `[wallet] signing` setting ======================
//
// Cycle 18, Priority 4. The gate itself is in `send.rs::validate_and_sign` and
// is tested end to end by SQ707 in `econ_node/tests.rs`; what is tested here is
// the thing an OPERATOR touches -- the line in `node.toml` -- and the two
// promises it makes. A development directory means what it has always meant;
// a participant directory that says nothing signs nothing.
#[cfg(test)]
mod signing_trust_tests {
    use super::{ConfigError, NodeConfig, SigningTrust, WalletEncryption, WalletSettings};

    const PRIVATE: &str = crate::econ_node::testnet::NETWORK_ID;
    const PUBLIC: &str = crate::econ_node::public_testnet::NETWORK_ID;
    const MAINNET: &str = crate::econ_node::mainnet::NETWORK_ID;

    /// A private-testnet config with a `[wallet]` table; `signing` as given.
    fn with_signing(signing: Option<SigningTrust>) -> NodeConfig {
        let mut cfg = NodeConfig::for_network(&crate::econ_node::testnet::profile(), "d").unwrap();
        assert_eq!(
            cfg.network, PRIVATE,
            "the fixture must be the private testnet"
        );
        cfg.wallet = Some(WalletSettings {
            encryption: WalletEncryption::None,
            signing,
            boundary: None,
        });
        cfg
    }

    /// ST801: THE SETTING SURVIVES A WRITE AND A READ, BOTH WAYS.
    ///
    /// The control is in the loop: `same-account` must round-trip too, or a
    /// passing `disabled` would only show that the field exists, not that it
    /// carries what was written.
    #[test]
    fn st801_signing_round_trips_through_node_toml() {
        for want in [SigningTrust::SameAccount, SigningTrust::Disabled] {
            let text = with_signing(Some(want)).to_toml().unwrap();
            assert!(
                text.contains(&format!("signing = \"{}\"", want.as_str())),
                "the operator must be able to SEE the setting in the file they edit; \
                 {want:?} produced:\n{text}"
            );
            let back = NodeConfig::from_toml(&text).unwrap();
            assert_eq!(back.wallet.as_ref().unwrap().signing, Some(want));
            assert_eq!(
                back.signing_trust(),
                want,
                "the setting must mean the same thing after a save and a load"
            );
        }
    }

    /// ST802: A DEVELOPMENT `node.toml` WRITTEN BEFORE CYCLE 18 KEEPS ITS
    /// MEANING, AND SAVING IT DOES NOT ADD THE KEY.
    ///
    /// Every directory this project has ever created on the private testnet
    /// has a `[wallet]` table with no `signing` key. If reading one meant
    /// anything other than `same-account` there, this build would stop signing
    /// on hosts where nothing changed; if SAVING one added the key, a file an
    /// operator never edited would start carrying a security setting they
    /// never chose. Neither may happen.
    #[test]
    fn st802_an_unset_key_on_the_private_testnet_is_same_account() {
        // A REAL pre-cycle-18 file: this build's own output with the line
        // taken out, so nothing about the rest of the file is invented.
        let text = with_signing(Some(SigningTrust::SameAccount))
            .to_toml()
            .unwrap();
        let old = text.replace("signing = \"same-account\"\n", "");
        assert!(
            !old.contains("signing"),
            "the fixture must really have no `signing` key, or ST802 establishes \
             nothing:\n{old}"
        );
        let back = NodeConfig::from_toml(&old).expect("a pre-cycle-18 node.toml must still load");
        assert_eq!(
            back.wallet.as_ref().unwrap().signing,
            None,
            "absent must stay absent"
        );
        assert_eq!(back.signing_trust(), SigningTrust::SameAccount);

        // AND SAVING IT BACK WRITES THE SAME FILE. `skip_serializing_if`, the
        // same rule §7 of the wallet design sets for the `[wallet]` table.
        assert!(
            !back.to_toml().unwrap().contains("signing"),
            "a load-and-save must not ADD the key to a file that did not have it"
        );

        // NO `[wallet]` TABLE AT ALL is the older state still: a directory
        // created before the wallet policy existed.
        let mut bare = with_signing(None);
        bare.wallet = None;
        let back = NodeConfig::from_toml(&bare.to_toml().unwrap()).unwrap();
        assert_eq!(back.signing_trust(), SigningTrust::SameAccount);
        assert!(
            back.wallet.is_none(),
            "reading must not ADD a `[wallet]` table: §7 of the wallet design"
        );
    }

    /// ST803: `trusted-account` IS REFUSED, NOT ACCEPTED AND IGNORED.
    ///
    /// The model this cycle could not implement must not be nameable. An
    /// operator who writes it has to be told it does nothing here, because the
    /// alternative is a host configured with a separation that is not in force
    /// and a file that says it is. See `docs/SIGNING-TRUST.md`.
    #[test]
    fn st803_the_unimplemented_model_cannot_be_named() {
        assert_eq!(SigningTrust::parse("trusted-account"), None);
        let text = with_signing(Some(SigningTrust::SameAccount))
            .to_toml()
            .unwrap()
            .replace(
                "signing = \"same-account\"",
                "signing = \"trusted-account\"",
            );
        let err = NodeConfig::from_toml(&text)
            .expect_err("a config naming the unimplemented model must not load");
        let shown = format!("{err}");
        assert!(
            shown.contains("signing") || shown.contains("trusted-account"),
            "the refusal must point at the key the operator wrote: {shown}"
        );

        // THE CONTROL: the same file with a value this build does enforce
        // loads. The refusal above is about the VALUE, not about the file.
        let ok = with_signing(Some(SigningTrust::SameAccount))
            .to_toml()
            .unwrap()
            .replace("signing = \"same-account\"", "signing = \"disabled\"");
        assert_eq!(
            NodeConfig::from_toml(&ok).unwrap().signing_trust(),
            SigningTrust::Disabled
        );
    }

    /// ST804: AN UNSET KEY FAILS CLOSED ON EVERY PARTICIPANT NETWORK.
    ///
    /// THIS IS THE DIRECTIVE'S REQUIREMENT, and it is the one a reviewer
    /// should read first: "Fail closed when the required trusted-account
    /// separation is unavailable… leave participant signing disabled."
    ///
    /// A switch that existed but defaulted to on would leave every participant
    /// directory signing for any same-account process exactly as cycle 17's
    /// finding describes, with a setting in the tree that made it look
    /// addressed. The private testnet in the same test is the control: the
    /// refusal is a property of the NETWORK, not of an unset key as such.
    #[test]
    fn st804_an_unset_key_fails_closed_off_the_development_network() {
        for network in [
            PUBLIC,
            MAINNET,
            "veltris-some-network-this-build-never-heard-of",
        ] {
            // `signing_trust` reads the network ID and the key, and nothing
            // else, so renaming the fixture's network is the whole difference.
            let mut cfg = with_signing(None);
            cfg.network = network.to_string();
            assert_eq!(
                cfg.signing_trust(),
                SigningTrust::Disabled,
                "a `{network}` directory that says nothing about signing must sign nothing"
            );
            assert_eq!(
                SigningTrust::default_when_unset(network),
                SigningTrust::Disabled
            );

            // No `[wallet]` table at all is the same answer.
            let mut bare = cfg.clone();
            bare.wallet = None;
            assert_eq!(bare.signing_trust(), SigningTrust::Disabled);

            // ===== AND AN OPERATOR CANNOT SAY OTHERWISE. CYCLE 19. =====
            //
            // THIS ASSERTION WAS REVERSED, AND IT IS THE FINDING. Cycle 18
            // wrote, here, under the heading "AND AN OPERATOR CAN STILL SAY SO
            // EXPLICITLY":
            //
            //     assert_eq!(cfg.signing_trust(), SigningTrust::SameAccount);
            //
            // So this suite PASSED while asserting that a participant could
            // turn same-account signing on, on mainnet, with one line of
            // `node.toml` -- and cycle 18 reported participant signing as
            // disabled. The cycle-18 review read the same code and said the
            // accurate thing: "The disabled gate is real, but it is a default
            // on participant networks."
            //
            // A default is not a boundary. `same-account` is not
            // authentication at all (W137: a same-account process opens this
            // one with PROCESS_ALL_ACCESS), so the setting did not offer a
            // participant a weaker authentication to accept -- it offered
            // them none, on the network that holds value.
            cfg.wallet = Some(WalletSettings {
                encryption: WalletEncryption::None,
                signing: Some(SigningTrust::SameAccount),
                boundary: None,
            });
            assert!(
                !SigningTrust::SameAccount.permitted_on(network),
                "`same-account` must not be permitted on `{network}`"
            );
            assert_eq!(
                cfg.signing_trust(),
                SigningTrust::Disabled,
                "an explicit `same-account` on `{network}` must still sign nothing"
            );
            // AND IT IS REFUSED, NOT QUIETLY REINTERPRETED. A configuration
            // that is silently downgraded is one an operator still believes
            // is in force.
            //
            // WHICH REFUSAL COMES FIRST DEPENDS ON THE NETWORK, and this test
            // asserts the exact one rather than "some error", because
            // "validate() returned Err" would also pass if validate() refused
            // everything. Writing this loop is what established the ordering:
            //
            //   * the PUBLIC TESTNET has a runnable profile, so validation
            //     reaches the signing key and refuses it by name;
            //   * MAINNET is refused by `self.profile()?` first -- its
            //     genesis has not been published, so this build cannot run it
            //     at all, and the signing refusal is unreachable there;
            //   * an UNKNOWN network is refused as unknown, for the same
            //     reason: there is no profile to validate against.
            //
            // The guarantee for the two that never reach the signing check is
            // the assertion above this one: `signing_trust()` is `Disabled`
            // regardless, which is the layer that does not depend on anybody
            // having called `validate`.
            let refusal = cfg.validate();
            if network == PUBLIC {
                match refusal {
                    Err(ConfigError::BadValue {
                        field,
                        got,
                        expected,
                    }) => {
                        assert_eq!(field, "wallet.signing");
                        assert_eq!(got, "same-account");
                        assert!(
                            expected.contains("disabled"),
                            "the refusal must say what is accepted: {expected}"
                        );
                    }
                    other => panic!(
                        "`same-account` on the participant network must be refused by \
                         validate() and named: {other:?}"
                    ),
                }
            } else if network == MAINNET {
                assert!(
                    matches!(refusal, Err(ConfigError::NetworkUnavailable { .. })),
                    "mainnet is refused before the signing key is looked at: {refusal:?}"
                );
            } else {
                assert!(
                    matches!(refusal, Err(ConfigError::UnknownNetwork(_))),
                    "an unknown network is refused as unknown: {refusal:?}"
                );
            }
        }

        // THE CONTROL: the development network is not disabled, so the loop
        // above measures the network rather than an unset key everywhere.
        assert_eq!(
            with_signing(None).signing_trust(),
            SigningTrust::SameAccount,
            "CONTROL: the private testnet must be unchanged by all of this"
        );
        assert_eq!(
            SigningTrust::default_when_unset(PRIVATE),
            SigningTrust::SameAccount
        );
        // THE CONTROL FOR THE REFUSAL, CYCLE 19. Without this the four
        // `validate()` refusals above would pass just as well if `validate()`
        // refused `same-account` everywhere, or refused every configuration
        // it was given -- and either would be a different defect wearing this
        // test's result.
        let mut dev = with_signing(Some(SigningTrust::SameAccount));
        assert_eq!(
            dev.network, PRIVATE,
            "the control must be the development network"
        );
        assert!(SigningTrust::SameAccount.permitted_on(PRIVATE));
        assert_eq!(dev.signing_trust(), SigningTrust::SameAccount);
        assert!(
            !matches!(
                dev.validate(),
                Err(ConfigError::BadValue {
                    field: "wallet.signing",
                    ..
                })
            ),
            "CONTROL: an explicit `same-account` on the development network must NOT be \
             refused for that reason"
        );
        // And `disabled` is accepted on every network, including this one.
        dev.wallet = Some(WalletSettings {
            encryption: WalletEncryption::None,
            signing: Some(SigningTrust::Disabled),
            boundary: None,
        });
        assert!(SigningTrust::Disabled.permitted_on(PRIVATE));
        assert!(
            !matches!(
                dev.validate(),
                Err(ConfigError::BadValue {
                    field: "wallet.signing",
                    ..
                })
            ),
            "CONTROL: `disabled` is permitted everywhere"
        );
    }

    use super::SendBoundarySettings;
    use std::path::PathBuf;

    /// A well-formed boundary table, for the tests that are about something
    /// else.
    fn good_boundary() -> SendBoundarySettings {
        SendBoundarySettings {
            socket: PathBuf::from("/run/veltris/send.sock"),
            authorized_accounts: vec!["1001".to_string()],
        }
    }

    /// A public-testnet config with `signing` and `boundary` as given.
    fn participant_with(
        signing: Option<SigningTrust>,
        boundary: Option<SendBoundarySettings>,
    ) -> NodeConfig {
        let mut cfg =
            NodeConfig::for_network(&crate::econ_node::public_testnet::profile(), "d").unwrap();
        assert_eq!(
            cfg.network, PUBLIC,
            "the fixture must be a participant network"
        );
        cfg.wallet = Some(WalletSettings {
            encryption: WalletEncryption::None,
            signing,
            boundary,
        });
        cfg
    }

    /// ST806: `authenticated-boundary` IS A VALUE, AND IT IS STILL REFUSED.
    ///
    /// The difference from `trusted-account` (ST803) is the whole point: that
    /// one is not a value at all, because naming a model without enforcing it
    /// misleads. This one parses, round-trips and has enforcement behind it --
    /// and is refused anyway, because the enforcement has not been ACCEPTED.
    /// Those are different sentences and an operator is told which one applies.
    #[test]
    fn st806_the_boundary_value_parses_and_is_refused_until_the_build_accepts_it() {
        assert_eq!(
            SigningTrust::parse("authenticated-boundary"),
            Some(SigningTrust::AuthenticatedBoundary),
            "it is a value this build parses -- unlike `trusted-account`, which \
             ST803 holds is not"
        );
        assert_eq!(
            SigningTrust::AuthenticatedBoundary.as_str(),
            "authenticated-boundary"
        );

        let cfg = participant_with(
            Some(SigningTrust::AuthenticatedBoundary),
            Some(good_boundary()),
        );

        // IT LOADS FROM A FILE. Note what this does NOT do: round-trip through
        // `to_toml`. `to_toml` validates, and a shipping build refuses this
        // configuration, so asking it to serialize one would be asking it to
        // produce a file it would then refuse to read back -- the test would be
        // measuring the refusal twice and the file format not at all.
        //
        // So the text is built the way an operator builds it: a working
        // configuration, with the switch changed and the table added.
        let base = participant_with(Some(SigningTrust::Disabled), None)
            .to_toml()
            .expect("CONTROL: the same fixture with `disabled` serializes");
        let text = base.replace(
            "signing = \"disabled\"",
            "signing = \"authenticated-boundary\"",
        ) + "\n[wallet.boundary]\nsocket = \"/run/veltris/send.sock\"\n\
             authorized_accounts = [\"1001\"]\n";
        assert!(
            text.contains("signing = \"authenticated-boundary\""),
            "the fixture must carry the setting an operator would write. Got:\n{text}"
        );

        // AND LOADING IT IS REFUSED. `from_toml` validates, so this is what the
        // operator actually experiences: not a node that starts and signs
        // nothing, but a node that will not start and says why.
        match NodeConfig::from_toml(&text) {
            Err(ConfigError::BadValue { field, .. }) => assert_eq!(
                field, "wallet.signing",
                "loading the file must be refused at the signing field"
            ),
            other => panic!("loading an enabling configuration must be refused, got {other:?}"),
        }

        // THE FILE FORMAT ITSELF CARRIES BOTH HALVES, checked at the serde layer
        // where no validation runs. Without this, the refusal above would also
        // be what you would see if the keys simply did not serialize.
        let ws = WalletSettings {
            encryption: WalletEncryption::None,
            signing: Some(SigningTrust::AuthenticatedBoundary),
            boundary: Some(good_boundary()),
        };
        let ws_text = toml::to_string(&ws).expect("the wallet table serializes");
        assert!(
            ws_text.contains("signing = \"authenticated-boundary\"")
                && ws_text.contains("authorized_accounts"),
            "the operator must be able to SEE both halves in the file they edit. \
             Got:\n{ws_text}"
        );
        let ws_back: WalletSettings =
            toml::from_str(&ws_text).expect("and it reads back as what was written");
        assert_eq!(ws_back, ws, "unchanged by a write and a read");

        // AND IT IS REFUSED, naming the build constant rather than a value they
        // could change.
        match cfg.validate() {
            Err(ConfigError::BadValue {
                field, expected, ..
            }) => {
                assert_eq!(field, "wallet.signing");
                assert!(
                    expected.contains("PARTICIPANT_SIGNING_ACCEPTED")
                        || expected.contains("no send-boundary listener"),
                    "the refusal must name why this BUILD will not honour it, not \
                     suggest a setting that would. Got {expected:?}"
                );
            }
            other => panic!("a coherent enabling configuration must be refused, got {other:?}"),
        }

        // LAYER 2: and a config built in code, which never passed `validate`,
        // still cannot reach the key. CYCLE 19's rule, applied to M-14's value.
        assert_eq!(
            cfg.signing_trust(),
            SigningTrust::Disabled,
            "a directly constructed config must not be able to enable signing by \
             skipping validation"
        );
        assert!(
            !NodeConfig::boundary_signing_available(),
            "and the reason is the build constant, which is false in every \
             shipping build"
        );
    }

    /// ST807: HALF A POLICY IS REFUSED FOR BEING HALF A POLICY.
    ///
    /// Both directions, because either alone would let the two keys drift: a
    /// switch naming an endpoint that does not exist, or parameters for a
    /// boundary nobody turned on. Both read, to an operator, as though
    /// something were in force.
    #[test]
    fn st807_the_switch_and_its_table_must_travel_together() {
        // The switch with no table.
        match participant_with(Some(SigningTrust::AuthenticatedBoundary), None).validate() {
            Err(ConfigError::BadValue {
                field, expected, ..
            }) => {
                assert_eq!(field, "wallet.signing");
                assert!(
                    expected.contains("[wallet.boundary]"),
                    "it must say what is missing. Got {expected:?}"
                );
            }
            other => panic!("the switch alone must be refused, got {other:?}"),
        }

        // The table with no switch -- and NOT with `disabled` quietly winning.
        for signing in [None, Some(SigningTrust::Disabled)] {
            match participant_with(signing, Some(good_boundary())).validate() {
                Err(ConfigError::BadValue { field, .. }) => assert_eq!(
                    field, "wallet.boundary",
                    "refused for the TABLE being there, which is the operator's \
                     actual mistake"
                ),
                other => panic!(
                    "a boundary table without the switch must be refused \
                     (signing = {signing:?}), got {other:?}"
                ),
            }
        }

        // CONTROL: neither half, on the same fixture, validates. So the two
        // refusals above are about the halves and not about this network.
        participant_with(Some(SigningTrust::Disabled), None)
            .validate()
            .expect("CONTROL: `disabled` with no table is an ordinary configuration");
    }

    /// ST808: THE ALLOW-LIST AND THE ENDPOINT ARE CHECKED, EACH WITH ITS OWN
    /// REFUSAL.
    ///
    /// An empty list must not read as "no restriction" -- the same rule `SA004`
    /// holds one layer down, asserted here at the layer an operator edits.
    #[test]
    fn st808_an_unusable_boundary_table_is_refused_field_by_field() {
        let cases: [(SendBoundarySettings, &str); 4] = [
            (
                SendBoundarySettings {
                    socket: PathBuf::from("/run/veltris/send.sock"),
                    authorized_accounts: vec![],
                },
                "wallet.boundary.authorized_accounts",
            ),
            (
                SendBoundarySettings {
                    socket: PathBuf::from("/run/veltris/send.sock"),
                    authorized_accounts: vec!["veltris-user".to_string()],
                },
                "wallet.boundary.authorized_accounts",
            ),
            (
                SendBoundarySettings {
                    socket: PathBuf::from("/run/veltris/send.sock"),
                    authorized_accounts: vec!["1001".to_string(), "  ".to_string()],
                },
                "wallet.boundary.authorized_accounts",
            ),
            (
                SendBoundarySettings {
                    socket: PathBuf::from("relative/send.sock"),
                    authorized_accounts: vec!["1001".to_string()],
                },
                "wallet.boundary.socket",
            ),
        ];
        for (b, want_field) in cases {
            let got = participant_with(Some(SigningTrust::AuthenticatedBoundary), Some(b.clone()))
                .validate();
            match got {
                Err(ConfigError::BadValue { field, .. }) => assert_eq!(
                    field, want_field,
                    "the refusal must point at the field that is wrong, for \
                     {b:?}"
                ),
                other => panic!("{b:?} must be refused, got {other:?}"),
            }
        }

        // CONTROL: a WELL-FORMED table gets past every check above and is
        // refused by the acceptance gate instead -- which is how we know the
        // four refusals were about those fields and not about the value.
        match participant_with(
            Some(SigningTrust::AuthenticatedBoundary),
            Some(good_boundary()),
        )
        .validate()
        {
            Err(ConfigError::BadValue {
                field, expected, ..
            }) => {
                assert_eq!(field, "wallet.signing");
                assert!(
                    expected.contains("PARTICIPANT_SIGNING_ACCEPTED")
                        || expected.contains("no send-boundary listener"),
                    "CONTROL: a well-formed table reaches the acceptance gate. \
                     Got {expected:?}"
                );
            }
            other => panic!("CONTROL failed: {other:?}"),
        }
    }

    /// ST809: AN ACCOUNT LIST IS READ BY SHAPE, AND AN UNREADABLE ENTRY IS
    /// NAMED.
    ///
    /// One key, two shapes. The alternative -- a uid list and a SID list -- is
    /// two ways to say one thing and a third state where they disagree.
    #[test]
    fn st809_accounts_are_classified_by_shape_or_refused_by_name() {
        use crate::econ_node::send_attribution::Principal;
        let b = SendBoundarySettings {
            socket: PathBuf::from("/run/veltris/send.sock"),
            authorized_accounts: vec![
                "1001".to_string(),
                "S-1-5-21-1-2-3-1001".to_string(),
                " 0 ".to_string(),
            ],
        };
        assert_eq!(
            b.principals().unwrap(),
            vec![
                Principal::Uid(1001),
                Principal::Sid("S-1-5-21-1-2-3-1001".to_string()),
                Principal::Uid(0),
            ],
            "digits are a uid, `S-1-...` is a SID, and surrounding space is \
             trimmed rather than making an entry unreadable"
        );

        for bad in ["veltris", "uid:1001", "4294967296", "s-1-5-21-1-2-3-1", ""] {
            let b = SendBoundarySettings {
                socket: PathBuf::from("/run/veltris/send.sock"),
                authorized_accounts: vec![bad.to_string()],
            };
            let why = b
                .principals()
                .expect_err("an entry nobody can classify is refused");
            assert!(
                why.contains(bad.trim()) || bad.trim().is_empty(),
                "the refusal must name the entry, so an operator can find it in \
                 their own file. Entry {bad:?} gave {why:?}"
            );
        }
    }
}
