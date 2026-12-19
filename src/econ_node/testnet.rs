//! The private economic testnet profile (Phase 121).
//!
//! **This is a testnet, and every number here says so.** It is a *dedicated*
//! network: its own identifier, its own magic, its own proof-of-work parameters,
//! its own genesis, its own ports. It cannot be confused with mainnet, and it
//! cannot sync with it — the magic is mixed into every proof-of-work digest, so a
//! block from one network fails the other's validation at the first hash.
//!
//! **Mainnet is not touched by any of this.** The six `Placeholder::Unset` values
//! in [`crate::genesis`] remain unset; nothing in this file feeds them.
//!
//! # Deliberate testnet compromises
//!
//! | choice | value | why |
//! |--------|-------|-----|
//! | proof-of-work limit | `2^250` | very low difficulty: blocks in seconds on one CPU |
//! | genesis target | `2^248` | ~1 in 256 hashes, so a fresh chain starts immediately |
//! | scratchpad | 256 KiB | memory-hard in shape, laptop-friendly in cost |
//! | iterations | 4096 | as above |
//! | **genesis allocation** | 8 × 1000 VLTR | **a premine — testnet only** |
//!
//! The allocation is the important one. Mainnet has **no premine**; its genesis
//! UTXO set is empty and coins only ever enter through mining. A private testnet
//! needs spendable coins on day one, because otherwise nothing can be exercised
//! until a coinbase matures 100 blocks later. So this network allocates to a
//! **published, deterministic key** whose seed is printed below: it is a faucet,
//! it is not a secret, and it is worthless.

use crate::STARDUST_PER_VLTR;
use crate::compact_target::encode_compact_target;
use crate::econ_address::{Address, AddressNetwork};
use crate::frozen_chain::GenesisSpec;
use crate::header::CanonicalHeader;
use crate::u256::U256;
use crate::utxo::{OutPoint, Utxo, UtxoSet};
use crate::veltrishash::VeltrisHashParams;

// ---------------------------------------------------------------------------
// Identity
// ---------------------------------------------------------------------------

/// The network identifier, as an operator writes it in a configuration file.
pub const NETWORK_ID: &str = "veltris-private-testnet-1";

/// The network magic (`VLTP`), distinct from devnet `VLTD`, beta `VLTB`,
/// testnet `VLTT`, and mainnet `VLTM`. It is mixed into every proof-of-work
/// digest, so cross-network blocks fail at the first hash.
pub const NETWORK_MAGIC: u32 = 0x564C_5450;

/// The sighash chain id. Equal to the magic, so a signature made for this
/// network verifies on no other.
pub const CHAIN_ID: u32 = NETWORK_MAGIC;

/// Addresses use the testnet human-readable prefix (`tvltr`), which by itself
/// makes a mainnet address unusable here and vice versa.
pub const ADDRESS_NETWORK: AddressNetwork = AddressNetwork::Testnet;

// ---------------------------------------------------------------------------
// Proof of work
// ---------------------------------------------------------------------------

/// The proof-of-work limit: the easiest target ASERT may ever set.
pub const POW_LIMIT: U256 = U256::pow2(250);

/// The genesis target — roughly one hash in 256.
pub const GENESIS_TARGET: U256 = U256::pow2(248);

/// VeltrisHash scratchpad size for this network.
pub const SCRATCHPAD_BYTES: usize = 256 * 1024;

/// VeltrisHash iteration count for this network.
pub const ITERATIONS: u32 = 4096;

/// The VeltrisHash parameters this network mines with.
pub const fn pow_params() -> VeltrisHashParams {
    VeltrisHashParams::new(SCRATCHPAD_BYTES, ITERATIONS)
}

// ---------------------------------------------------------------------------
// Genesis
// ---------------------------------------------------------------------------

/// Genesis timestamp: **2026-07-28T00:00:00Z**.
///
/// Chosen close to the network's creation on purpose. ASERT measures elapsed
/// time against this anchor, so a genesis far in the past would make the chain
/// look permanently behind schedule and pin the target at [`POW_LIMIT`] forever.
pub const GENESIS_TIMESTAMP: u64 = 1_785_196_800;

/// The genesis nonce, found by grinding [`GENESIS_TARGET`] with
/// [`pow_params`]. Pinned here so every node builds byte-identical genesis;
/// [`genesis_is_pinned`](crate::econ_node::tests) re-derives it.
pub const GENESIS_NONCE: u64 = 37;

/// The genesis block identity, as lowercase hex.
pub const GENESIS_HASH_HEX: &str =
    "00613eb91ddcd943ce563ba200edd0a8f17e9e7152232301dceb6cdc1aafc7df";

/// The genesis header for this network.
pub fn genesis_header() -> CanonicalHeader {
    CanonicalHeader {
        height: 0,
        prev_hash: [0u8; 32],
        merkle_root: [0u8; 32],
        timestamp: GENESIS_TIMESTAMP,
        nbits: encode_compact_target(GENESIS_TARGET).expect("the genesis target is encodable"),
        nonce: GENESIS_NONCE,
    }
}

/// The validated genesis specification.
///
/// [`GenesisSpec::from_header`] re-checks the proof of work, so a wrong nonce
/// cannot start a node — it fails here rather than producing a silently
/// different network.
pub fn genesis() -> Result<GenesisSpec, crate::frozen_chain::GenesisError> {
    GenesisSpec::from_header(genesis_header(), NETWORK_MAGIC, POW_LIMIT, pow_params())
}

