//! The public testnet profile: the network for the public CPU-mining release.
//! **Not runnable yet, by design.**
//!
//! A dedicated network, separate from [`super::testnet`] (the private testnet)
//! and from [`super::mainnet`]: its own identifier, magic, sighash chain id,
//! ports and genesis. The magic is mixed into every proof-of-work digest and
//! the peer handshake compares magic and genesis, so a private-testnet block,
//! peer or signature is refused here at the first check, and the other way
//! round. It is not mainnet, and it does not make any mainnet criterion met.
//!
//! # A fair launch
//!
//! The genesis UTXO set is **empty**: no premine, no faucet allocation, no
//! creator allocation, no privileged key. The private testnet's published
//! faucet key is exactly what this profile must not inherit
//! ([Network-Identity.md](../../docs/release/Network-Identity.md) §3.1). Every
//! coin enters through mining, under the same rules for everyone
//! ([Fair-Launch-Policy.md](../../docs/Fair-Launch-Policy.md)).
//!
//! # Difficulty
//!
//! | choice | value | why |
//! |--------|-------|-----|
//! | VeltrisHash | 16 MiB / 524,288 iterations | mainnet's parameters (`genesis::mainnet_pow_params`), so the public testnet runs the algorithm mainnet will run. Owner decision 2026-10-14 |
//! | genesis target | `2^248` | about 256 hashes a block. Owner decision 2026-10-14 |
//! | proof-of-work limit | `2^250` | the easiest target ASERT may ever set: 4 times the genesis target. Owner decision 2026-10-14 |
//!
//! A 16 MiB hash costs about 8,000 times a 256 KiB / 4096 one, so a node
//! hashes at a few per second per core rather than thousands. The earlier
//! draft's `2^236` genesis target (about a million hashes) would then take
//! about a day for the first block on one core. `2^248` was chosen instead,
//! with this trade-off accepted: a target that easy lets whoever starts first
//! find the first blocks quickly, until ASERT (which tightens by a factor of
//! two per hour ahead of schedule) catches up. The genesis timestamp is
//! therefore the announced start of mining, so nobody is ahead of schedule
//! at the start, and ASERT computes each target from the parent's time.
//!
//! # What is not here yet
//!
//! - The genesis timestamp, nonce and hash: fixed by the public genesis
//!   ceremony and recorded in this file afterwards. The timestamp must be the
//!   announced start of mining: ASERT measures the schedule from it, so a
//!   genesis minted hours before the start makes the first blocks easier.
//! - The seed nodes: independent operators' addresses, decided with them.
//!
//! Until both exist the profile is unavailable, and a node refuses to
//! initialize or open it before touching a data directory.

use crate::block_validation::header_pow_hash;
use crate::compact_target::{decode_compact_target, encode_compact_target};
use crate::econ_address::AddressNetwork;
use crate::genesis::Placeholder;
use crate::header::CanonicalHeader;
use crate::pow_compare::hash_meets_target;
use crate::u256::U256;
use crate::utxo::UtxoSet;
use crate::veltrishash::VeltrisHashParams;

use super::profile::{DefaultPorts, GenesisSource, NetworkProfile};

/// The network identifier, as an operator writes it in a configuration file.
pub const NETWORK_ID: &str = "veltris-public-testnet-1";

/// The network magic (`VLTC`), distinct from devnet `VLTD`, beta `VLTB`,
/// legacy testnet `VLTT`, mainnet `VLTM` and the private testnet `VLTP`.
pub const NETWORK_MAGIC: u32 = 0x564C_5443;

/// The sighash chain id. Equal to the magic, so a signature made for this
/// network verifies on no other.
pub const CHAIN_ID: u32 = NETWORK_MAGIC;

/// Addresses use their own human-readable prefix (`pvltr`), so a public-testnet
/// address can never be mistaken for, or decoded as, a private-testnet
/// (`tvltr`) or mainnet one. The magic and the chain id separate the networks
/// as well.
pub const ADDRESS_NETWORK: AddressNetwork = AddressNetwork::PublicTestnet;

/// The proof-of-work limit: the easiest target ASERT may ever set.
pub const POW_LIMIT: U256 = U256::pow2(250);

/// The genesis target: about one hash in 256.
pub const GENESIS_TARGET: U256 = U256::pow2(248);

/// VeltrisHash scratchpad size: mainnet's (16 MiB).
pub const SCRATCHPAD_BYTES: usize = crate::veltrishash::DEFAULT_SCRATCHPAD_BYTES;

