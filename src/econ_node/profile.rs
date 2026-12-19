//! Network profiles for the integrated economic node.
//!
//! A profile is everything that makes one network different from another at the
//! node level: identifier, magic, sighash chain id, address prefix, proof-of-work
//! parameters, genesis, genesis allocation, default ports, and seeds. The node
//! reads all of it from here and hard-codes none of it.
//!
//! **Nothing here chooses a consensus value.** Each profile's own module owns
//! its values ([`super::testnet`], [`super::public_testnet`],
//! [`super::mainnet`]); mainnet's come from the frozen [`crate::genesis`]
//! constants. The launch values of mainnet and the public testnet stay
//! [`Placeholder::Unset`] until their public genesis ceremonies.
//!
//! A profile that is missing anything it needs is **unavailable**, and a node
//! refuses to initialize or open it — before the data directory is touched.

use crate::block_validation::header_pow_hash;
use crate::compact_target::decode_compact_target;
use crate::econ_address::AddressNetwork;
use crate::econ_chain::EconomicChainConfig;
use crate::frozen_chain::GenesisSpec;
use crate::genesis::{GenesisDescriptor, Placeholder, build_from_descriptor};
use crate::header::CanonicalHeader;
use crate::pow_compare::hash_meets_target;
use crate::u256::U256;
use crate::utxo::UtxoSet;
use crate::veltrishash::VeltrisHashParams;

use super::{mainnet, public_testnet, testnet};

/// The ports a network's nodes listen on unless configured otherwise.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DefaultPorts {
    /// Combined header + block-body protocol.
    pub p2p: u16,
    /// Transaction relay.
    pub relay: u16,
    /// The read-only operator surface.
    pub rpc: u16,
}

/// Where a network's genesis comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GenesisSource {
    /// A genesis already fixed and pinned in its profile.
    Pinned {
        /// Genesis timestamp.
        timestamp: u64,
        /// Genesis nonce.
        nonce: u64,
        /// Genesis identity, lowercase hex.
        hash_hex: &'static str,
    },
    /// The frozen mainnet genesis ([`GenesisDescriptor::mainnet`]), whose two
    /// launch values and resulting hash are fixed only by the public genesis
    /// ceremony. All three must be set before it can be built.
    FrozenLaunch {
        /// Launch timestamp (spec §9).
        timestamp: Placeholder<u64>,
        /// Launch nonce (spec §10).
        nonce: Placeholder<u64>,
        /// The ceremony's published genesis hash, lowercase hex.
        hash_hex: Option<&'static str>,
    },
    /// A genesis built from the profile's own parameters (not the frozen
    /// mainnet descriptor), whose timestamp, nonce and hash are fixed only by
    /// that network's public genesis ceremony. All three must be set before it
    /// can be built, and the header must meet its target and hash to the
    /// published value.
    Ceremony {
        /// Launch timestamp: the announced start of mining.
        timestamp: Placeholder<u64>,
        /// Launch nonce.
        nonce: Placeholder<u64>,
        /// The ceremony's published genesis hash, lowercase hex.
        hash_hex: Option<&'static str>,
    },
}

/// One network, as the integrated node sees it.
#[derive(Clone, Copy, Debug)]
pub struct NetworkProfile {
    /// The identifier an operator writes in `node.toml`; also the chain's
    /// sub-directory name.
    pub id: &'static str,
    /// The network magic, mixed into every proof-of-work digest.
    pub magic: u32,
    /// The sighash chain id.
    pub chain_id: u32,
    /// The address prefix this network's addresses carry.
    pub address_network: AddressNetwork,
    /// The easiest target ASERT may ever set.
    pub pow_limit: U256,
    /// The genesis compact target.
    pub genesis_nbits: u32,
    /// VeltrisHash parameters.
    pub pow_params: VeltrisHashParams,
    /// Where genesis comes from.
    pub genesis: GenesisSource,
    /// The genesis UTXO set.
    pub allocations: fn() -> UtxoSet,
    /// Default ports. `None` until decided; the network is unavailable until then.
    pub ports: Option<DefaultPorts>,
    /// Seed nodes. `None` until decided; the network is unavailable until then.
    pub seeds: Option<&'static [&'static str]>,
    /// Whether an existing plaintext wallet in a directory whose `node.toml`
    /// has no `[wallet]` table may still be opened, with a warning (M-13
    /// OPEN-2). An allowlist of networks that ran before the wallet policy
    /// existed: only the private testnet. Never mainnet, and never a network
    /// added later — a new profile sets this to `false`.
    pub legacy_plaintext_wallet: bool,
    /// Whether `init --wallet-encryption none` may CREATE a plaintext wallet
    /// on this network (CYCLE-8 A-3).
    ///
    /// [`Self::legacy_plaintext_wallet`] above gates only the wallet that
    /// already exists in a directory with no `[wallet]` table. It says
    /// "Never mainnet", but it never reached the creation path: an explicit
    /// `--wallet-encryption none` created a plaintext wallet on every
    /// network, mainnet included. That was masked only by mainnet refusing
    /// earlier for its unset genesis, so publishing the genesis would have
    /// opened it.
    ///
    /// NOT tied to `legacy_plaintext_wallet`. The two agree on mainnet (both
    /// false) and on the private testnet (both true), and they DISAGREE on
    /// the public testnet, which has the legacy exception off and explicit
    /// creation on. An earlier draft of this comment claimed they were always
    /// equal; the test named below caught that on its first run.
    ///
    /// Chosen so nothing that can currently run changes behaviour: `init
    /// --wallet-encryption none` succeeds on the public testnet today, that
    /// network has live participants, and it ends 2026-12-24, so taking a
    /// documented command away mid-run would be the wrong kind of fix.
    /// Mainnet, which has no users and cannot yet start, is where the gate
    /// belongs.
    ///
    /// Each network's pair is pinned in `wallet_policy`'s
    /// `a3_each_network_pins_its_own_two_wallet_flags`, so adding a network
    /// forces the decision instead of inheriting one.
    pub plaintext_wallet_init: bool,
}