/// Find the genesis nonce by grinding. Used to pin [`GENESIS_NONCE`] and by the
/// test that proves the pinned value is the first one that works.
pub fn grind_genesis() -> (u64, [u8; 32]) {
    use crate::block_validation::header_pow_hash;
    use crate::compact_target::decode_compact_target;
    use crate::pow_compare::hash_meets_target;
    let nbits = encode_compact_target(GENESIS_TARGET).expect("encodable");
    let target = decode_compact_target(nbits, POW_LIMIT).expect("decodable");
    let params = pow_params();
    let mut nonce = 0u64;
    loop {
        let header = CanonicalHeader {
            height: 0,
            prev_hash: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: GENESIS_TIMESTAMP,
            nbits,
            nonce,
        };
        let digest = header_pow_hash(NETWORK_MAGIC, &header.serialize(), &params);
        if hash_meets_target(&digest, target) {
            return (nonce, digest);
        }
        nonce += 1;
    }
}

// ---------------------------------------------------------------------------
// Genesis allocation — a testnet faucet, not a premine model
// ---------------------------------------------------------------------------

/// The published seed the faucet key is derived from. **Not a secret.** Anyone
/// running this network can derive the key and spend the allocation; that is the
/// point of a faucet.
pub const FAUCET_SEED_TAG: &[u8] = b"veltris/private-testnet-1/faucet";

/// Value of each genesis output, in Stardust.
pub const FAUCET_OUTPUT_STARDUST: u64 = 1_000 * STARDUST_PER_VLTR;

/// How many genesis outputs the faucet holds. Several rather than one so
/// concurrent funding transactions do not contend for a single coin.
pub const FAUCET_OUTPUTS: u8 = 8;

/// The faucet's Ed25519 secret, derived from the published seed.
pub fn faucet_secret() -> [u8; 32] {
    *blake3::hash(FAUCET_SEED_TAG).as_bytes()
}

/// The faucet's public-key hash, by the consensus rule.
pub fn faucet_pkh() -> [u8; 32] {
    let key = ed25519_dalek::SigningKey::from_bytes(&faucet_secret());
    crate::authorization::pubkey_hash(&key.verifying_key().to_bytes())
}

/// The faucet address on this network.
pub fn faucet_address() -> Address {
    Address::p2pkh(ADDRESS_NETWORK, faucet_pkh())
}

/// The outpoint of genesis allocation `index`, derived deterministically so
/// every node agrees without exchanging anything.
pub fn allocation_outpoint(index: u8) -> OutPoint {
    let mut h = blake3::Hasher::new();
    h.update(b"veltris/private-testnet-1/allocation/1");
    h.update(&[index]);
    OutPoint::new(*h.finalize().as_bytes(), 0)
}

/// The genesis UTXO set: [`FAUCET_OUTPUTS`] spendable, **non-coinbase** outputs
/// to the faucet, so they are usable at height 1 rather than after maturity.
pub fn allocations() -> UtxoSet {
    let pkh = faucet_pkh();
    let mut set = UtxoSet::new();
    for i in 0..FAUCET_OUTPUTS {
        set.insert(
            allocation_outpoint(i),
            Utxo {
                amount: FAUCET_OUTPUT_STARDUST,
                output_type: 0,
                pkh,
                height_created: 0,
                is_coinbase: false,
            },
        );
    }
    set
}

/// Total allocated at genesis, in Stardust.
pub fn total_allocation() -> u64 {
    FAUCET_OUTPUT_STARDUST * FAUCET_OUTPUTS as u64
}

// ---------------------------------------------------------------------------
// Ports and seeds
// ---------------------------------------------------------------------------

/// Default port for the combined header + block-body protocol.
pub const DEFAULT_P2P_PORT: u16 = 28444;
/// Default port for transaction relay.
pub const DEFAULT_RELAY_PORT: u16 = 28445;
/// Default port for JSON-RPC. **Bind to loopback**: there is no authentication.
pub const DEFAULT_RPC_PORT: u16 = 28446;
/// Default port for the mining pool.
pub const DEFAULT_POOL_PORT: u16 = 28447;

/// Seed nodes contacted on startup. Empty by design: a *private* network's seeds
/// are site-specific and belong in the operator's configuration file, not in a
/// public constant.
pub const DEFAULT_SEEDS: &[&str] = &[];

/// This network as a [`NetworkProfile`](super::profile::NetworkProfile): every
/// field is one of the constants above, unchanged.
pub fn profile() -> super::profile::NetworkProfile {
    super::profile::NetworkProfile {
        id: NETWORK_ID,
        magic: NETWORK_MAGIC,
        chain_id: CHAIN_ID,
        address_network: ADDRESS_NETWORK,
        pow_limit: POW_LIMIT,
        genesis_nbits: genesis_header().nbits,
        pow_params: pow_params(),
        genesis: super::profile::GenesisSource::Pinned {
            timestamp: GENESIS_TIMESTAMP,
            nonce: GENESIS_NONCE,
            hash_hex: GENESIS_HASH_HEX,
        },
        allocations,
        ports: Some(super::profile::DefaultPorts {
            p2p: DEFAULT_P2P_PORT,
            relay: DEFAULT_RELAY_PORT,
            rpc: DEFAULT_RPC_PORT,
        }),
        seeds: Some(DEFAULT_SEEDS),
        // This network's directories predate the wallet policy (M-13 OPEN-2).
        legacy_plaintext_wallet: true,
        plaintext_wallet_init: true,
    }
}

/// The chain configuration every node on this network must open with.
pub fn chain_config() -> Result<crate::econ_chain::EconomicChainConfig, String> {
    Ok(crate::econ_chain::EconomicChainConfig {
        spec: genesis().map_err(|e| format!("genesis is invalid: {e:?}"))?,
        network_name: NETWORK_ID.to_string(),
        chain_id: CHAIN_ID,
        pow_limit: POW_LIMIT,
        genesis_utxos: allocations(),
    })
}
