//! The economic mainnet profile. **Not runnable yet, by design.**
//!
//! Every consensus value here comes from the frozen [`crate::genesis`]
//! constants — magic `VLTM`, `POW_LIMIT = 2^243`, `nBits = 0x1F080000`,
//! VeltrisHash with a 16 MiB scratchpad and `2^19` iterations — and none is
//! typed a second time.
//!
//! What is **not** here yet, deliberately:
//!
//! - the genesis timestamp, nonce, and hash. They are fixed only by the public
//!   genesis ceremony and are recorded in this file when it has happened, after
//!   which this file is frozen;
//! - seed nodes, which have not been decided.
//!
//! Until all of them exist the profile is unavailable, and a node refuses to
//! initialize or open it before touching a data directory. The default ports
//! are decided, and differ from the economic testnet's.
//!
//! Mainnet has **no premine**: no faucet, no allocation, and no genesis
//! transaction or output. Coins only ever enter through mining.

use crate::econ_address::AddressNetwork;
use crate::genesis::{self, Placeholder};
use crate::utxo::UtxoSet;

use super::profile::{DefaultPorts, GenesisSource, NetworkProfile};

/// The network identifier, as an operator writes it in a configuration file.
pub const NETWORK_ID: &str = "veltris-mainnet";

/// The network magic (`VLTM`), from the frozen genesis definition.
pub const NETWORK_MAGIC: u32 = genesis::MAINNET_MAGIC;

/// The sighash chain id. Equal to the magic, as on the economic testnet, so a
/// signature made for this network verifies on no other.
pub const CHAIN_ID: u32 = NETWORK_MAGIC;

/// Addresses use the mainnet human-readable prefix (`vltr`).
pub const ADDRESS_NETWORK: AddressNetwork = AddressNetwork::Mainnet;

/// Genesis timestamp. **Unset until the public genesis ceremony.**
pub const GENESIS_TIMESTAMP: Placeholder<u64> = Placeholder::Unset;

/// Genesis nonce. **Unset until the public genesis ceremony.**
pub const GENESIS_NONCE: Placeholder<u64> = Placeholder::Unset;

/// Genesis identity, lowercase hex. **Unset until the public genesis ceremony.**
pub const GENESIS_HASH_HEX: Option<&str> = None;

/// Default port for the combined header + block-body protocol.
pub const DEFAULT_P2P_PORT: u16 = 30444;
/// Default port for transaction relay.
pub const DEFAULT_RELAY_PORT: u16 = 30445;
/// Default port for the read-only operator surface. **Bind to loopback**: there
/// is no authentication.
pub const DEFAULT_RPC_PORT: u16 = 30446;
/// Reserved for a future mining-pool service. Not part of [`DefaultPorts`].
pub const DEFAULT_POOL_PORT: u16 = 30447;

/// The genesis UTXO set: empty. Mainnet has no premine.
pub fn allocations() -> UtxoSet {
    UtxoSet::new()
}

/// The mainnet profile.
pub fn profile() -> NetworkProfile {
    NetworkProfile {
        id: NETWORK_ID,
        magic: NETWORK_MAGIC,
        chain_id: CHAIN_ID,
        address_network: ADDRESS_NETWORK,
        pow_limit: genesis::POW_LIMIT,
        genesis_nbits: genesis::GENESIS_NBITS,
        pow_params: genesis::mainnet_pow_params(),
        genesis: GenesisSource::FrozenLaunch {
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
        // Not decided. Not borrowed from testnet.
        seeds: None,
        // No mainnet directory can predate the wallet policy: a missing
        // `[wallet]` table is always refused (M-13 OPEN-2).
        legacy_plaintext_wallet: false,
        plaintext_wallet_init: false,
    }
}
