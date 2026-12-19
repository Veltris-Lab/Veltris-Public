//! Network identity: keeps devnet, testnet, and mainnet apart so nodes on
//! different Veltris networks can never accidentally sync or relay to each
//! other.
//!
//! Each [`Network`] has a distinct `chain_id` and `network_magic`. Devnet,
//! beta, and testnet also have a distinct genesis timestamp (hence a distinct
//! genesis hash) and default ports. Legacy [`Network::Mainnet`] keeps only its
//! canonical identity here — name, chain id, and magic; its launch and
//! consensus values are retired, and mainnet uses the frozen economic consensus
//! path. The [`NetworkIdentity`] handshake exchanged over P2P bundles the
//! identity that two peers must agree on before syncing, and the range of
//! protocol versions each can speak.

use serde::{Deserialize, Serialize};

/// Preferred P2P protocol version: the one this build speaks when a peer
/// supports it. Bumped when the wire format changes.
///
/// Version 2 is the first whose handshake identity carries a supported protocol
/// range. It deliberately creates the one synchronized upgrade boundary that
/// D-16 requires to introduce negotiation: version 1 nodes are not supported.
/// Later versions widen [`MIN_SUPPORTED_PROTOCOL`]..=[`MAX_SUPPORTED_PROTOCOL`]
/// instead, so they upgrade without another flag day.
pub const PROTOCOL_VERSION: u32 = 2;

/// Oldest P2P protocol version this build can speak. Peers on the same network
/// sync when their supported ranges overlap, using the highest version both
/// support. Equal to [`PROTOCOL_VERSION`] until a later build widens the range.
pub const MIN_SUPPORTED_PROTOCOL: u32 = PROTOCOL_VERSION;

/// Newest P2P protocol version this build can speak. Equal to
/// [`PROTOCOL_VERSION`] until a later build widens the range.
pub const MAX_SUPPORTED_PROTOCOL: u32 = PROTOCOL_VERSION;

// ---- Devnet consensus parameters (all tunable in one place) ----
//
// Devnet runs the real VeltrisHash algorithm but with reduced parameters so
// blocks are cheap to grind and mine locally. Testnet keeps the legacy SHA-256
// hash and the standard difficulty schedule (see the `crate::types`
// constants). Legacy mainnet has no launch or consensus values here.
// Change any value here to retune devnet; every component (node, miner, pool,
// devnet launcher, RPC, explorer) reads from these accessors, so they stay in
// lock-step automatically.

/// Devnet VeltrisHash scratchpad size in bytes (reduced from the mainnet
/// memory-hard sizes to keep local hashing fast).
pub const DEVNET_VELTRISHASH_SCRATCHPAD_BYTES: usize = 8 * 1024;

/// Devnet VeltrisHash dependency-chain iteration count (reduced).
pub const DEVNET_VELTRISHASH_ITERATIONS: u32 = 16;

/// Devnet starting (genesis) difficulty, in leading zero hex digits. Kept low
/// so a VeltrisHash block needs only a couple hundred hashes to grind, while
/// still leaving room below it for a mining pool's easier share target.
pub const DEVNET_GENESIS_DIFFICULTY: u32 = 2;

/// Devnet target block time in seconds. Short, for fast local iteration.
pub const DEVNET_TARGET_BLOCK_TIME_SECS: u64 = 15;

/// Devnet difficulty-retarget window in blocks. Short, so difficulty reacts
/// quickly on a local network.
pub const DEVNET_DIFFICULTY_WINDOW: u64 = 20;

// ---- Beta (invitation-only) consensus parameters ----
//
// The `beta` network is a private, invitation-only mining rehearsal for
// trusted external testers (Phase 62). It is fully isolated from devnet,
// public testnet, and mainnet (distinct magic, chain id, genesis, ports, and
// data directories), so beta blocks and balances can never be loaded as any
// public network's data. Beta runs the real memory-hard VeltrisHash so testers
// exercise genuine CPU and GPU mining, but with parameters heavier than
// devnet's yet light enough to keep a small tester fleet productive. Beta
// coins are test-only and are never carried into the eventual public mainnet
// (see docs/Fair-Launch-Policy.md).