/// VeltrisHash iteration count: mainnet's (2^19).
pub const ITERATIONS: u32 = crate::veltrishash::DEFAULT_ITERATIONS;

/// The unconditional launch lock. While `true`, a node refuses this network
/// whatever launch values the build carries
/// ([`NetworkProfile::unavailable_reason`](super::profile::NetworkProfile::unavailable_reason)).
/// It is set to `false` only in the reviewed launch commit.
pub const LAUNCH_LOCKED: bool = false;

/// The VeltrisHash parameters this network mines with.
pub const fn pow_params() -> VeltrisHashParams {
    VeltrisHashParams::new(SCRATCHPAD_BYTES, ITERATIONS)
}

/// Genesis timestamp. **Unset until the public genesis ceremony.**
pub const GENESIS_TIMESTAMP: Placeholder<u64> = Placeholder::Set(1793808250);

/// Genesis nonce. **Unset until the public genesis ceremony.**
pub const GENESIS_NONCE: Placeholder<u64> = Placeholder::Set(28);

/// Genesis identity, lowercase hex. **Unset until the public genesis ceremony.**
pub const GENESIS_HASH_HEX: Option<&str> =
    Some("005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab");

/// Default port for the combined header + block-body protocol.
pub const DEFAULT_P2P_PORT: u16 = 29444;
/// Default port for transaction relay.
pub const DEFAULT_RELAY_PORT: u16 = 29445;
/// Default port for the read-only operator surface. **Bind to loopback**: there
/// is no authentication.
pub const DEFAULT_RPC_PORT: u16 = 29446;
/// Reserved for a future mining-pool service. Not part of [`DefaultPorts`].
pub const DEFAULT_POOL_PORT: u16 = 29447;

/// Seed nodes. **Not decided**: they are independent operators' addresses,
/// added when those operators exist. `None` keeps the network unavailable;
/// an empty list would ship a public network that points at nobody.
pub const DEFAULT_SEEDS: Option<&[&str]> = Some(&[]);

/// The genesis compact target.
pub fn genesis_nbits() -> u32 {
    encode_compact_target(GENESIS_TARGET).expect("the genesis target is encodable")
}

/// The genesis header for a launch `timestamp` and `nonce`.
pub fn genesis_header_at(timestamp: u64, nonce: u64) -> CanonicalHeader {
    CanonicalHeader {
        height: 0,
        prev_hash: [0u8; 32],
        merkle_root: [0u8; 32],
        timestamp,
        nbits: genesis_nbits(),
        nonce,
    }
}

/// Find the genesis nonce for a launch `timestamp` by grinding from zero: the
/// first nonce whose digest meets [`GENESIS_TARGET`], and that digest, which is
/// the genesis hash. For the ceremony; the profile only ever checks the result.
pub fn grind_genesis(timestamp: u64) -> (u64, [u8; 32]) {
    let target = decode_compact_target(genesis_nbits(), POW_LIMIT).expect("decodable");
    let params = pow_params();
    let mut nonce = 0u64;
    loop {
        let header = genesis_header_at(timestamp, nonce);
        let digest = header_pow_hash(NETWORK_MAGIC, &header.serialize(), &params);
        if hash_meets_target(&digest, target) {
            return (nonce, digest);
        }
        nonce += 1;
    }
}

/// The genesis UTXO set: empty. No premine, no faucet, no allocation.
pub fn allocations() -> UtxoSet {
    UtxoSet::new()
}

/// The public testnet profile.
pub fn profile() -> NetworkProfile {
    NetworkProfile {
        id: NETWORK_ID,
        magic: NETWORK_MAGIC,
        chain_id: CHAIN_ID,
        address_network: ADDRESS_NETWORK,
        pow_limit: POW_LIMIT,
        genesis_nbits: genesis_nbits(),
        pow_params: pow_params(),
        genesis: GenesisSource::Ceremony {
            timestamp: GENESIS_TIMESTAMP,
            nonce: GENESIS_NONCE,
            hash_hex: GENESIS_HASH_HEX,
        },
        allocations,
        ports: Some(DefaultPorts {
            p2p: DEFAULT_P2P_PORT,
            relay: DEFAULT_RELAY_PORT,
            rpc: DEFAULT_RPC_PORT,
        }),
        seeds: DEFAULT_SEEDS,
        // A new network: no directory of it predates the wallet policy.
        legacy_plaintext_wallet: false,
        plaintext_wallet_init: true,
    }
}