/// Why a profile's chain cannot be built.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ProfileError {
    /// A launch value is still unset. Names which one.
    GenesisPending(&'static str),
    /// The genesis is not valid.
    Invalid(String),
}

impl core::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ProfileError::GenesisPending(what) => write!(
                f,
                "the genesis {what} has not been published by the public genesis ceremony"
            ),
            ProfileError::Invalid(detail) => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for ProfileError {}

impl NetworkProfile {
    /// Every network this build knows, available or not.
    pub fn all() -> [NetworkProfile; 3] {
        [
            testnet::profile(),
            public_testnet::profile(),
            mainnet::profile(),
        ]
    }

    /// The network `init` and `genesis` use when `--network` is not given: the
    /// public testnet once this build carries its launch values and seeds, and
    /// the private testnet until then.
    pub fn default_for_init() -> NetworkProfile {
        NetworkProfile::default_among(public_testnet::profile(), testnet::profile())
    }

    /// [`NetworkProfile::default_for_init`] over explicit candidates: `public`
    /// when it is available, otherwise `private`.
    pub fn default_among(public: NetworkProfile, private: NetworkProfile) -> NetworkProfile {
        if public.is_available() {
            public
        } else {
            private
        }
    }

    /// The network named `id`, if this build knows it.
    pub fn by_id(id: &str) -> Option<NetworkProfile> {
        NetworkProfile::all().into_iter().find(|p| p.id == id)
    }

    /// The identifiers of the networks this build can actually run, joined for
    /// an error message.
    pub fn available_ids() -> String {
        NetworkProfile::all()
            .iter()
            .filter(|p| p.is_available())
            .map(|p| p.id)
            .collect::<Vec<_>>()
            .join("`, `")
    }