/// Beta VeltrisHash scratchpad size in bytes. Heavier than devnet (more
/// realistic memory pressure for GPU testers) but far below the full mainnet
/// memory-hard size, keeping local grinding cheap.
pub const BETA_VELTRISHASH_SCRATCHPAD_BYTES: usize = 64 * 1024;

/// Beta VeltrisHash dependency-chain iteration count.
pub const BETA_VELTRISHASH_ITERATIONS: u32 = 32;

/// Beta starting (genesis) difficulty, in leading zero hex digits. Kept low so
/// the deterministic genesis block grinds quickly at startup, with room below
/// it for a mining pool's easier share target.
pub const BETA_GENESIS_DIFFICULTY: u32 = 2;

/// Beta target block time in seconds. Between devnet and testnet: frequent
/// enough that a handful of testers see regular blocks.
pub const BETA_TARGET_BLOCK_TIME_SECS: u64 = 30;

/// Beta difficulty-retarget window in blocks.
pub const BETA_DIFFICULTY_WINDOW: u64 = 20;

/// The proof-of-work hash a network uses. `Veltrishash` carries the exact
/// parameters a miner needs to reproduce the hash (so a mining template can
/// convey them), while `Sha256` is the original leading-zero-hex-digit hash.
/// Both are checked against the same difficulty (leading zero hex digits).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "lowercase")]
pub enum PowAlgorithm {
    /// The legacy SHA-256 block hash.
    Sha256,
    /// The memory-hard VeltrisHash, with its consensus parameters.
    Veltrishash {
        /// Per-network magic mixed into the hash (domain separation).
        network_magic: u32,
        /// Scratchpad size in bytes.
        scratchpad_bytes: usize,
        /// Dependency-chain iteration count.
        iterations: u32,
    },
}

impl Default for PowAlgorithm {
    fn default() -> Self {
        PowAlgorithm::Sha256
    }
}

impl PowAlgorithm {
    /// Short lowercase name for display and JSON (`"sha256"`/`"veltrishash"`).
    pub const fn name(self) -> &'static str {
        match self {
            PowAlgorithm::Sha256 => "sha256",
            PowAlgorithm::Veltrishash { .. } => "veltrishash",
        }
    }
}

/// The Veltris network a node participates in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    /// Local development network (the default).
    Devnet,
    /// Private, invitation-only mining beta for trusted external testers.
    /// Fully isolated from every other network; its coins are test-only.
    Beta,
    /// Public test network.
    Testnet,
    /// Production network. Only its canonical identity (name, chain id, and
    /// magic) is defined here; its legacy launch and consensus accessors fail
    /// closed, because mainnet uses the frozen economic consensus path.
    Mainnet,
}

impl Network {
    /// Parse a network name (case-insensitive).
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "devnet" => Ok(Network::Devnet),
            "beta" => Ok(Network::Beta),
            "testnet" => Ok(Network::Testnet),
            "mainnet" => Ok(Network::Mainnet),
            other => Err(format!(
                "unknown network: {other} (expected devnet, beta, testnet, or mainnet)"
            )),
        }
    }

    /// Short lowercase name.
    pub const fn name(self) -> &'static str {
        match self {
            Network::Devnet => "devnet",
            Network::Beta => "beta",
            Network::Testnet => "testnet",
            Network::Mainnet => "mainnet",
        }
    }

    /// Human-facing chain identifier.
    pub const fn chain_id(self) -> &'static str {
        match self {
            Network::Devnet => "veltris-devnet",
            Network::Beta => "veltris-beta",
            Network::Testnet => "veltris-testnet",
            Network::Mainnet => "veltris-mainnet",
        }
    }

    /// Magic bytes distinguishing this network on the wire.
    pub const fn network_magic(self) -> u32 {
        match self {
            Network::Devnet => 0x564C_5444,  // "VLTD"
            Network::Beta => 0x564C_5442,    // "VLTB"
            Network::Testnet => 0x564C_5454, // "VLTT"
            Network::Mainnet => 0x564C_544D, // "VLTM"
        }
    }

    /// Legacy genesis block timestamp. Distinct per network, so each network's
    /// deterministic legacy genesis block hashes differently.
    ///
    /// # Panics
    ///
    /// For legacy [`Network::Mainnet`], whose launch values are retired.
    pub const fn genesis_timestamp(self) -> u64 {
        match self {
            Network::Devnet => 1_735_689_600,  // 2025-01-01 00:00:00 UTC
            Network::Beta => 1_760_000_000,    // 2025-10-09 07:33:20 UTC
            Network::Testnet => 1_740_000_000, // 2025-02-19 17:20:00 UTC
            Network::Mainnet => legacy_mainnet_retired(),
        }
    }

    /// Default P2P listener port.
    ///
    /// # Panics
    ///
    /// For legacy [`Network::Mainnet`], whose launch values are retired.
    pub const fn default_p2p_port(self) -> u16 {
        match self {
            Network::Devnet => 9333,
            Network::Beta => 9633,
            Network::Testnet => 9433,
            Network::Mainnet => legacy_mainnet_retired(),
        }
    }

    /// Default RPC port.
    ///
    /// # Panics
    ///
    /// For legacy [`Network::Mainnet`], whose launch values are retired.
    pub const fn default_rpc_port(self) -> u16 {
        match self {
            Network::Devnet => 8645,
            Network::Beta => 8945,
            Network::Testnet => 8745,
            Network::Mainnet => legacy_mainnet_retired(),
        }
    }

    /// Default explorer port.
    ///
    /// # Panics
    ///
    /// For legacy [`Network::Mainnet`], whose launch values are retired.
    pub const fn default_explorer_port(self) -> u16 {
        match self {
            Network::Devnet => 8650,
            Network::Beta => 8950,
            Network::Testnet => 8750,
            Network::Mainnet => legacy_mainnet_retired(),
        }
    }

    /// The proof-of-work algorithm this network mines and validates with.
    /// Devnet uses VeltrisHash (with reduced parameters for fast local
    /// iteration); testnet stays on the legacy SHA-256 hash. Switching devnet
    /// is a consensus break: old SHA-256 devnet blocks and data directories
    /// are incompatible and must be wiped.
    ///
    /// # Panics
    ///
    /// For legacy [`Network::Mainnet`], whose consensus values are retired.
    pub const fn pow_algorithm(self) -> PowAlgorithm {
        match self {
            Network::Devnet => PowAlgorithm::Veltrishash {
                network_magic: self.network_magic(),
                scratchpad_bytes: DEVNET_VELTRISHASH_SCRATCHPAD_BYTES,
                iterations: DEVNET_VELTRISHASH_ITERATIONS,
            },
            // Beta is a private VeltrisHash mining rehearsal: real memory-hard
            // hashing (so CPU/GPU mining is genuinely exercised) with its own
            // magic-domain separation and heavier-than-devnet parameters.
            Network::Beta => PowAlgorithm::Veltrishash {
                network_magic: self.network_magic(),
                scratchpad_bytes: BETA_VELTRISHASH_SCRATCHPAD_BYTES,
                iterations: BETA_VELTRISHASH_ITERATIONS,
            },
            Network::Testnet => PowAlgorithm::Sha256,
            Network::Mainnet => legacy_mainnet_retired(),
        }
    }

    /// The genesis (starting) proof-of-work difficulty for this network, in
    /// leading zero hex digits. Devnet is lower for fast local mining.
    ///
    /// # Panics
    ///
    /// For legacy [`Network::Mainnet`], whose consensus values are retired.
    pub const fn genesis_difficulty(self) -> u32 {
        match self {
            Network::Devnet => DEVNET_GENESIS_DIFFICULTY,
            Network::Beta => BETA_GENESIS_DIFFICULTY,
            Network::Testnet => crate::types::GENESIS_DIFFICULTY,
            Network::Mainnet => legacy_mainnet_retired(),
        }
    }

    /// Target average time between blocks, in seconds. Devnet is short for
    /// fast local iteration.
    ///
    /// # Panics
    ///
    /// For legacy [`Network::Mainnet`], whose consensus values are retired.
    pub const fn target_block_time_secs(self) -> u64 {
        match self {
            Network::Devnet => DEVNET_TARGET_BLOCK_TIME_SECS,
            Network::Beta => BETA_TARGET_BLOCK_TIME_SECS,
            Network::Testnet => crate::types::TARGET_BLOCK_TIME_SECS,
            Network::Mainnet => legacy_mainnet_retired(),
        }
    }

    /// Number of blocks between difficulty retargets. Devnet is short so
    /// difficulty reacts quickly on a local network.
    ///
    /// # Panics
    ///
    /// For legacy [`Network::Mainnet`], whose consensus values are retired.
    pub const fn difficulty_window(self) -> u64 {
        match self {
            Network::Devnet => DEVNET_DIFFICULTY_WINDOW,
            Network::Beta => BETA_DIFFICULTY_WINDOW,
            Network::Testnet => crate::types::DIFFICULTY_WINDOW,
            Network::Mainnet => legacy_mainnet_retired(),
        }
    }
}