    /// The first unset launch value, if any. Pure: never hashes.
    fn pending_launch_value(&self) -> Option<&'static str> {
        match self.genesis {
            GenesisSource::Pinned { .. } => None,
            GenesisSource::FrozenLaunch {
                timestamp,
                nonce,
                hash_hex,
            }
            | GenesisSource::Ceremony {
                timestamp,
                nonce,
                hash_hex,
            } => {
                if timestamp.is_unset() {
                    Some("timestamp")
                } else if nonce.is_unset() {
                    Some("nonce")
                } else if hash_hex.is_none() {
                    Some("hash")
                } else {
                    None
                }
            }
        }
    }

    /// Why a node cannot run this network yet, or `None` if it can. Pure: never
    /// hashes, so checking it costs nothing.
    pub fn unavailable_reason(&self) -> Option<&'static str> {
        self.unavailable_reason_with_lock(public_testnet::LAUNCH_LOCKED)
    }

    /// The same rule with the public testnet's launch lock supplied rather than
    /// read from the build. The lock is a deliberate decision and not a
    /// consequence of the launch values: a build may carry a complete genesis and
    /// decided seeds and still keep the network shut. The locked state therefore
    /// has to be reachable in a build whose own lock is lifted, and the unlocked
    /// state in one whose lock is set. No build's behaviour depends on this --
    /// the entry point above always passes the compiled constant.
    pub(crate) fn unavailable_reason_with_lock(&self, launch_locked: bool) -> Option<&'static str> {
        // The unconditional launch lock: whatever launch values a build
        // carries, the public testnet stays refused until the lock is lifted in
        // its own reviewed launch commit.
        if self.id == public_testnet::NETWORK_ID && launch_locked {
            return Some(
                "public testnet launch is locked pending consensus parameters, genesis ceremony, networking configuration, and independent validation",
            );
        }
        if self.pending_launch_value().is_some() {
            return Some(
                "its genesis timestamp, nonce and hash have not been published by the \
                 public genesis ceremony",
            );
        }
        if self.ports.is_none() {
            return Some("its default ports have not been decided");
        }
        if self.seeds.is_none() {
            return Some("its seed nodes have not been decided");
        }
        None
    }

    /// Whether a node can run this network.
    pub fn is_available(&self) -> bool {
        self.unavailable_reason().is_none()
    }

    /// The genesis identity, once it is known.
    pub fn genesis_hash_hex(&self) -> Option<&'static str> {
        match self.genesis {
            GenesisSource::Pinned { hash_hex, .. } => Some(hash_hex),
            GenesisSource::FrozenLaunch { hash_hex, .. }
            | GenesisSource::Ceremony { hash_hex, .. } => self
                .pending_launch_value()
                .is_none()
                .then_some(hash_hex)
                .flatten(),
        }
    }

    /// The genesis header.
    ///
    /// For [`GenesisSource::FrozenLaunch`] every launch value is checked
    /// **before** anything is hashed, then the header is built by the frozen
    /// [`build_from_descriptor`] and its digest compared with the published hash.
    pub fn genesis_header(&self) -> Result<CanonicalHeader, ProfileError> {
        match self.genesis {
            GenesisSource::Pinned {
                timestamp, nonce, ..
            } => Ok(CanonicalHeader {
                height: 0,
                prev_hash: [0u8; 32],
                merkle_root: [0u8; 32],
                timestamp,
                nbits: self.genesis_nbits,
                nonce,
            }),
            GenesisSource::FrozenLaunch {
                timestamp,
                nonce,
                hash_hex,
            } => {
                if let Some(what) = self.pending_launch_value() {
                    return Err(ProfileError::GenesisPending(what));
                }
                let descriptor = GenesisDescriptor {
                    timestamp,
                    nonce,
                    ..GenesisDescriptor::mainnet()
                };
                // The frozen descriptor is the authority; a profile that
                // disagrees with it is misconfigured, not a new network.
                if self.magic != descriptor.network_magic
                    || self.pow_limit != descriptor.pow_limit
                    || self.genesis_nbits != descriptor.nbits
                {
                    return Err(ProfileError::Invalid(
                        "profile disagrees with the frozen mainnet genesis".to_string(),
                    ));
                }
                let built = build_from_descriptor(&descriptor)
                    .map_err(|e| ProfileError::Invalid(format!("genesis is invalid: {e}")))?;
                if Some(hex::encode(built.digest).as_str()) != hash_hex {
                    return Err(ProfileError::Invalid(
                        "genesis does not match its published hash".to_string(),
                    ));
                }
                Ok(built.header)
            }
            GenesisSource::Ceremony {
                timestamp,
                nonce,
                hash_hex,
            } => {
                if let Some(what) = self.pending_launch_value() {
                    return Err(ProfileError::GenesisPending(what));
                }
                let (Some(timestamp), Some(nonce), Some(hash_hex)) =
                    (timestamp.get(), nonce.get(), hash_hex)
                else {
                    return Err(ProfileError::GenesisPending("hash"));
                };
                let header = CanonicalHeader {
                    height: 0,
                    prev_hash: [0u8; 32],
                    merkle_root: [0u8; 32],
                    timestamp,
                    nbits: self.genesis_nbits,
                    nonce,
                };
                let target = decode_compact_target(self.genesis_nbits, self.pow_limit)
                    .map_err(|e| ProfileError::Invalid(format!("genesis is invalid: {e:?}")))?;
                let digest = header_pow_hash(self.magic, &header.serialize(), &self.pow_params);
                if !hash_meets_target(&digest, target) {
                    return Err(ProfileError::Invalid(
                        "genesis does not meet its target".to_string(),
                    ));
                }
                if hex::encode(digest) != hash_hex {
                    return Err(ProfileError::Invalid(
                        "genesis does not match its published hash".to_string(),
                    ));
                }
                Ok(header)
            }
        }
    }

    /// The chain configuration every node on this network must open with.
    pub fn chain_config(&self) -> Result<EconomicChainConfig, ProfileError> {
        let header = self.genesis_header()?;
        let spec = GenesisSpec::from_header(header, self.magic, self.pow_limit, self.pow_params)
            .map_err(|e| ProfileError::Invalid(format!("genesis is invalid: {e:?}")))?;
        Ok(EconomicChainConfig {
            spec,
            network_name: self.id.to_string(),
            chain_id: self.chain_id,
            pow_limit: self.pow_limit,
            genesis_utxos: (self.allocations)(),
        })
    }
}