/// The single refusal every retired legacy-mainnet accessor makes.
///
/// Legacy [`Network::Mainnet`] keeps only its canonical identity — name, chain
/// id, and magic. Its old SHA-256 launch and consensus values were never the
/// mainnet consensus; mainnet uses the frozen economic consensus path. A
/// `const fn`, so the accessors stay `const`.
const fn legacy_mainnet_retired() -> ! {
    panic!(
        "legacy Network::Mainnet launch/consensus values are unavailable: mainnet uses \
         the frozen economic consensus path (veltris-node, network `veltris-mainnet`)"
    )
}

/// The identity two peers exchange in the P2P handshake. Peers proceed only
/// when `chain_id`, `network_magic`, and `genesis_hash` match exactly and
/// their supported protocol ranges overlap; they then speak the highest
/// version both support. Anything else means they are on different networks,
/// have divergent genesis, or share no protocol version, and must not exchange
/// blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkIdentity {
    /// Preferred P2P protocol version ([`PROTOCOL_VERSION`]).
    pub protocol_version: u32,
    /// Oldest protocol version this node speaks ([`MIN_SUPPORTED_PROTOCOL`]).
    pub min_supported_protocol: u32,
    /// Newest protocol version this node speaks ([`MAX_SUPPORTED_PROTOCOL`]).
    pub max_supported_protocol: u32,
    /// Network chain id.
    pub chain_id: String,
    /// Network magic bytes.
    pub network_magic: u32,
    /// Hash of this node's genesis block.
    pub genesis_hash: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn networks_parse_case_insensitively() {
        assert_eq!(Network::parse("devnet"), Ok(Network::Devnet));
        assert_eq!(Network::parse(" BETA "), Ok(Network::Beta));
        assert_eq!(Network::parse(" TESTNET "), Ok(Network::Testnet));
        assert_eq!(Network::parse("MainNet"), Ok(Network::Mainnet));
        assert!(Network::parse("fakenet").is_err());
    }

    #[test]
    fn beta_is_isolated_and_uses_memory_hard_pow() {
        use crate::veltrishash::{DEFAULT_ITERATIONS, DEFAULT_SCRATCHPAD_BYTES};

        // Beta runs real VeltrisHash (so GPU/CPU mining is exercised), heavier
        // than devnet but still below the full mainnet memory-hard size.
        match Network::Beta.pow_algorithm() {
            PowAlgorithm::Veltrishash {
                scratchpad_bytes,
                iterations,
                network_magic,
            } => {
                assert_eq!(network_magic, Network::Beta.network_magic());
                assert_eq!(scratchpad_bytes, BETA_VELTRISHASH_SCRATCHPAD_BYTES);
                assert_eq!(iterations, BETA_VELTRISHASH_ITERATIONS);
                assert!(scratchpad_bytes > DEVNET_VELTRISHASH_SCRATCHPAD_BYTES);
                assert!(scratchpad_bytes < DEFAULT_SCRATCHPAD_BYTES);
                assert!(iterations < DEFAULT_ITERATIONS);
            }
            PowAlgorithm::Sha256 => panic!("beta must use VeltrisHash"),
        }

        // Beta's identity is distinct from every public network.
        assert_eq!(Network::Beta.chain_id(), "veltris-beta");
        assert_eq!(Network::Beta.name(), "beta");
        assert_eq!(Network::Beta.network_magic(), 0x564C_5442);
    }

    #[test]
    fn devnet_consensus_parameters_are_reduced() {
        use crate::veltrishash::{DEFAULT_ITERATIONS, DEFAULT_SCRATCHPAD_BYTES};

        // Devnet uses VeltrisHash with reduced parameters.
        let dev = Network::Devnet.pow_algorithm();
        match dev {
            PowAlgorithm::Veltrishash {
                scratchpad_bytes,
                iterations,
                network_magic,
            } => {
                assert!(
                    scratchpad_bytes < DEFAULT_SCRATCHPAD_BYTES,
                    "scratchpad reduced"
                );
                assert!(iterations < DEFAULT_ITERATIONS, "iterations reduced");
                assert_eq!(network_magic, Network::Devnet.network_magic());
                assert_eq!(scratchpad_bytes, DEVNET_VELTRISHASH_SCRATCHPAD_BYTES);
                assert_eq!(iterations, DEVNET_VELTRISHASH_ITERATIONS);
            }
            PowAlgorithm::Sha256 => panic!("devnet must use VeltrisHash"),
        }

        // And its difficulty schedule is easier/faster than testnet's standard one.
        assert!(Network::Devnet.genesis_difficulty() < Network::Testnet.genesis_difficulty());
        assert!(
            Network::Devnet.target_block_time_secs() < Network::Testnet.target_block_time_secs()
        );
        assert!(Network::Devnet.difficulty_window() < Network::Testnet.difficulty_window());
    }

    #[test]
    fn testnet_consensus_parameters_unchanged() {
        let net = Network::Testnet;
        assert_eq!(net.pow_algorithm(), PowAlgorithm::Sha256);
        assert_eq!(net.genesis_difficulty(), crate::types::GENESIS_DIFFICULTY);
        assert_eq!(
            net.target_block_time_secs(),
            crate::types::TARGET_BLOCK_TIME_SECS
        );
        assert_eq!(net.difficulty_window(), crate::types::DIFFICULTY_WINDOW);
        // The standard schedule values, spelled out.
        assert_eq!(net.genesis_difficulty(), 3);
        assert_eq!(net.target_block_time_secs(), 150);
        assert_eq!(net.difficulty_window(), 100);
    }

    #[test]
    fn legacy_mainnet_keeps_its_canonical_identity() {
        assert_eq!(Network::parse("mainnet"), Ok(Network::Mainnet));
        assert_eq!(Network::Mainnet.name(), "mainnet");
        assert_eq!(Network::Mainnet.chain_id(), "veltris-mainnet");
        assert_eq!(Network::Mainnet.network_magic(), 0x564C_544D);
    }

    #[test]
    fn networks_have_distinct_identity_fields() {
        let all = [
            Network::Devnet,
            Network::Beta,
            Network::Testnet,
            Network::Mainnet,
        ];
        // chain_id and magic are unique across every network, mainnet included.
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a.chain_id(), b.chain_id());
                assert_ne!(a.network_magic(), b.network_magic());
            }
        }
        // Genesis timestamp and every port are unique among the networks that
        // still have them; legacy mainnet's are retired.
        let legacy = [Network::Devnet, Network::Beta, Network::Testnet];
        for (i, a) in legacy.iter().enumerate() {
            for b in &legacy[i + 1..] {
                assert_ne!(a.genesis_timestamp(), b.genesis_timestamp());
                assert_ne!(a.default_p2p_port(), b.default_p2p_port());
                assert_ne!(a.default_rpc_port(), b.default_rpc_port());
                assert_ne!(a.default_explorer_port(), b.default_explorer_port());
            }
        }
    }

    /// One test per retired accessor: each refuses legacy mainnet with the one
    /// shared message instead of returning a stale value.
    macro_rules! retired_for_mainnet {
        ($($test:ident: $accessor:ident),* $(,)?) => {$(
            #[test]
            #[should_panic(
                expected = "legacy Network::Mainnet launch/consensus values are unavailable"
            )]
            fn $test() {
                let _ = Network::Mainnet.$accessor();
            }
        )*};
    }

    retired_for_mainnet! {
        mainnet_genesis_timestamp_fails_closed: genesis_timestamp,
        mainnet_default_p2p_port_fails_closed: default_p2p_port,
        mainnet_default_rpc_port_fails_closed: default_rpc_port,
        mainnet_default_explorer_port_fails_closed: default_explorer_port,
        mainnet_pow_algorithm_fails_closed: pow_algorithm,
        mainnet_genesis_difficulty_fails_closed: genesis_difficulty,
        mainnet_target_block_time_secs_fails_closed: target_block_time_secs,
        mainnet_difficulty_window_fails_closed: difficulty_window,
    }
}
